use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_api::methods::hosts::{Host, HostList};
use paneflow_api::methods::workspace::WorkspaceRow;
use paneflow_config::schema::HostInstanceToken;
use paneflow_host::ssh::{Asker, Questions, UNATTENDED};
use paneflow_wire::link::Link;

use super::{DRAIN_MAX_PER_TICK, Incoming, LayoutLink, LayoutSync, Phase, refusal_message};
use crate::app::wake::AppWake;
use crate::keybindings::ShortcutTable;

#[derive(Default)]
pub(crate) struct RemoteHosts {
    hosts: Vec<RemoteHost>,
    current: Option<view::Route>,
    refusals: Vec<String>,
    unsaid: Vec<(String, view::Dropped)>,
    action_timer: Option<Instant>,
    close_asked: Option<RemoteWorkspace>,
}

mod detached;
mod view;

pub(crate) use detached::RemoteWorkspace;

type Dial = dyn Fn(
        Host,
        &Questions,
        &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String>,
    ) -> Result<Link, String>
    + Send
    + Sync;

pub(crate) struct RemoteHost {
    dial: Option<Arc<Dial>>,
    questions: Option<Questions>,
    needs_an_answer: Arc<AtomicBool>,
    missing_at: Arc<Mutex<Option<String>>>,
    delay: Duration,
    pub(crate) host: Host,
    sync: LayoutSync,
    page: view::Page,
    programs: detached::Programs,
    connection: Arc<Mutex<()>>,
    generation: u64,
    server: Option<HostInstanceToken>,
    control: Option<Link>,
    shortcuts: ShortcutTable,
    pub(crate) error: Option<String>,
    unsaid: Vec<(String, view::Dropped)>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

enum Received {
    Quiet,
    Changed,
    Refused(u64, String),
    CloseAsked(u64),
}

impl Received {
    fn or_quiet(changed: bool) -> Self {
        if changed { Self::Changed } else { Self::Quiet }
    }
}

impl RemoteHost {
    pub(crate) fn reconnecting(&self) -> bool {
        self.sync.phase == Phase::Away
    }

    fn access_was_removed(&self) -> bool {
        self.error.as_deref() == Some(crate::terminal::host_link::ACCESS_REMOVED)
    }

    fn start(&mut self, wake: AppWake) {
        let Some(dial) = self.dial.clone() else {
            return;
        };
        let host = self.host.clone();
        let questions = self.questions.take().unwrap_or_else(Questions::unattended);
        self.questions = Some(questions.clone());
        let needs_an_answer = self.needs_an_answer.clone();
        let missing_at = self.missing_at.clone();
        self.generation += 1;
        self.shortcuts = ShortcutTable::default();
        match LayoutLink::remote(
            self.connection.clone(),
            self.generation,
            self.delay,
            self.page.workspace_shown(),
            wake,
            move |open| {
                let dialed = dial(host, &questions, open);
                let unanswered = dialed.is_err() && questions.went_unanswered();
                needs_an_answer.store(unanswered, Ordering::Release);
                *lock(&missing_at) = dialed
                    .is_err()
                    .then(|| questions.paneflow_is_missing_at())
                    .flatten();
                dialed
            },
        ) {
            Ok(link) => self.sync.link = Some(link),
            Err(error) => {
                self.reset();
                self.error = Some(error);
            }
        }
    }

    pub(crate) fn action(&self) -> &'static str {
        match self.sync.phase {
            Phase::Connecting => "Cancel",
            Phase::Live | Phase::Away => "Disconnect",
            _ if self.error.is_some() => "Retry",
            _ => "Connect",
        }
    }

    pub(crate) fn install_address(&self) -> Option<String> {
        self.error.as_ref().and(lock(&self.missing_at).clone())
    }

    pub(crate) fn rows(&self) -> &[WorkspaceRow] {
        &self.sync.rows
    }

    pub(crate) fn ports_line(&self, workspace: u64) -> Option<String> {
        let ports = self.sync.ports_in(workspace);
        let titles: Vec<String> = ports.iter().map(|entry| entry.title(None)).collect();
        (!titles.is_empty()).then(|| titles.join(", "))
    }

    fn stop_asking(&mut self) {
        if let Some(questions) = self.questions.take() {
            questions.cancel();
        }
        self.needs_an_answer = Arc::default();
        self.missing_at = Arc::default();
    }

    fn reset(&mut self) {
        self.stop_asking();
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        self.dial = None;
        self.server = None;
        self.control = None;
        self.delay = Duration::ZERO;
        self.error = None;
        self.sync = LayoutSync::default();
        self.shortcuts = ShortcutTable::default();
        self.page = Default::default();
        self.programs = Default::default();
    }

    fn drop_the_actions_due(&mut self, why: view::Dropped) {
        self.page.drop_the_actions_due(why);
        self.unsaid.append(&mut self.page.unsaid);
    }

    fn lost(&mut self, message: String) {
        let missing_at = self.missing_at.clone();
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        if self.sync.phase == Phase::Connecting {
            self.reset();
            self.missing_at = missing_at;
            self.error = Some(message);
            return;
        }
        if lock(&missing_at).is_some() {
            self.stop_dialing(&message);
            self.missing_at = missing_at;
            return;
        }
        self.questions = None;
        if self.needs_an_answer.load(Ordering::Acquire) {
            self.stop_dialing(UNATTENDED);
            return;
        }
        self.sync = LayoutSync {
            phase: Phase::Away,
            rows: std::mem::take(&mut self.sync.rows),
            views: std::mem::take(&mut self.sync.views),
            ..LayoutSync::default()
        };
        self.shortcuts = ShortcutTable::default();
        self.error = None;
        self.delay = (self.delay * 2).clamp(Duration::from_millis(250), Duration::from_secs(5));
    }

    fn stop_dialing(&mut self, reason: &str) {
        self.drop_the_actions_due(view::Dropped::ConnectionLost);
        self.stop_asking();
        self.dial = None;
        self.delay = Duration::ZERO;
        self.sync = LayoutSync {
            rows: std::mem::take(&mut self.sync.rows),
            views: std::mem::take(&mut self.sync.views),
            ..LayoutSync::default()
        };
        self.shortcuts = ShortcutTable::default();
        self.error = Some(reason.into());
    }

    fn follow_the_new_link(&mut self, server: Option<HostInstanceToken>) {
        let same_server = server.is_some() && server == self.server;
        self.page.come_back(same_server);
        if let Some(link) = self.sync.link.as_ref().and_then(LayoutLink::control) {
            if same_server && let Some(cut) = &self.control {
                cut.hand_over_to(&link);
            }
            self.control = Some(link);
        }
        self.server = server;
    }

    fn receive(&mut self, incoming: Incoming) -> Received {
        if let Incoming::Connected(connected) = &incoming {
            self.follow_the_new_link(connected.server.clone());
        }
        let sync = &mut self.sync;
        match incoming {
            Incoming::Connected(connected) => {
                self.delay = Duration::ZERO;
                self.programs.connected();
                sync.phase = Phase::Live;
                sync.views = connected
                    .views
                    .into_iter()
                    .map(|view| (view.workspace_id, view))
                    .collect();
                sync.absorb_list(connected.rows);
                sync.list_wanted = true;
                sync.ask_for_the_ports();
            }
            Incoming::Keymap { generation, keymap } if generation == self.generation => {
                self.shortcuts = keymap.map(ShortcutTable::new).unwrap_or_default();
            }
            Incoming::RemoteError(error) => self.lost(error),
            Incoming::AccessRemoved => {
                self.stop_dialing(crate::terminal::host_link::ACCESS_REMOVED)
            }
            Incoming::Disconnected => self.lost("Connection lost.".into()),
            Incoming::ListChanged => sync.list_wanted = true,
            Incoming::ViewChanged {
                workspace,
                revision,
            } => sync.note_changed(workspace, revision),
            Incoming::Listed(rows) => {
                sync.list_reading = false;
                sync.absorb_list(rows);
            }
            Incoming::Viewed(view) => {
                let workspace = view.workspace_id;
                if sync.absorb_view(*view) {
                    self.note_viewed(workspace);
                }
            }
            Incoming::Programs(rows) => self.programs.read(rows),
            Incoming::ViewGone { workspace } => {
                sync.forget_view(workspace);
                sync.list_wanted = true;
            }
            Incoming::Applied { token, .. } => {
                if let Some(request) = sync.settle(token)
                    && let Some(id) = request.workspace
                {
                    sync.expect_the_view_of_a_focus(&request);
                    sync.wanted.insert(id);
                }
            }
            Incoming::Refused {
                token,
                not_found,
                reason,
                limit,
                message,
            } => {
                if let Some(request) = sync.settle(token) {
                    if request.changes_floating()
                        && let Some(id) = request.workspace
                    {
                        sync.wanted.insert(id);
                        return Received::Refused(
                            id,
                            refusal_message(request.kind, &reason, limit).unwrap_or(message),
                        );
                    }
                    if not_found && let Some(id) = request.workspace {
                        sync.wanted.insert(id);
                    } else {
                        self.error = Some(message);
                    }
                }
            }
            Incoming::Ports { session, ports } => {
                sync.absorb_the_ports_read(&session, &ports);
            }
            Incoming::Surface(event) => {
                if sync.absorb_port_event(&event).is_none() && !self.note_lifecycle(&event) {
                    self.page.note_launch(&event);
                }
            }
            Incoming::Agent(event) => return Received::or_quiet(self.note_agent(&event)),
            Incoming::RemoteAction { action, .. } if sync.phase != Phase::Live => {
                self.unsaid.push((action, view::Dropped::ConnectionLost));
            }
            Incoming::RemoteAction { target, action } => {
                if let Some(workspace) = self.page.action(target, &action, sync) {
                    return Received::CloseAsked(workspace);
                }
            }
            _ => {}
        }
        Received::Changed
    }
}

impl RemoteHosts {
    pub(super) fn take_refusals(&mut self) -> Vec<String> {
        for item in &mut self.hosts {
            self.unsaid.append(&mut item.unsaid);
            self.unsaid.append(&mut item.page.unsaid);
        }
        self.refusals
            .extend(view::dropped_message(&std::mem::take(&mut self.unsaid)));
        std::mem::take(&mut self.refusals)
    }

    pub(super) fn action_timer_ended(&mut self) {
        self.action_timer = None;
    }

    pub(super) fn action_to_watch(&mut self) -> Option<Instant> {
        let until = self.next_action_deadline();
        if self.action_timer == until {
            return None;
        }
        self.action_timer = until;
        until
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &RemoteHost> {
        self.hosts.iter()
    }

    pub(super) fn replace(&mut self, list: HostList) {
        let mut previous: std::collections::HashMap<_, _> = self
            .hosts
            .drain(..)
            .map(|item| (item.host.id.clone(), item))
            .collect();
        self.hosts = list
            .hosts
            .into_iter()
            .map(|host| {
                if let Some(mut item) = previous.remove(&host.id) {
                    if item.host.endpoints != host.endpoints {
                        item.reset();
                    }
                    item.host = host;
                    return item;
                }
                RemoteHost {
                    host,
                    sync: LayoutSync::default(),
                    page: Default::default(),
                    programs: Default::default(),
                    connection: Arc::default(),
                    generation: 0,
                    server: None,
                    control: None,
                    shortcuts: ShortcutTable::default(),
                    dial: None,
                    questions: None,
                    needs_an_answer: Arc::default(),
                    missing_at: Arc::default(),
                    delay: Duration::ZERO,
                    error: None,
                    unsaid: Vec::new(),
                }
            })
            .collect();
        for mut item in previous.into_values() {
            item.drop_the_actions_due(view::Dropped::ConnectionLost);
            self.unsaid.append(&mut item.unsaid);
        }
    }

    pub(crate) fn install_started(&mut self, address: &str) {
        for host in &mut self.hosts {
            lock(&host.missing_at).take_if(|missing| missing == address);
        }
    }

    pub(crate) fn toggle(&mut self, id: &str, wake: AppWake) {
        let asker = crate::app::prompts::ssh::InTheWindow::new();
        self.toggle_asking(id, wake, asker, |host, questions, open| {
            let home = paneflow_home::paneflow_home().ok_or("Missing Paneflow home")?;
            paneflow_host::remote::connect(&host, &home, questions, open).map(|(link, _, _)| link)
        });
    }

    #[cfg(test)]
    fn toggle_with(
        &mut self,
        id: &str,
        wake: AppWake,
        connect: impl Fn(
            Host,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<paneflow_wire::link::Link, String>,
        ) -> Result<paneflow_wire::link::Link, String>
        + Send
        + Sync
        + 'static,
    ) {
        let asker = crate::app::prompts::ssh::InTheWindow::new();
        self.toggle_asking(id, wake, asker, move |host, _, open| connect(host, open));
    }

    fn toggle_asking(
        &mut self,
        id: &str,
        wake: AppWake,
        asker: impl Asker + 'static,
        connect: impl Fn(
            Host,
            &Questions,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<paneflow_wire::link::Link, String>,
        ) -> Result<paneflow_wire::link::Link, String>
        + Send
        + Sync
        + 'static,
    ) {
        let Some(item) = self.hosts.iter_mut().find(|item| item.host.id == id) else {
            return;
        };
        if item.dial.is_some() {
            item.reset();
            return;
        }
        item.error = None;
        item.questions = Some(Questions::to(asker));
        item.dial = Some(Arc::new(connect));
        item.sync.phase = Phase::Connecting;
        item.start(wake);
    }

    pub(crate) fn relabel_shortcuts(&mut self, cx: &gpui::App) {
        for item in &mut self.hosts {
            item.shortcuts.relabel(cx);
        }
    }

    pub(super) fn label_new_shortcuts(&mut self, cx: &gpui::App) {
        for item in &mut self.hosts {
            if !item.shortcuts.labels_follow_the_keyboard() {
                item.shortcuts.relabel(cx);
            }
        }
    }

    pub(super) fn process(&mut self, wake: &AppWake) -> bool {
        let mut changed = false;
        for item in &mut self.hosts {
            for i in 0..DRAIN_MAX_PER_TICK {
                let Some(incoming) = item.sync.link.as_ref().and_then(LayoutLink::try_recv) else {
                    break;
                };
                if matches!(incoming, Incoming::Connected(_))
                    && let Some(route) = &mut self.current
                {
                    route.refresh(&item.host.id);
                }
                match item.receive(incoming) {
                    Received::Quiet => {}
                    Received::Changed => changed = true,
                    Received::Refused(workspace, message) => {
                        changed = true;
                        let shown = self
                            .current
                            .as_ref()
                            .is_some_and(|route| route.matches(&item.host.id, workspace));
                        if shown {
                            self.refusals.push(message);
                        }
                    }
                    Received::CloseAsked(workspace) => {
                        changed = true;
                        self.close_asked = Some(RemoteWorkspace {
                            host: item.host.id.clone(),
                            workspace,
                        });
                    }
                }
                if item.sync.link.is_none() && item.reconnecting() {
                    item.start(wake.clone());
                }
                if i + 1 == DRAIN_MAX_PER_TICK {
                    wake.notify();
                }
            }
            if item.sync.phase == Phase::Live
                && let Some(workspace) = item.page.run_the_actions_due(&mut item.sync)
            {
                changed = true;
                self.close_asked = Some(RemoteWorkspace {
                    host: item.host.id.clone(),
                    workspace,
                });
            }
            item.ask_for_the_programs();
            item.sync.converge();
        }
        changed
    }
}

#[cfg(test)]
pub(crate) struct DialedHost {
    hosts: RemoteHosts,
    wake: AppWake,
}

#[cfg(test)]
impl DialedHost {
    pub(crate) fn connect(
        host: Host,
        dial: impl Fn(
            Host,
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String>,
        ) -> Result<Link, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let id = host.id.clone();
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![host],
            ..HostList::default()
        });
        let (wake, _) = AppWake::channel();
        hosts.toggle_with(&id, wake.clone(), dial);
        Self { hosts, wake }
    }

    pub(crate) fn live_link(&mut self) -> Option<Link> {
        self.hosts.process(&self.wake);
        let host = &self.hosts.hosts[0];
        host.control
            .clone()
            .filter(|_| host.sync.phase == Phase::Live)
    }
}

#[cfg(test)]
impl RemoteHosts {
    pub(crate) fn connect_for_test(
        &mut self,
        servers: Vec<(&str, std::path::PathBuf, Arc<std::sync::atomic::AtomicBool>)>,
        wake: &AppWake,
    ) {
        self.replace(HostList {
            hosts: servers
                .iter()
                .map(|(label, ..)| Host {
                    id: (*label).into(),
                    label: (*label).into(),
                    endpoints: vec![format!("ssh://{label}")],
                    ..Default::default()
                })
                .collect(),
            hash: String::new(),
            ..Default::default()
        });
        for (label, endpoint, online) in servers {
            self.toggle_with(label, wake.clone(), move |_, open| {
                if online.load(std::sync::atomic::Ordering::Acquire) {
                    open((&endpoint).into())
                } else {
                    Err("unavailable".into())
                }
            });
        }
    }

    pub(crate) fn without_paneflow_for_test(&mut self, address: &str) {
        self.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec![address.into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        self.hosts[0].error = Some("missing".into());
        *lock(&self.hosts[0].missing_at) = Some(address.into());
    }

    pub(crate) fn label_for_test(&self, id: &str, action: &str) -> Option<String> {
        self.hosts
            .iter()
            .find(|item| item.host.id == id)?
            .shortcuts
            .label(action)
            .map(str::to_owned)
    }

    pub(crate) fn drop_link_for_test(&self, id: &str) {
        if let Some(link) = self
            .hosts
            .iter()
            .find(|item| item.host.id == id)
            .and_then(|item| item.sync.link.as_ref())
            .and_then(LayoutLink::control)
        {
            link.drop_connection_for_test();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{TestServer, call};
    use serde_json::json;
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(30);

    pub(super) fn wait_for(
        hosts: &mut RemoteHosts,
        wake: &AppWake,
        ready: impl Fn(&[RemoteHost]) -> bool,
    ) {
        let until = Instant::now() + PATIENCE;
        loop {
            hosts.process(wake);
            if ready(&hosts.hosts) {
                return;
            }
            assert!(
                Instant::now() < until,
                "remote states: {:?}",
                hosts
                    .iter()
                    .map(|item| (item.action(), &item.error, item.rows()))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn reconnect_keeps_the_view_and_discards_old_input_and_clicks() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let servers = homes.each_ref().map(|dir| {
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            let config = json!({"default_shell":shell, "shell_integration":false});
            std::fs::write(dir.path().join("paneflow.json"), config.to_string()).unwrap();
            TestServer::start(dir.path())
        });
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let create = |i: usize, title| {
            call(
                &servers[i].endpoint,
                "workspace.create",
                json!({"name":title,"cwd":homes[i].path()}),
                PATIENCE,
            );
        };
        create(0, "Original");
        let endpoint = servers[0].endpoint.clone();
        let offline = Arc::new(AtomicBool::new(false));
        let blocked = offline.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let retried = failed.clone();
        hosts.toggle_with("lab", wake.clone(), move |_, open| {
            if blocked.load(Ordering::Acquire) {
                retried.store(true, Ordering::Release);
                return Err("unavailable".into());
            }
            open((&endpoint).into())
        });
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        let id = hosts.hosts[0].rows()[0].workspace_id;
        hosts.select("lab", id);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        wait_for(&mut hosts, &wake, |items| {
            items[0].sync.views[&id].tabs[0].panes[0]
                .surface
                .session
                .is_some()
        });
        let old = hosts.current.clone().unwrap();
        let sync = &hosts.hosts[0].sync;
        let pane = &sync.views[&id].tabs[0].panes[0];
        let surface = pane.surface.surface_id;
        let target = paneflow_layout::SlotId(pane.slot_id);
        let split = || view::split(target, paneflow_layout::Direction::Vertical);
        let link = sync.link.as_ref().unwrap().control().unwrap();
        offline.store(true, Ordering::Release);
        link.drop_connection_for_test();
        wait_for(&mut hosts, &wake, |items| {
            items[0].reconnecting() && failed.load(Ordering::Acquire)
        });
        assert_eq!(hosts.title().unwrap(), "Lab / Original - Paneflow");
        assert_eq!(hosts.hosts[0].sync.views[&id].title, "Original");
        old.apply(&mut hosts, split());
        assert!(hosts.hosts[0].sync.is_drained());
        create(1, "Local");
        wait_for(&mut hosts, &wake, |_| {
            let local = call(
                &servers[1].endpoint,
                "workspace.view",
                json!({"workspace_id":id}),
                PATIENCE,
            );
            assert_eq!(local["title"], "Local");
            local["tabs"][0]["panes"][0]["surface"]["session"].is_string()
        });
        create(0, "Added");
        let stale = std::thread::spawn(move || {
            for (method, payload) in [
                (
                    "client.key",
                    json!({"key":{"key":"key_x","mods":"","text":"x","action":"press"}}),
                ),
                (
                    "surface.event",
                    json!({"event":{"type":"paste","payload":{"text":"stale"}}}),
                ),
            ] {
                let mut params = payload;
                params["workspace_id"] = json!(id);
                params["surface_id"] = json!(surface);
                assert!(
                    link.call(method, params, PATIENCE)
                        .unwrap_err()
                        .is_transport()
                );
            }
        });
        offline.store(false, Ordering::Release);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        stale.join().unwrap();
        let label = |hosts: &RemoteHosts| {
            hosts.hosts[0]
                .shortcuts
                .label("close_pane")
                .map(str::to_owned)
        };
        let current = label(&hosts);
        assert!(current.is_some(), "the reconnected link supplies its table");
        let generation = hosts.hosts[0].generation;
        for keymap in [
            Some(paneflow_api::methods::config::ClientKeymap::default()),
            None,
        ] {
            hosts.hosts[0].receive(Incoming::Keymap {
                generation: generation - 1,
                keymap,
            });
            assert_eq!(
                label(&hosts),
                current,
                "a reply of the dropped link replaced the table"
            );
        }
        assert_eq!(hosts.hosts[0].sync.views.len(), 2);
        assert!(hosts.hosts[0].rows().iter().any(|row| row.title == "Added"));
        old.apply(&mut hosts, split());
        assert!(hosts.hosts[0].sync.is_drained());
        hosts.current.clone().unwrap().apply(&mut hosts, split());
        wait_for(&mut hosts, &wake, |items| {
            let sync = &items[0].sync;
            sync.is_settled()
                && sync.views[&id].tabs[0].panes.len() == 2
                && sync.views.values().all(|view| {
                    view.tabs[0]
                        .panes
                        .iter()
                        .all(|pane| pane.surface.session.is_some())
                })
        });
        let link = hosts.hosts[0]
            .sync
            .link
            .as_ref()
            .unwrap()
            .control()
            .unwrap();
        link.drop_connection_for_test();
        wait_for(&mut hosts, &wake, |items| items[0].reconnecting());
        hosts.toggle("lab", wake.clone());
        assert!(hosts.hosts[0].sync.link.is_none());
        assert_eq!(hosts.hosts[0].action(), "Connect");
        assert!(hosts.hosts[0].rows().is_empty());
    }

    #[test]
    fn a_host_that_needs_an_answer_asks_after_a_click_and_never_on_its_own() {
        use paneflow_host::ssh::{Answer, Question};
        use std::sync::atomic::AtomicUsize;

        struct Counting(Arc<AtomicUsize>);
        impl Asker for Counting {
            fn ask(&self, _: &Question, canceled: &dyn Fn() -> bool) -> Answer {
                self.0.fetch_add(1, Ordering::AcqRel);
                while !canceled() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Answer::Refused
            }
        }

        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let dials = Arc::new(AtomicUsize::new(0));
        let online = Arc::new(AtomicBool::new(true));
        let click = |hosts: &mut RemoteHosts| {
            let (dials, online, endpoint) =
                (dials.clone(), online.clone(), server.endpoint.clone());
            let asker = Counting(Arc::default());
            hosts.toggle_asking("lab", wake.clone(), asker, move |_, questions, open| {
                dials.fetch_add(1, Ordering::AcqRel);
                if online.load(Ordering::Acquire) {
                    questions.settle();
                    return open((&endpoint).into());
                }
                let question = Question {
                    kind: paneflow_host::ssh::QuestionKind::Secret,
                    destination: "lab".into(),
                    text: "Password:".into(),
                    after_a_cut: false,
                };
                match questions.put(&question, &|| false) {
                    Answer::Unavailable(reason) => Err(reason),
                    _ => Err("refused".into()),
                }
            });
        };
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        online.store(false, Ordering::Release);
        hosts.drop_link_for_test("lab");
        wait_for(&mut hosts, &wake, |items| {
            items[0].error.as_deref() == Some(UNATTENDED)
        });
        assert_eq!(hosts.hosts[0].action(), "Retry");
        std::thread::sleep(Duration::from_secs(1));
        hosts.process(&wake);
        assert_eq!(dials.load(Ordering::Acquire), 2, "one click, one reconnect");

        click(&mut hosts);
        wait_for(&mut hosts, &wake, |_| dials.load(Ordering::Acquire) == 3);
        assert_eq!(hosts.hosts[0].action(), "Cancel");
        click(&mut hosts);
        assert_eq!(hosts.hosts[0].action(), "Connect");
        online.store(true, Ordering::Release);
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        assert_eq!(hosts.hosts[0].action(), "Disconnect");
    }

    #[test]
    fn a_host_without_paneflow_offers_the_install_until_it_answers() {
        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let installed = Arc::new(AtomicBool::new(false));
        let click = |hosts: &mut RemoteHosts| {
            let (installed, endpoint) = (installed.clone(), server.endpoint.clone());
            let asker = crate::app::prompts::ssh::InTheWindow::new();
            hosts.toggle_asking("lab", wake.clone(), asker, move |host, questions, open| {
                if installed.load(Ordering::Acquire) {
                    return open((&endpoint).into());
                }
                questions.note_missing(&host.endpoints[0]);
                Err("missing".into())
            });
        };
        assert_eq!(hosts.hosts[0].install_address(), None);
        click(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].error.is_some());
        let offered = Some("ssh://lab".to_owned());
        assert_eq!(hosts.hosts[0].install_address(), offered);
        installed.store(true, Ordering::Release);
        click(&mut hosts);
        assert_eq!(hosts.hosts[0].install_address(), None);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        installed.store(false, Ordering::Release);
        hosts.drop_link_for_test("lab");
        wait_for(&mut hosts, &wake, |items| items[0].error.is_some());
        assert_eq!(hosts.hosts[0].install_address(), offered);
        assert_eq!(hosts.hosts[0].action(), "Retry");
    }

    #[test]
    fn sidebar_hosts_cancel_during_bootstrap_closes_before_reconnect() {
        use paneflow_wire::{
            Duplex, Endpoint, Peer,
            transport::{RecvHalf, RemoteStream, SendHalf},
        };
        use std::io;
        use std::sync::{Mutex, mpsc};

        struct Paused {
            peer: Peer,
            reader: Mutex<RecvHalf>,
            writer: Mutex<SendHalf>,
            events: mpsc::Sender<&'static str>,
            release: smol::channel::Receiver<()>,
        }

        impl RemoteStream for Paused {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
                let n = self
                    .reader
                    .lock()
                    .unwrap()
                    .recv(buffer, Instant::now() + timeout)?;
                if buffer[..n].windows(10).any(|s| s == b"workspaces") {
                    let _ = self.events.send("reading");
                    let _ = self.release.recv_blocking();
                }
                Ok(n)
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
                self.writer.lock().unwrap().send_all(payload, timeout)
            }

            fn break_off(&self) {
                self.peer.break_off();
                let _ = self.events.send("closed");
            }
        }

        let home = tempfile::tempdir().unwrap();
        let server = TestServer::start(home.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Original","cwd":home.path()}),
            PATIENCE,
        );
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["ssh://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let (events, seen) = mpsc::channel();
        let (release, gate) = smol::channel::bounded(1);
        let path = server.endpoint.clone();
        let notices = events.clone();
        let paused = Endpoint::remote("lab", move |timeout| {
            let duplex = Duplex::connect(&path, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(Paused {
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                events: notices.clone(),
                release: gate.clone(),
            })
        })
        .unwrap();
        hosts.toggle_with("lab", wake.clone(), move |_, open| open(paused.clone()));
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), "reading");
        assert_eq!(hosts.hosts[0].action(), "Cancel");
        hosts.toggle("lab", wake.clone());
        assert_eq!(hosts.hosts[0].action(), "Connect");
        let path = server.endpoint.clone();
        hosts.toggle_with("lab", wake.clone(), move |_, open| {
            events.send("reopening").unwrap();
            open((&path).into())
        });
        let first = seen.recv_timeout(PATIENCE).unwrap();
        drop(release);
        assert_eq!(
            first, "closed",
            "the cancelled host still owns a control link when Connect dials again"
        );
        wait_for(&mut hosts, &wake, |items| items[0].action() == "Disconnect");
        assert_eq!(hosts.hosts[0].rows()[0].title, "Original");
    }

    #[test]
    fn sidebar_hosts_keep_equal_workspace_numbers_separate() {
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let servers = homes.each_ref().map(|dir| TestServer::start(dir.path()));
        let mut hosts = RemoteHosts::default();
        let (wake, _rx) = AppWake::channel();
        let mut saved = HostList {
            hosts: ["East", "West", "Offline"]
                .map(|label| Host {
                    id: label.into(),
                    label: label.into(),
                    endpoints: vec![format!("ssh://{label}")],
                    ..Default::default()
                })
                .to_vec(),
            hash: String::new(),
            ..Default::default()
        };
        hosts.replace(saved.clone());
        for (index, server) in servers.iter().enumerate() {
            let id = hosts.hosts[index].host.id.clone();
            call(
                &server.endpoint,
                "workspace.create",
                json!({"name":format!("Project {index}"),"cwd":homes[index].path()}),
                PATIENCE,
            );
            let endpoint = server.endpoint.clone();
            hosts.toggle_with(&id, wake.clone(), move |_, open| open((&endpoint).into()));
        }
        hosts.hosts[2].host.endpoints = vec!["invalid".into()];
        hosts.toggle("Offline", wake.clone());
        wait_for(&mut hosts, &wake, |items| {
            items[..2]
                .iter()
                .all(|item| item.rows().len() == 1 && item.sync.views.len() == 1)
                && items[2].error.is_some()
        });
        assert!(
            hosts.hosts[2]
                .error
                .as_ref()
                .unwrap()
                .contains("invalid remote server address")
        );
        let id = hosts.hosts[0].rows()[0].workspace_id;
        for (index, item) in hosts.iter().take(2).enumerate() {
            assert_eq!(item.rows()[0].workspace_id, id);
            assert_eq!(item.sync.views[&id].title, format!("Project {index}"));
            assert_eq!(item.action(), "Disconnect");
        }
        let pane = hosts.hosts[0].sync.views[&id].tabs[0].panes[0].slot_id;
        assert_eq!(
            pane,
            hosts.hosts[1].sync.views[&id].tabs[0].panes[0].slot_id
        );
        let split = || {
            view::split(
                paneflow_layout::SlotId(pane),
                paneflow_layout::Direction::Vertical,
            )
        };
        hosts.select("East", id);
        let east = hosts.current.clone().unwrap();
        hosts.select("West", id);
        let west = hosts.current.clone().unwrap();
        east.apply(&mut hosts, split());
        west.apply(&mut hosts, split());
        wait_for(&mut hosts, &wake, |items| {
            items[..2].iter().all(|item| item.sync.is_settled())
                && items[1].sync.views[&id].tabs[0].panes.len() == 2
        });
        assert_eq!(hosts.hosts[0].sync.views[&id].tabs[0].panes.len(), 1);
        let before = hosts.hosts[1].sync.requests_sent();
        west.apply(
            &mut hosts,
            paneflow_layout::Op::FocusPane {
                pane: paneflow_layout::SlotId(123456),
            },
        );
        wait_for(&mut hosts, &wake, |items| items[1].sync.is_settled());
        assert_eq!(
            hosts.hosts[1].sync.requests_sent() - before,
            2,
            "one refused action, one workspace read"
        );
        saved.hosts[1].label = "Renamed".into();
        saved.hosts.swap(0, 1);
        hosts.replace(saved);
        hosts.toggle("East", wake.clone());
        assert_eq!(hosts.hosts[0].host.label, "Renamed");
        assert_eq!(hosts.hosts[0].rows()[0].title, "Project 1");
        assert!(hosts.hosts[1].rows().is_empty());
        assert!(hosts.hosts[1].sync.link.is_none());
        call(
            &servers[1].endpoint,
            "workspace.create",
            json!({"name":"Second","cwd":homes[1].path()}),
            PATIENCE,
        );
        wait_for(&mut hosts, &wake, |items| {
            items[0].rows().len() == 2 && items[0].sync.views.len() == 2
        });
        hosts.replace(HostList::default());
        assert!(hosts.iter().next().is_none());
    }

    #[test]
    fn a_server_that_removed_this_device_is_not_dialed_again_until_it_is_paired_and_retried() {
        use crate::test_server::{Network, pair_through, pairing_address};
        use std::sync::atomic::{AtomicBool, Ordering};
        const REMOVED: &str = "This server removed your access. Pair with it again in Settings > Devices, then select Retry in the sidebar.";
        let (owner, laptop) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let address = pairing_address();
        let config = json!({"server":{"pairing":{"listen":[address.to_string()]}}});
        std::fs::write(owner.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(owner.path());
        call(
            &server.endpoint,
            "workspace.create",
            json!({"name":"Original","cwd":owner.path()}),
            PATIENCE,
        );
        let network = Network::to(address);
        let (entry, device) = pair_through(&network, &server, laptop.path());
        let entry = Arc::new(Mutex::new(entry));
        let mut hosts = RemoteHosts::default();
        hosts.replace(HostList {
            hosts: vec![Host {
                id: "lab".into(),
                label: "Lab".into(),
                endpoints: vec!["wss://lab".into()],
                ..Default::default()
            }],
            hash: String::new(),
            ..Default::default()
        });
        let (wake, _rx) = AppWake::channel();
        let failed = Arc::new(AtomicBool::new(false));
        let connect = |hosts: &mut RemoteHosts| {
            let (entry, failed) = (entry.clone(), failed.clone());
            hosts.toggle_with("lab", wake.clone(), move |_, open| {
                open(entry.lock().unwrap().endpoint().unwrap())
                    .inspect_err(|_| failed.store(true, Ordering::Release))
            });
        };
        connect(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        let workspace = hosts.hosts[0].rows()[0].workspace_id;
        hosts.select("lab", workspace);

        network.cut();
        wait_for(&mut hosts, &wake, |items| {
            items[0].reconnecting() && failed.load(Ordering::Acquire)
        });
        assert_eq!(hosts.hosts[0].error, None);
        network.restore();
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());

        call(&server.endpoint, "server.pairing.remove", device, PATIENCE);
        wait_for(&mut hosts, &wake, |items| {
            items[0].error.as_deref() == Some(REMOVED)
        });
        let dialed = network.dials();
        std::thread::sleep(Duration::from_secs(2));
        hosts.process(&wake);
        assert_eq!(network.dials(), dialed, "a removed device stops dialing");
        assert!(!hosts.hosts[0].reconnecting());
        assert_eq!(hosts.hosts[0].action(), "Retry");
        assert_eq!(
            hosts.title().as_deref(),
            Some("Lab / Original - Paneflow"),
            "the page that explains the removal stays open"
        );
        hosts.select("lab", workspace);
        assert!(
            hosts.selected("lab", workspace),
            "a click on its row closes the page that explains the removal"
        );

        *entry.lock().unwrap() = pair_through(&network, &server, laptop.path()).0;
        connect(&mut hosts);
        wait_for(&mut hosts, &wake, |items| items[0].sync.is_settled());
        assert_eq!(hosts.hosts[0].error, None);
    }
}
