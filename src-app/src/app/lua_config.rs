use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use gpui::{Context, Window};
use paneflow_api::default_bindings::context_for;
use paneflow_api::methods::config::{
    ACTION_INVOKE, ACTION_REPLY_DEADLINE, ActionList, ActionSummary, BindingTarget,
    CONFIG_RELOADED, ClientKeymap, ConfigProblem, ConfigStatus, InvokeContext, KEYMAP_CHANGED,
    Keymap, Severity, is_a_mode_action,
};
use paneflow_api::methods::events::CLIENT_SCRIPT_STOPPED;
use serde_json::{Map, Value, json};

use crate::PaneFlowApp;
use crate::app::notifications::ToastAction;

const EVENTS_FOLLOW: &str = "events.follow";
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
const FRAME_SLOTS: usize = 8;
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const STREAM_SLICE: Duration = Duration::from_secs(60);
const DRAIN_MAX_PER_TICK: usize = 8;
pub(crate) const SCRIPTING_UNAVAILABLE: &str =
    "Scripting is unavailable: the Paneflow worker does not answer";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConfigSnapshot {
    pub(crate) actions: Vec<ActionSummary>,
    pub(crate) status: ConfigStatus,
    pub(crate) reloaded: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConfigFrame {
    Loaded(Box<ConfigSnapshot>),
    Keymap(ClientKeymap),
    Disconnected,
}

#[derive(Default)]
pub(crate) struct LuaConfigView {
    frames: Option<Receiver<ConfigFrame>>,
    pub(super) window: Option<gpui::AnyWindowHandle>,
    client_actions: Option<crate::control_link::Subscription>,
    pub(crate) actions: Vec<ActionSummary>,
    pub(crate) shortcuts: crate::keybindings::ShortcutTable,
    status: Option<ConfigStatus>,
    reloads: u64,
    pub(crate) reachable: bool,
    outage_noticed: bool,
    last_notice: Option<String>,
}

impl LuaConfigView {
    pub(super) fn reloads(&self) -> u64 {
        self.reloads
    }

    pub(super) fn last_reload(&self) -> Option<(u64, bool)> {
        let status = self.status.as_ref()?;
        Some((self.reloads, status.ok && status.problems.is_empty()))
    }

    pub(crate) fn categories(&self) -> Vec<String> {
        let mut categories: Vec<String> = Vec::new();
        for action in &self.actions {
            if !categories.contains(&action.category) {
                categories.push(action.category.clone());
            }
        }
        categories.sort();
        categories
    }

    pub(crate) fn title_of(&self, name: &str) -> String {
        self.actions
            .iter()
            .find(|action| action.name == name && !action.title.trim().is_empty())
            .map_or_else(|| name.to_string(), |action| action.title.clone())
    }
}

fn fetch(endpoint: &Path, reloaded: bool) -> Result<ConfigSnapshot, String> {
    let request =
        |method: &str| crate::control_link::request(endpoint, method, json!({}), REQUEST_DEADLINE);
    let decode = |value: Value, what: &str| -> Result<Value, String> {
        if value.is_null() {
            Err(format!("{what} answered nothing"))
        } else {
            Ok(value)
        }
    };
    let actions: ActionList =
        serde_json::from_value(decode(request("action.list")?, "action.list")?)
            .map_err(|error| error.to_string())?;
    let status: ConfigStatus =
        serde_json::from_value(decode(request("config.status")?, "config.status")?)
            .map_err(|error| error.to_string())?;
    Ok(ConfigSnapshot {
        actions: actions.actions,
        status,
        reloaded,
    })
}

pub(super) fn fetch_keymap(request: impl FnOnce(&str) -> Result<Value, String>) -> ConfigFrame {
    let keymap = request("client.keymap")
        .and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))
        .unwrap_or_else(|error| {
            log::warn!("paneflow: cannot read shortcuts: {error}");
            ClientKeymap::default()
        });
    ConfigFrame::Keymap(keymap)
}

pub(super) fn keys_init_lua_gives_to_others(
    endpoint: Option<&Path>,
    action: &str,
) -> Result<Vec<String>, String> {
    let endpoint = endpoint.ok_or(SCRIPTING_UNAVAILABLE)?;
    let answer =
        crate::control_link::request(endpoint, "keymap.list", json!({}), REQUEST_DEADLINE)?;
    let keymap: Keymap = serde_json::from_value(answer).map_err(|error| error.to_string())?;
    let held = keymap.bindings.into_iter().filter(|binding| {
        binding.target != BindingTarget::Builtin
            || (binding.action != action && context_for(&binding.action).is_some())
    });
    Ok(held.map(|binding| binding.key).collect())
}

struct Sink {
    tx: SyncSender<ConfigFrame>,
    wake: crate::app::wake::AppWake,
}

impl Sink {
    fn send(&self, frame: ConfigFrame) -> bool {
        let sent = self.tx.send(frame).is_ok();
        self.wake.notify();
        sent
    }
}

fn follow(endpoint: &Path, sink: &Sink) {
    let params = json!({});
    loop {
        let stream = match crate::control_link::follow(endpoint, EVENTS_FOLLOW, params.clone()) {
            Ok((_, stream)) => stream,
            Err(_) => {
                std::thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let mut connected = false;
        let mut refetch = Some(false);
        let mut refresh_keys = true;
        let desktop_gone = loop {
            if refresh_keys {
                let frame = fetch_keymap(|method| {
                    crate::control_link::request(endpoint, method, json!({}), REQUEST_DEADLINE)
                });
                if !sink.send(frame) {
                    break true;
                }
                connected = true;
                refresh_keys = false;
            }
            if let Some(reloaded) = refetch.take() {
                match fetch(endpoint, reloaded) {
                    Ok(snapshot) => {
                        connected = true;
                        if !sink.send(ConfigFrame::Loaded(Box::new(snapshot))) {
                            break true;
                        }
                    }
                    Err(error) => {
                        log::debug!("paneflow: cannot read the server's init.lua: {error}")
                    }
                }
            }
            match stream.recv_timeout(STREAM_SLICE) {
                Ok(crate::control_link::StreamFrame::Frame(frame)) if frame["type"] == "end" => {
                    break false;
                }
                Ok(crate::control_link::StreamFrame::Frame(frame))
                    if frame["type"] == CONFIG_RELOADED =>
                {
                    refetch = Some(true);
                }
                Ok(crate::control_link::StreamFrame::Frame(frame))
                    if frame["type"] == KEYMAP_CHANGED =>
                {
                    refresh_keys = true;
                }
                Ok(crate::control_link::StreamFrame::Frame(_))
                | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Ok(crate::control_link::StreamFrame::Restarted(_)) => {
                    if connected && !sink.send(ConfigFrame::Disconnected) {
                        break true;
                    }
                    connected = false;
                    refresh_keys = true;
                    refetch = Some(false);
                }
                Ok(crate::control_link::StreamFrame::Disconnected) => {
                    if connected && !sink.send(ConfigFrame::Disconnected) {
                        break true;
                    }
                    connected = false;
                }
                Ok(crate::control_link::StreamFrame::Resumed) => {
                    refresh_keys = true;
                    refetch = Some(false);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break false,
            }
        };
        if connected && !desktop_gone && !sink.send(ConfigFrame::Disconnected) {
            return;
        }
        drop(stream);
        if desktop_gone {
            return;
        }
        std::thread::sleep(RECONNECT_DELAY);
    }
}

pub(crate) fn spawn_config_thread(
    wake: crate::app::wake::AppWake,
) -> Option<Receiver<ConfigFrame>> {
    let endpoint = crate::control_link::current_endpoint()?;
    let (tx, rx) = sync_channel(FRAME_SLOTS);
    let sink = Sink { tx, wake };
    let spawned = std::thread::Builder::new()
        .name("paneflow-worker-config".into())
        .spawn(move || follow(&endpoint, &sink));
    match spawned {
        Ok(_) => Some(rx),
        Err(error) => {
            log::warn!("paneflow: cannot start the init.lua follower: {error}");
            None
        }
    }
}

pub(crate) fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or(message).trim()
}

pub(crate) fn problem_notice(problem: &ConfigProblem) -> String {
    let file = problem
        .file
        .as_deref()
        .unwrap_or(paneflow_home::INIT_LUA_FILE_NAME);
    match problem.line {
        Some(line) => format!("{file}:{line}: {}", first_line(&problem.message)),
        None => format!("{file}: {}", first_line(&problem.message)),
    }
}

pub(crate) fn warnings_notice(count: usize) -> String {
    format!("init.lua: {count} warnings")
}

pub(crate) fn notice_for(
    status: &ConfigStatus,
    reloaded: bool,
) -> Option<(String, Option<&ConfigProblem>)> {
    let error = status
        .problems
        .iter()
        .find(|problem| problem.severity == Severity::Error);
    if !status.ok || error.is_some() {
        let problem = error.or(status.problems.first());
        return Some(match problem {
            Some(problem) => (problem_notice(problem), Some(problem)),
            None => (
                "init.lua did not load; the previous configuration stays active".to_string(),
                None,
            ),
        });
    }
    if !reloaded {
        return None;
    }
    match status.problems.as_slice() {
        [] => None,
        [only] => Some((problem_notice(only), Some(only))),
        [first, ..] => Some((warnings_notice(status.problems.len()), Some(first))),
    }
}

fn config_file(home: &Path, problem: Option<&ConfigProblem>) -> PathBuf {
    let relative = problem
        .and_then(|problem| problem.file.as_deref())
        .unwrap_or(paneflow_home::INIT_LUA_FILE_NAME);
    home.join(relative)
}

#[derive(Debug)]
enum InvokeFailure {
    Unreachable,
    Failed(String),
}

fn invoke_blocking(
    endpoint: Option<PathBuf>,
    name: String,
    args: Option<Map<String, Value>>,
    mut context: InvokeContext,
) -> Result<(), InvokeFailure> {
    let endpoint = endpoint.ok_or(InvokeFailure::Unreachable)?;
    let link = crate::control_link::link(&endpoint).map_err(|_| InvokeFailure::Unreachable)?;
    context.client_id = Some(link.client_id());
    let params = json!({
        "name": name,
        "args": args.unwrap_or_default(),
        "ctx": serde_json::to_value(context).unwrap_or_else(|_| json!({})),
    });
    link.call(ACTION_INVOKE, params, ACTION_REPLY_DEADLINE)
        .map(|_| ())
        .map_err(|error| {
            if error.is_transport() {
                InvokeFailure::Unreachable
            } else {
                InvokeFailure::Failed(error.message)
            }
        })
}

impl PaneFlowApp {
    pub(crate) fn start_lua_config_stream(&mut self) {
        if self.lua_config.frames.is_some() {
            return;
        }
        self.lua_config.client_actions = crate::control_link::current_endpoint().map(|endpoint| {
            crate::control_link::listen(
                &endpoint,
                &["client_action", "client_shown", CLIENT_SCRIPT_STOPPED],
                Some(self.app_wake.clone()),
            )
        });
        self.lua_config.frames = spawn_config_thread(self.app_wake.clone());
    }

    pub(crate) fn process_lua_config_frames(&mut self, cx: &mut Context<Self>) {
        self.settle_key_modes(cx);
        let mut mode_actions = Vec::new();
        let mut stopped_scripts = Vec::new();
        if let Some(stream) = &self.lua_config.client_actions {
            for index in 0..DRAIN_MAX_PER_TICK {
                let Some(frame) = stream.try_recv() else {
                    break;
                };
                if index + 1 == DRAIN_MAX_PER_TICK {
                    self.app_wake.notify();
                }
                let crate::control_link::StreamFrame::Frame(event) = frame else {
                    continue;
                };
                let payload = &event["payload"];
                if event["event"] == CLIENT_SCRIPT_STOPPED {
                    stopped_scripts.push(payload.clone());
                    continue;
                }
                let Some(id) = payload["window_id"].as_u64() else {
                    continue;
                };
                let user = payload["user"] == true;
                let repeat = payload["repeat"] == true;
                if event["event"] == "client_shown" {
                    let ours = self
                        .lua_config
                        .window
                        .is_some_and(|handle| handle.window_id().as_u64() == id);
                    if let Some(surface) = payload["surface_id"].as_u64().filter(|_| user && ours) {
                        self.claim_shown_surface(surface, cx);
                    }
                    continue;
                }
                if let Some(action) = payload["action"]
                    .as_str()
                    .filter(|name| is_a_mode_action(name))
                {
                    let ours = self
                        .lua_config
                        .window
                        .is_some_and(|handle| handle.window_id().as_u64() == id);
                    if ours {
                        mode_actions
                            .push((action.to_owned(), payload["args"].as_object().cloned()));
                    }
                    continue;
                }
                let Some(action) = payload["action"]
                    .as_str()
                    .and_then(crate::keybindings::action_for_name)
                else {
                    continue;
                };
                let handle = self
                    .lua_config
                    .window
                    .filter(|handle| handle.window_id().as_u64() == id);
                if let Some(handle) = handle {
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            if user && repeat {
                                crate::keybindings::dispatch_repeated(window, action, cx);
                            } else if user {
                                window.dispatch_action(action, cx);
                            } else {
                                crate::keybindings::dispatch_from_script(window, action, cx);
                            }
                        });
                    });
                }
            }
        }
        for stopped in stopped_scripts {
            self.notice_stopped_script(&stopped, cx);
        }
        for (action, args) in mode_actions {
            self.run_mode_action(&action, args.as_ref(), cx);
        }
        let mut pending = Vec::new();
        if let Some(frames) = self.lua_config.frames.as_ref() {
            while pending.len() < DRAIN_MAX_PER_TICK {
                let Ok(frame) = frames.try_recv() else {
                    break;
                };
                pending.push(frame);
            }
        }
        if pending.len() == DRAIN_MAX_PER_TICK {
            self.app_wake.notify();
        }
        for frame in pending {
            self.apply_lua_config_frame(frame, cx);
        }
    }

    pub(crate) fn apply_lua_config_frame(&mut self, frame: ConfigFrame, cx: &mut Context<Self>) {
        match frame {
            ConfigFrame::Keymap(keymap) => self.update_keymap(keymap, cx),
            ConfigFrame::Disconnected => {
                self.update_shortcut_labels(Vec::new(), cx);
                self.lua_config.reachable = false;
                self.lua_config.actions.clear();
                cx.notify();
            }
            ConfigFrame::Loaded(snapshot) => {
                let ConfigSnapshot {
                    actions,
                    status,
                    reloaded,
                } = *snapshot;
                self.lua_config.reachable = true;
                self.lua_config.outage_noticed = false;
                self.lua_config.actions = actions;
                self.relabel_shortcuts(cx);
                self.notify_config_status(&status, reloaded, cx);
                self.lua_config.status = Some(status);
                self.lua_config.reloads += u64::from(reloaded);
                cx.notify();
            }
        }
    }

    fn notice_stopped_script(&mut self, stopped: &Value, cx: &mut Context<Self>) {
        let Some(endpoint) = crate::control_link::current_endpoint() else {
            return;
        };
        let is_ours = crate::control_link::link(&endpoint)
            .is_ok_and(|link| stopped["client_id"] == link.client_id());
        if !is_ours {
            return;
        }
        let reason = stopped["reason"].as_str().unwrap_or_default();
        self.push_toast(
            format!("Client script: {}", first_line(reason)),
            Vec::new(),
            crate::app::constants::TOAST_HOLD_MS * 3,
            cx,
        );
        let keymap = cx.background_executor().spawn(async move {
            fetch_keymap(|method| {
                crate::control_link::request(&endpoint, method, json!({}), REQUEST_DEADLINE)
            })
        });
        cx.spawn(async move |app, cx| {
            let keymap = keymap.await;
            let _ = app.update(cx, |app, cx| app.apply_lua_config_frame(keymap, cx));
        })
        .detach();
    }

    fn notify_config_status(
        &mut self,
        status: &ConfigStatus,
        reloaded: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((message, problem)) = notice_for(status, reloaded) else {
            if status.ok && reloaded {
                self.lua_config.last_notice = None;
            }
            return;
        };
        if self.lua_config.last_notice.as_deref() == Some(message.as_str()) {
            return;
        }
        self.lua_config.last_notice = Some(message.clone());
        let failed = !status.ok
            || status
                .problems
                .iter()
                .any(|problem| problem.severity == Severity::Error);
        let actions = paneflow_home::paneflow_home()
            .map(|home| {
                vec![ToastAction::OpenConfig {
                    path: config_file(&home, problem),
                    root: home,
                    line: problem.and_then(|problem| problem.line),
                    failed,
                }]
            })
            .unwrap_or_default();
        self.push_toast(
            message,
            actions,
            crate::app::constants::TOAST_HOLD_MS * 3,
            cx,
        );
    }

    pub(crate) fn notify_scripting_unavailable(&mut self, cx: &mut Context<Self>) {
        if self.lua_config.outage_noticed {
            return;
        }
        self.lua_config.outage_noticed = true;
        self.show_toast(SCRIPTING_UNAVAILABLE, cx);
    }

    pub(crate) fn focused_invoke_context(
        &self,
        origin: &str,
        window: &Window,
        cx: &gpui::App,
    ) -> InvokeContext {
        let mut context = InvokeContext {
            origin: Some(origin.to_string()),
            ..InvokeContext::default()
        };
        let Some(workspace) = self.active_workspace() else {
            return context;
        };
        context.workspace_id = self.server_workspace_id_at(self.active_idx);
        let tab = workspace.active_tab();
        context.tab_id = self.layout.tab_id(tab.id).map(|id| id.0);
        if let Some(pane) = tab.focused_pane(window, cx)
            && let Some(view) = pane.read(cx).active_terminal_opt()
        {
            context.surface_id = Some(view.read(cx).surface_id());
        }
        if origin == "key" && context.surface_id.is_none() && self.sidebar_focus.is_focused(window)
        {
            context.surface_id = self
                .focused_terminal(cx)
                .map(|terminal| terminal.read(cx).surface_id());
        }
        context
    }

    pub(crate) fn invoke_lua_action(
        &mut self,
        name: String,
        args: Option<Map<String, Value>>,
        origin: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.lua_config.reachable {
            self.notify_scripting_unavailable(cx);
            return;
        }
        let context = self.focused_invoke_context(origin, window, cx);
        let title = self.lua_config.title_of(&name);
        let endpoint = crate::control_link::current_endpoint();
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let result =
                smol::unblock(move || invoke_blocking(endpoint, name, args, context)).await;
            let _ = this.update(cx, |app, cx| {
                let Err(failure) = result else {
                    return;
                };
                app.report_invoke_failure(&title, failure, cx);
            });
        })
        .detach();
    }

    fn report_invoke_failure(
        &mut self,
        title: &str,
        failure: InvokeFailure,
        cx: &mut Context<Self>,
    ) {
        match failure {
            InvokeFailure::Unreachable => self.notify_scripting_unavailable(cx),
            InvokeFailure::Failed(message) => {
                self.show_toast(format!("{title}: {}", first_line(&message)), cx);
            }
        }
    }

    pub(crate) fn run_server_action(
        &mut self,
        action: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(endpoint) = crate::control_link::current_endpoint() else {
            return;
        };
        let params = paneflow_api::methods::host::ClientActionParams {
            action: action.to_owned(),
            window_id: Some(window.window_handle().window_id().as_u64()),
            ..Default::default()
        };
        self.ask_for_the_action(endpoint, params, cx);
    }

    fn ask_for_the_action(
        &mut self,
        endpoint: PathBuf,
        params: paneflow_api::methods::host::ClientActionParams,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let result = smol::unblock(move || {
                crate::control_link::request(
                    &endpoint,
                    "client.action",
                    json!(params),
                    ACTION_REPLY_DEADLINE,
                )
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                if let Err(message) = result {
                    app.show_toast(first_line(&message), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn run_client_shortcut(
        &mut self,
        binding: paneflow_api::methods::config::KeyBindingRow,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.shortcuts().is_some() {
            self.run_remote_action(binding.action, Some(binding.key), cx);
            return;
        }
        if !self.lua_config.reachable {
            self.notify_scripting_unavailable(cx);
            return;
        }
        let context = self.focused_invoke_context("key", window, cx);
        let workspace_id = context.workspace_id;
        let from_the_focused_pane =
            paneflow_serve::control_lane::starts_at_the_focused_pane(&binding.action);
        let surface_id = context.surface_id.or_else(|| {
            self.focused_terminal(cx)
                .filter(|_| !from_the_focused_pane)
                .map(|terminal| terminal.read(cx).surface_id())
        });
        let Some(endpoint) = crate::control_link::current_endpoint() else {
            self.notify_scripting_unavailable(cx);
            return;
        };
        let params = paneflow_api::methods::host::ClientActionParams {
            action: binding.action,
            key: Some(binding.key),
            workspace_id,
            surface_id,
            window_id: Some(window.window_handle().window_id().as_u64()),
            ..Default::default()
        };
        self.ask_for_the_action(endpoint, params, cx);
    }

    pub(super) fn run_remote_action(
        &mut self,
        action: String,
        key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.remote_hosts.shortcut_target(cx) else {
            return;
        };
        let params = paneflow_api::methods::host::ClientActionParams {
            action,
            key,
            workspace_id: Some(target.workspace),
            surface_id: Some(target.surface),
            window_id: Some(target.window),
            ..Default::default()
        };
        cx.spawn(async move |this, cx: &mut gpui::AsyncApp| {
            let result = smol::unblock(move || {
                target
                    .link
                    .call("client.action", json!(params), ACTION_REPLY_DEADLINE)
            })
            .await;
            if let Err(error) = result
                && !error.is_transport()
            {
                let _ = this.update(cx, |app, cx| {
                    app.show_toast(first_line(&error.message), cx);
                });
            }
        })
        .detach();
    }

    fn update_keymap(&mut self, keymap: ClientKeymap, cx: &mut Context<Self>) {
        self.lua_config.shortcuts = crate::keybindings::ShortcutTable::new(keymap);
        self.relabel_shortcuts(cx);
    }

    pub(crate) fn relabel_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.remote_hosts.relabel_shortcuts(cx);
        self.lua_config.shortcuts.relabel(cx);
        let mut entries = self.lua_config.shortcuts.entries().to_vec();
        for entry in &mut entries {
            if let Some(lua) = &entry.lua {
                entry.description = self.lua_config.title_of(&lua.action);
            }
        }
        self.update_shortcut_labels(entries, cx);
    }

    fn update_shortcut_labels(
        &mut self,
        entries: Vec<crate::keybindings::ShortcutEntry>,
        cx: &mut Context<Self>,
    ) {
        self.effective_shortcuts = entries;
        self.drop_outdated_shortcut_conflict();
        self.rebuild_shortcut_rows(cx);
        cx.notify();
    }

    fn claim_shown_surface(&self, surface: u64, cx: &mut Context<Self>) {
        let shown = crate::workspace::panes_across(&self.workspaces)
            .into_iter()
            .find_map(|pane| {
                pane.read(cx)
                    .terminals()
                    .find(|terminal| terminal.read(cx).surface_id() == surface)
                    .cloned()
            });
        if let Some(terminal) = shown {
            terminal.read(cx).claim_terminal();
        }
    }
}

#[cfg(test)]
impl PaneFlowApp {
    pub(crate) fn toast_messages(&self) -> Vec<String> {
        self.toast
            .iter()
            .chain(self.toast_queue.iter())
            .map(|toast| toast.message.clone())
            .collect()
    }

    pub(crate) fn lua_config_reachable(&self) -> bool {
        self.lua_config.reachable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(severity: Severity, line: Option<u32>, message: &str) -> ConfigProblem {
        ConfigProblem {
            file: Some("init.lua".into()),
            line,
            severity,
            message: message.into(),
            action: None,
            key: None,
            mode: None,
        }
    }

    fn status(ok: bool, problems: Vec<ConfigProblem>) -> ConfigStatus {
        ConfigStatus {
            path: "/home/me/.paneflow/init.lua".into(),
            found: true,
            ok,
            problems,
            ..ConfigStatus::default()
        }
    }

    #[test]
    fn a_failed_load_names_the_file_line_and_first_line_of_the_message() {
        let failed = status(
            false,
            vec![problem(
                Severity::Error,
                Some(7),
                "unexpected symbol\nnear end",
            )],
        );
        let (message, problem) = notice_for(&failed, true).unwrap();
        assert_eq!(message, "init.lua:7: unexpected symbol");
        assert_eq!(problem.and_then(|problem| problem.line), Some(7));
        assert_eq!(
            notice_for(&failed, false).map(|(message, _)| message),
            Some("init.lua:7: unexpected symbol".to_string()),
            "a load error present at window start is shown too"
        );
    }

    #[test]
    fn warnings_give_a_count_only_after_a_reload_and_nothing_when_there_are_none() {
        let warned = status(
            true,
            vec![
                problem(Severity::Warning, Some(2), "declared again"),
                problem(Severity::Warning, Some(3), "unbound"),
            ],
        );
        assert_eq!(
            notice_for(&warned, true).map(|(message, _)| message),
            Some("init.lua: 2 warnings".to_string())
        );
        let conflict = status(
            true,
            vec![problem(Severity::Warning, Some(4), "ctrl-b hides ctrl-b>c")],
        );
        assert_eq!(
            notice_for(&conflict, true).map(|(message, _)| message),
            Some("init.lua:4: ctrl-b hides ctrl-b>c".to_string()),
            "one warning is shown whole"
        );
        assert_eq!(notice_for(&warned, false), None);
        assert_eq!(notice_for(&status(true, Vec::new()), true), None);
    }

    #[test]
    fn a_refused_declaration_in_a_file_that_loaded_is_shown_as_an_error() {
        let refused = status(
            true,
            vec![
                problem(Severity::Warning, Some(2), "declared again"),
                problem(Severity::Error, Some(5), "'Bad' is not an action name"),
            ],
        );
        for reloaded in [true, false] {
            let (message, problem) = notice_for(&refused, reloaded).unwrap();
            assert_eq!(message, "init.lua:5: 'Bad' is not an action name");
            assert_eq!(problem.and_then(|problem| problem.line), Some(5));
        }
    }
}
