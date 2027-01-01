use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use paneflow_agents::host_row::{HostAgentRow, row_from_snapshot};
use paneflow_api::methods::config::{ClientKeymap, KEYMAP_CHANGED};
use paneflow_api::methods::events::TERMINAL_PORTS_CHANGED;
use paneflow_api::methods::hosts::HostList;
use paneflow_api::methods::ports::TerminalPorts;
use paneflow_api::methods::surface::SplitDirection;
use paneflow_api::methods::surface_type::SurfaceTypeList;
use paneflow_api::methods::workspace::{
    Bootstrap, ViewBounds, WorkspaceList, WorkspaceRow, WorkspaceView,
};
use paneflow_config::schema::HostInstanceToken;
use paneflow_serve::state_store::{Notice, NoticeReason};
use paneflow_wire::link::{Link, LinkError};
use serde_json::{Value, json};

use super::set_aside::{self, Told};
use crate::app::host_agents::LIFECYCLE_EVENTS;
use crate::app::opened_pages::AskedPage;
use crate::app::wake::AppWake;
use crate::control_link::{PERFORM_EVENT, StreamFrame, answer};
use crate::terminal::host_link::LaunchedProgram;

const RETRY: Duration = Duration::from_millis(500);
const CHECK_POLL: Duration = Duration::from_millis(20);
const CALL_DEADLINE: Duration = Duration::from_secs(10);
const REACH_DEADLINE: Duration = Duration::from_secs(90);
const IDLE_CHECK: Duration = Duration::from_millis(500);
pub(crate) const VIEW_EVENTS: [&str; 7] = [
    "hosts_changed",
    "workspace_view_changed",
    "workspaces_changed",
    "surface_event",
    "agent_changed",
    paneflow_api::methods::events::USAGE_CHANGED,
    paneflow_api::methods::events::SURFACE_TYPES_CHANGED,
];

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Request {
    Apply {
        token: u64,
        ops: Vec<Value>,
    },
    HoldUnsaved {
        tabs: Vec<paneflow_api::methods::layout::UnsavedTab>,
    },
    HoldLayer {
        layer: u64,
        bounds: Option<ViewBounds>,
    },
    View {
        workspace: u64,
    },
    List,
    Hosts,
    SurfaceCatalog,
    TerminalOn {
        host: String,
        beside: Option<u64>,
        direction: Option<SplitDirection>,
    },
    NewSession {
        name: String,
    },
    Keymap,
    Programs,
    Ports {
        sessions: Vec<String>,
    },
}

#[cfg(test)]
impl Request {
    pub(crate) fn change(&self) -> Option<String> {
        match self {
            Self::Apply { ops, .. } => Some(
                ops.iter()
                    .map(|op| op["op"].as_str().expect("a layout op names itself"))
                    .collect::<Vec<_>>()
                    .join("+"),
            ),
            Self::HoldUnsaved { .. } => Some("hold_unsaved".to_string()),
            Self::HoldLayer { bounds, .. } => {
                let kind = bounds.map_or("release_layer", |_| "hold_layer");
                Some(kind.to_string())
            }
            Self::View { .. }
            | Self::List
            | Self::Hosts
            | Self::SurfaceCatalog
            | Self::TerminalOn { .. }
            | Self::NewSession { .. }
            | Self::Keymap
            | Self::Programs
            | Self::Ports { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Connected {
    pub(crate) server: Option<HostInstanceToken>,
    pub(crate) machine: Option<String>,
    pub(crate) rows: Vec<WorkspaceRow>,
    pub(crate) views: Vec<WorkspaceView>,
    pub(crate) limits: paneflow_layout::Limits,
    pub(crate) notices: Vec<LayoutNotice>,
    pub(crate) write_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayoutNotice {
    pub(crate) reason: NoticeReason,
    pub(crate) told: Told,
    pub(crate) kept_bytes: u64,
    pub(crate) kept_age_seconds: Option<u64>,
}

impl LayoutNotice {
    pub(crate) fn title(&self) -> &'static str {
        match self.reason {
            NoticeReason::Damaged | NoticeReason::UnreadableSession => {
                "Your previous layout could not be fully restored"
            }
            NoticeReason::Newer => "Your layout was saved by a newer Paneflow",
            NoticeReason::SessionFileChanged => "An older Paneflow changed your layout",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    Unavailable,
    HostsChanged,
    Hosts(HostList),
    SurfaceCatalogChanged,
    SurfaceCatalog(SurfaceTypeList),
    RemoteError(String),
    TerminalNotOpened(String),
    SessionOpened(u64),
    SessionNotOpened(String),
    AccessRemoved,
    PageAsked(AskedPage),
    RemoteAction {
        target: u64,
        action: String,
    },
    Connected(Box<Connected>),
    Keymap {
        generation: u64,
        keymap: Option<ClientKeymap>,
    },
    Disconnected,
    Resumed,
    Applied {
        token: u64,
        ids: BTreeMap<u64, u64>,
    },
    Refused {
        token: u64,
        not_found: bool,
        reason: String,
        limit: Option<usize>,
        message: String,
    },
    UnsavedAnswered {
        refused: Option<String>,
    },
    LayerAnswered,
    Viewed(Box<WorkspaceView>),
    ViewGone {
        workspace: u64,
    },
    Listed(Vec<WorkspaceRow>),
    Programs(Option<Vec<HostAgentRow>>),
    Ports {
        session: String,
        ports: TerminalPorts,
    },
    ViewChanged {
        workspace: u64,
        revision: u64,
    },
    ListChanged,
    Surface(Value),
    Agent(Value),
    Usage(Value),
}

#[derive(Default)]
struct Outbox {
    queue: VecDeque<Request>,
    remote: Option<Link>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    outbox: Mutex<Outbox>,
    ready: Condvar,
    relaying: AtomicBool,
    generation: u64,
    farewells: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

fn lock_farewells(shared: &Shared) -> MutexGuard<'_, Vec<std::thread::JoinHandle<()>>> {
    shared
        .farewells
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn close(&self, link: &Link) {
        for farewell in lock_farewells(self).drain(..) {
            let _ = farewell.join();
        }
        link.close();
    }

    fn lock(&self) -> MutexGuard<'_, Outbox> {
        self.outbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pause(&self, delay: Duration) -> bool {
        let outbox = self.lock();
        if outbox.closed {
            return false;
        }
        let (outbox, _) = self
            .ready
            .wait_timeout_while(outbox, delay, |outbox| !outbox.closed)
            .unwrap_or_else(PoisonError::into_inner);
        !outbox.closed
    }

    fn closed(&self) -> bool {
        self.lock().closed
    }

    fn push(&self, request: Request) {
        self.lock().queue.push_back(request);
        self.ready.notify_all();
    }

    fn next(&self) -> Option<Option<Request>> {
        let outbox = self.lock();
        let (mut outbox, _) = self
            .ready
            .wait_timeout_while(outbox, IDLE_CHECK, |outbox| {
                !outbox.closed && outbox.queue.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        if outbox.closed {
            return None;
        }
        Some(outbox.queue.pop_front())
    }
}

#[derive(Clone)]
struct Inbox {
    tx: Sender<Incoming>,
    wake: Option<AppWake>,
}

impl Inbox {
    fn send(&self, incoming: Incoming) -> bool {
        let sent = self.tx.send(incoming).is_ok();
        if let Some(wake) = &self.wake {
            wake.notify();
        }
        sent
    }
}

pub(crate) struct LayoutLink {
    shared: Arc<Shared>,
    incoming: Receiver<Incoming>,
}

impl LayoutLink {
    pub(crate) fn start(
        endpoint: PathBuf,
        preferred: Option<u64>,
        wake: Option<AppWake>,
    ) -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let (tx, incoming) = channel();
        let inbox = Inbox { tx, wake };
        let serving = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("paneflow-layout-client".into())
            .spawn(move || serve(serving, &endpoint, preferred, &inbox));
        if let Err(error) = spawned {
            log::warn!("paneflow: cannot start the layout client thread: {error}");
            return None;
        }
        Some(Self { shared, incoming })
    }

    pub(crate) fn remote(
        connection: Arc<Mutex<()>>,
        generation: u64,
        delay: Duration,
        shown: Option<u64>,
        wake: AppWake,
        connect: impl FnOnce(
            &mut dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String>,
        ) -> Result<Link, String>
        + Send
        + 'static,
    ) -> Result<Self, String> {
        use paneflow_wire::link::{LinkEvent, LinkHello};
        let shared = Arc::new(Shared {
            generation,
            ..Shared::default()
        });
        let (tx, incoming) = channel();
        let inbox = Inbox {
            tx,
            wake: Some(wake),
        };
        let serving = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("paneflow-remote-layout".into())
            .spawn(move || {
                let _connection = connection.lock().unwrap_or_else(PoisonError::into_inner);
                if !serving.pause(delay) {
                    return;
                }
                let mut access_removed = false;
                let result = connect(&mut |endpoint| {
                    if serving.closed() {
                        return Err("Connection cancelled".into());
                    }
                    let events = inbox.clone();
                    let keymaps = Arc::clone(&serving);
                    let hello = LinkHello::new(
                        crate::control_link::APP_KIND,
                        crate::terminal::host_link::CLIENT_NAME,
                        env!("CARGO_PKG_VERSION"),
                    )
                    .performing([paneflow_host::pages::SHOWS_PAGES]);

                    Link::open_once(endpoint, hello, move |link, event| match event {
                        LinkEvent::Event {
                            event_type,
                            payload,
                        } if event_type == PERFORM_EVENT => {
                            let page = AskedPage::asked_by(&payload);
                            let answered = page
                                .as_ref()
                                .map(|_| json!({"opened": true}))
                                .map_err(Clone::clone);
                            answer(link, payload, |_| answered);
                            if let Ok(page) = page {
                                events.send(Incoming::PageAsked(page));
                            }
                        }
                        LinkEvent::Event {
                            event_type,
                            payload,
                        } if matches!(
                            event_type.as_str(),
                            "workspace_view_changed" | "workspaces_changed" | "agent_changed"
                        ) =>
                        {
                            if let Some(change) =
                                relayed(&json!({"event": event_type, "payload": payload}))
                            {
                                events.send(change);
                            }
                        }
                        LinkEvent::Event {
                            event_type,
                            payload,
                        } if event_type == "surface_event"
                            && (LaunchedProgram::from_event(&payload).is_some()
                                || payload["type"] == TERMINAL_PORTS_CHANGED
                                || payload["type"]
                                    .as_str()
                                    .is_some_and(|kind| LIFECYCLE_EVENTS.contains(&kind))) =>
                        {
                            events.send(Incoming::Surface(payload));
                        }
                        LinkEvent::Event {
                            event_type,
                            payload,
                        } if event_type == "client_action" => {
                            if let (Some(target), Some(action)) =
                                (payload["window_id"].as_u64(), payload["action"].as_str())
                            {
                                events.send(Incoming::RemoteAction {
                                    target,
                                    action: action.to_owned(),
                                });
                            }
                        }
                        LinkEvent::Event { event_type, .. } if event_type == KEYMAP_CHANGED => {
                            keymaps.push(Request::Keymap);
                        }
                        LinkEvent::Disconnected => {
                            events.send(Incoming::Disconnected);
                        }
                        _ => {}
                    })
                    .map_err(|error| {
                        access_removed |= error.is_unpaired_device();
                        error.message
                    })
                });
                let link = match result {
                    Ok(link) => link,
                    Err(_) if access_removed => {
                        inbox.send(Incoming::AccessRemoved);
                        return;
                    }
                    Err(error) => {
                        inbox.send(Incoming::RemoteError(error));
                        return;
                    }
                };
                {
                    let mut outbox = serving.lock();
                    if outbox.closed {
                        drop(outbox);
                        link.close();
                        return;
                    }
                    outbox.remote = Some(link.clone());
                }
                let id = link.client_id();
                let ready = bootstrap(&link, None, &serving)
                    .inspect(|_| attach_the_shown_workspace(&link, shown))
                    .map(|connected| Connected {
                        server: crate::terminal::host_link::server_at(&link),
                        machine: machine_of(&link),
                        ..connected
                    })
                    .and_then(|connected| Ok((connected, read_keymap(&link)?)));
                match ready {
                    Ok((connected, keymap)) => {
                        serving.relaying.store(true, Ordering::Release);
                        if inbox.send(Incoming::Keymap {
                            generation,
                            keymap: Some(keymap),
                        }) && inbox.send(Incoming::Connected(Box::new(connected)))
                            && drain(&serving, &link, &id, &inbox)
                        {
                            inbox.send(Incoming::Disconnected);
                        }
                    }
                    Err(error) => {
                        inbox.send(Incoming::RemoteError(error.message));
                    }
                }
                serving.close(&link);
                serving.lock().remote = None;
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { shared, incoming })
    }

    pub(crate) fn control(&self) -> Option<Link> {
        self.shared.lock().remote.clone()
    }

    pub(crate) fn close_after(&self, farewells: Vec<std::thread::JoinHandle<()>>) {
        lock_farewells(&self.shared).extend(farewells);
    }

    pub(crate) fn send(&self, request: Request) {
        self.shared.push(request);
    }

    pub(crate) fn try_recv(&self) -> Option<Incoming> {
        self.incoming.try_recv().ok()
    }
}

impl Drop for LayoutLink {
    fn drop(&mut self) {
        let remote = {
            let mut outbox = self.shared.lock();
            outbox.closed = true;
            outbox.remote.take()
        };
        if let Some(link) = remote {
            let shared = Arc::clone(&self.shared);
            smol::spawn(smol::unblock(move || shared.close(&link))).detach();
        }
        self.shared.ready.notify_all();
    }
}

fn machine_of(link: &Link) -> Option<String> {
    let status = call(link, "server.status", json!({})).ok()?;
    status["host_id"].as_str().map(str::to_owned)
}

fn call(link: &Link, method: &str, params: Value) -> Result<Value, LinkError> {
    link.call(method, params, CALL_DEADLINE)
}

fn apply_ops(link: &Link, ops: Vec<Value>) -> Result<Value, LinkError> {
    let mut asked = json!({"ops": ops});
    if !link.supports("layout.apply", &asked) {
        let ops = asked["ops"].as_array_mut().into_iter().flatten();
        ops.for_each(move_as_an_older_server_does);
    }
    call(link, "layout.apply", asked)
}

fn move_as_an_older_server_does(op: &mut Value) {
    if op["op"] == "move_tab"
        && op["focus"] == true
        && op["before"].is_null()
        && let Some(fields) = op.as_object_mut()
    {
        fields.remove("focus");
        fields.remove("before");
    }
}

fn attach_the_shown_workspace(link: &Link, shown: Option<u64>) {
    let Some(workspace) = shown else {
        return;
    };
    match call(link, "workspace.attach", json!({"workspace_id": workspace})) {
        Ok(_) => crate::terminal::note_ownership_scope_change(),
        Err(error) => log::debug!("paneflow: the shown workspace was not attached: {error:?}"),
    }
}

fn bootstrap(link: &Link, preferred: Option<u64>, shared: &Shared) -> Result<Connected, LinkError> {
    let check_open = || {
        if shared.closed() {
            Err(LinkError::of_response(
                &json!({"code": "cancelled", "message": "Layout connection cancelled"}),
            ))
        } else {
            Ok(())
        }
    };
    check_open()?;
    let answered = call(
        link,
        "client.bootstrap",
        json!({"preferred_workspace_id": preferred}),
    )?;
    let bootstrap: Bootstrap = serde_json::from_value(answered)
        .map_err(|error| LinkError::of_response(&json!({"message": error.to_string()})))?;
    check_open()?;
    let notices = unshown_notices(link, &bootstrap.status);
    call(link, "workspace.attach_all", json!({"event_scope": "all"}))?;
    crate::terminal::note_ownership_scope_change();
    let write_error = bootstrap.status["layout"]["write_error"]
        .as_str()
        .map(str::to_owned);
    let limits =
        serde_json::from_value(bootstrap.status["layout"]["limits"].clone()).unwrap_or_default();
    let mut views = Vec::with_capacity(bootstrap.workspaces.len());
    let first = bootstrap.view.as_ref().map(|view| view.workspace_id);
    if let Some(view) = bootstrap.view {
        views.push(view);
    }
    for row in &bootstrap.workspaces {
        if Some(row.workspace_id) == first {
            continue;
        }
        check_open()?;
        match read_view(link, row.workspace_id)? {
            Some(view) => views.push(view),
            None => continue,
        }
    }
    let rows = bootstrap.workspaces;
    Ok(Connected {
        machine: None,
        server: None,
        rows,
        views,
        limits,
        notices,
        write_error,
    })
}

fn read_set_aside(link: &Link) -> Option<set_aside::Held> {
    let read = |method| match call(link, method, json!({})) {
        Ok(answer) => Some(answer),
        Err(error) => {
            log::warn!("paneflow: {method} did not describe the layout set aside: {error:?}");
            None
        }
    };
    let status = read("worker.status")?;
    Some(set_aside::Held::of(
        &status,
        read("agent.snapshot").as_ref(),
    ))
}

fn unshown_notices(link: &Link, status: &Value) -> Vec<LayoutNotice> {
    let layout = &status["layout"];
    if layout["shown"] == true {
        return Vec::new();
    }
    let notices: Vec<Notice> =
        serde_json::from_value(layout["notices"].clone()).unwrap_or_default();
    if notices.is_empty() {
        return Vec::new();
    }
    let held = read_set_aside(link);
    notices
        .into_iter()
        .map(|notice| {
            let kept = std::fs::metadata(&notice.kept).ok();
            LayoutNotice {
                reason: notice.reason,
                told: match &held {
                    Some(held) => held.explain(&notice),
                    None => Told::of(&notice),
                },
                kept_bytes: kept.as_ref().map_or(0, std::fs::Metadata::len),
                kept_age_seconds: kept
                    .and_then(|kept| kept.modified().ok()?.elapsed().ok())
                    .map(|age| age.as_secs()),
            }
        })
        .collect()
}

fn read_keymap(link: &Link) -> Result<ClientKeymap, LinkError> {
    serde_json::from_value(call(link, "client.keymap", json!({}))?)
        .map_err(|error| LinkError::of_response(&json!({"message": error.to_string()})))
}

fn read_view(link: &Link, workspace: u64) -> Result<Option<WorkspaceView>, LinkError> {
    match call(link, "workspace.view", json!({"workspace_id": workspace})) {
        Ok(view) => serde_json::from_value(view)
            .map(Some)
            .map_err(|error| LinkError::of_response(&json!({"message": error.to_string()}))),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_not_found(error: &LinkError) -> bool {
    error.code == "not_found" || error.reason() == Some("not_found")
}

fn serve(shared: Arc<Shared>, endpoint: &Path, preferred: Option<u64>, inbox: &Inbox) {
    let mut announced = false;
    while crate::server_update::is_checking() {
        if !shared.pause(CHECK_POLL) {
            return;
        }
    }
    loop {
        if shared.closed() {
            return;
        }
        let link = match crate::control_link::link(endpoint) {
            Ok(link) => link,
            Err(error) => {
                if !announced {
                    announced = true;
                    log::debug!("paneflow: the layout client cannot reach the server: {error}");
                    if !inbox.send(Incoming::Unavailable) {
                        return;
                    }
                }
                if !shared.pause(RETRY) {
                    return;
                }
                continue;
            }
        };
        if !shared.relaying.load(Ordering::Acquire) {
            start_relay(endpoint, inbox.clone(), &shared);
        }
        let connected = match bootstrap(&link, preferred, &shared) {
            Ok(connected) => connected,
            Err(error) => {
                log::debug!("paneflow: the layout bootstrap failed: {error:?}");
                if !shared.pause(RETRY) {
                    return;
                }
                continue;
            }
        };
        announced = false;
        let client_id = link.client_id();
        shared.lock().queue.clear();
        if !inbox.send(Incoming::Connected(Box::new(connected))) {
            return;
        }
        if !drain(&shared, &link, &client_id, inbox) {
            return;
        }
        if !shared.pause(RETRY) {
            return;
        }
    }
}

fn drain(shared: &Shared, link: &Link, client_id: &str, inbox: &Inbox) -> bool {
    loop {
        let Some(next) = shared.next() else {
            return false;
        };
        if link.client_id() != client_id || !shared.relaying.load(Ordering::Acquire) {
            return true;
        }
        let Some(request) = next else {
            continue;
        };
        let incoming = match request {
            Request::Apply { token, ops } => match apply_ops(link, ops) {
                Ok(applied) => Incoming::Applied {
                    token,
                    ids: placeholder_ids(&applied["ids"]),
                },
                Err(error) if error.is_transport() => {
                    let _ = inbox.send(Incoming::Refused {
                        token,
                        not_found: false,
                        reason: "unreachable".to_string(),
                        limit: None,
                        message: error.message,
                    });
                    return true;
                }
                Err(error) => Incoming::Refused {
                    token,
                    not_found: is_not_found(&error),
                    limit: error
                        .data
                        .as_ref()
                        .and_then(|data| usize::try_from(data["limit"].as_u64()?).ok()),
                    reason: error.reason().unwrap_or(&error.code).to_string(),
                    message: error.message,
                },
            },
            Request::HoldUnsaved { tabs } => {
                match call(link, "layout.hold_unsaved", json!({"tabs": tabs})) {
                    Ok(_) => Incoming::UnsavedAnswered { refused: None },
                    Err(error) if error.is_transport() => {
                        let _ = inbox.send(Incoming::UnsavedAnswered {
                            refused: Some(error.message),
                        });
                        return true;
                    }
                    Err(error) => Incoming::UnsavedAnswered {
                        refused: Some(error.message),
                    },
                }
            }
            Request::HoldLayer { layer, bounds } => {
                let params = json!({"layer_id": layer, "bounds": bounds});
                match call(link, "layout.hold_layer", params) {
                    Err(error) if error.is_transport() => {
                        let _ = inbox.send(Incoming::LayerAnswered);
                        return true;
                    }
                    Err(error) => {
                        log::debug!("paneflow: the server did not hold a floating layer: {error}");
                    }
                    Ok(_) => {}
                }
                Incoming::LayerAnswered
            }
            Request::View { workspace } => match read_view(link, workspace) {
                Ok(Some(view)) => Incoming::Viewed(Box::new(view)),
                Ok(None) => Incoming::ViewGone { workspace },
                Err(error) => {
                    log::debug!("paneflow: workspace.view failed: {error:?}");
                    return true;
                }
            },
            Request::Ports { mut sessions } => {
                let Some(session) = sessions.pop() else {
                    continue;
                };
                if !sessions.is_empty() {
                    shared.push(Request::Ports { sessions });
                }
                let read = call(link, "surface.ports", json!({"session": session}));
                match read.map(serde_json::from_value) {
                    Ok(Ok(ports)) => Incoming::Ports { session, ports },
                    Ok(Err(error)) => {
                        log::warn!("paneflow: surface.ports did not parse: {error}");
                        continue;
                    }
                    Err(error) if error.is_transport() => return true,
                    Err(error) => {
                        log::debug!("paneflow: surface.ports failed: {error:?}");
                        continue;
                    }
                }
            }
            Request::Programs => match call(link, "agent.snapshot", json!({})) {
                Ok(snapshot) => Incoming::Programs(Some(
                    snapshot["sessions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(row_from_snapshot)
                        .collect(),
                )),
                Err(error) if error.is_transport() => return true,
                Err(error) => {
                    log::debug!("paneflow: agent.snapshot failed: {error:?}");
                    Incoming::Programs(None)
                }
            },
            Request::Hosts => match call(link, "hosts.list", json!({})).and_then(|value| {
                serde_json::from_value(value)
                    .map_err(|error| LinkError::of_response(&json!({"message":error.to_string()})))
            }) {
                Ok(list) => Incoming::Hosts(list),
                Err(error) => {
                    log::warn!("paneflow: hosts.list failed: {error}");
                    continue;
                }
            },
            Request::SurfaceCatalog => match call(link, "surface_type.list", json!({}))
                .map_err(|error| error.message)
                .and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))
            {
                Ok(catalog) => Incoming::SurfaceCatalog(catalog),
                Err(error) => {
                    log::debug!("paneflow: cannot read the surface catalog: {error}");
                    continue;
                }
            },
            Request::TerminalOn {
                host,
                beside,
                direction,
            } => {
                open_terminal_on(link, &host, beside, direction, inbox);
                continue;
            }
            Request::NewSession { name } => {
                match call(link, "workspace.create", json!({"name": name})) {
                    Ok(created) => match created["workspace_id"].as_u64() {
                        Some(workspace) => Incoming::SessionOpened(workspace),
                        None => continue,
                    },
                    Err(error) if error.is_transport() => {
                        let _ = inbox.send(Incoming::SessionNotOpened(error.message));
                        return true;
                    }
                    Err(error) => Incoming::SessionNotOpened(error.message),
                }
            }
            Request::Keymap => match read_keymap(link) {
                Ok(keymap) => Incoming::Keymap {
                    generation: shared.generation,
                    keymap: Some(keymap),
                },
                Err(error) if error.is_transport() => return true,
                Err(error) => {
                    log::warn!("paneflow: cannot read the server shortcuts: {error}");
                    Incoming::Keymap {
                        generation: shared.generation,
                        keymap: None,
                    }
                }
            },
            Request::List => match call(link, "workspace.list", json!({})) {
                Ok(listed) => match serde_json::from_value::<WorkspaceList>(listed) {
                    Ok(list) => Incoming::Listed(list.workspaces),
                    Err(error) => {
                        log::warn!("paneflow: workspace.list did not parse: {error}");
                        continue;
                    }
                },
                Err(error) => {
                    log::debug!("paneflow: workspace.list failed: {error:?}");
                    return true;
                }
            },
        };
        if !inbox.send(incoming) {
            return false;
        }
    }
}

fn open_terminal_on(
    link: &Link,
    host: &str,
    beside: Option<u64>,
    direction: Option<SplitDirection>,
    inbox: &Inbox,
) {
    let mut params = json!({"variant": "terminal.shell", "host": host});
    if let Some(surface) = beside {
        params["surface_id"] = json!(surface);
    }
    if let Some(direction) = direction {
        params["direction"] = json!(direction);
    }
    let (link, answers) = (link.clone(), inbox.clone());
    let spawned = std::thread::Builder::new()
        .name("paneflow-terminal-on-host".into())
        .spawn(move || {
            if let Err(error) = link.call("surface.create", params, REACH_DEADLINE) {
                let _ = answers.send(Incoming::TerminalNotOpened(error.message));
            }
        });
    if let Err(error) = spawned {
        let _ = inbox.send(Incoming::TerminalNotOpened(error.to_string()));
    }
}

fn placeholder_ids(ids: &Value) -> BTreeMap<u64, u64> {
    ids.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(placeholder, id)| Some((placeholder.parse().ok()?, id.as_u64()?)))
        .collect()
}

fn start_relay(endpoint: &Path, inbox: Inbox, shared: &Arc<Shared>) {
    let subscription = match crate::control_link::subscribe_events(endpoint, &VIEW_EVENTS) {
        Ok(subscription) => subscription,
        Err(error) => {
            log::debug!("paneflow: cannot subscribe to the layout events: {error}");
            return;
        }
    };
    shared.relaying.store(true, Ordering::Release);
    let relay = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("paneflow-layout-events".into())
        .spawn(move || {
            while let Ok(frame) = subscription.recv() {
                let incoming = match frame {
                    StreamFrame::Frame(tagged) => match relayed(&tagged) {
                        Some(incoming) => incoming,
                        None => continue,
                    },
                    StreamFrame::Disconnected => Incoming::Disconnected,
                    StreamFrame::Resumed => Incoming::Resumed,
                    StreamFrame::Restarted(_) => continue,
                };
                if !inbox.send(incoming) {
                    relay.relaying.store(false, Ordering::Release);
                    return;
                }
            }
            relay.relaying.store(false, Ordering::Release);
            relay.ready.notify_all();
            if !relay.closed() {
                let _ = inbox.send(Incoming::Disconnected);
            }
        });
    if spawned.is_err() {
        shared.relaying.store(false, Ordering::Release);
    }
}

pub(crate) fn relayed(tagged: &Value) -> Option<Incoming> {
    let payload = &tagged["payload"];
    Some(match tagged["event"].as_str()? {
        "workspace_view_changed" => Incoming::ViewChanged {
            workspace: payload["workspace_id"].as_u64()?,
            revision: payload["data"]["revision"].as_u64()?,
        },
        "hosts_changed" => Incoming::HostsChanged,
        "workspaces_changed" => Incoming::ListChanged,
        "surface_event" => Incoming::Surface(payload.clone()),
        "agent_changed" => Incoming::Agent(payload.clone()),
        paneflow_api::methods::events::SURFACE_TYPES_CHANGED => Incoming::SurfaceCatalogChanged,
        paneflow_api::methods::events::USAGE_CHANGED => {
            Incoming::Usage(payload["data"]["usage"].clone())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_change_names_its_workspace_and_revision_and_a_foreign_event_is_ignored() {
        let changed = json!({"event": "workspace_view_changed", "payload": {"type": "workspace_view_changed", "workspace_id": 3, "data": {"revision": 41}}});
        assert_eq!(
            relayed(&changed),
            Some(Incoming::ViewChanged {
                workspace: 3,
                revision: 41
            })
        );
        assert_eq!(
            relayed(&json!({"event": "workspaces_changed", "payload": {}})),
            Some(Incoming::ListChanged)
        );
        assert_eq!(
            relayed(&json!({"event": "tab.created", "payload": {}})),
            None
        );
    }

    #[test]
    fn a_tab_dragged_to_another_workspace_moves_on_an_older_server_too() {
        use crate::test_server::{Relay, TestServer, call};
        use paneflow_wire::{SilenceLimits, link::LinkHello};

        const PATIENCE: Duration = Duration::from_secs(60);
        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let config = json!({"default_shell": shell, "shell_integration": false});
        std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
        let server = TestServer::start(home.path());
        let ask = |method: &str, params: Value| call(&server.endpoint, method, params, PATIENCE);
        let [from, to] = ["from", "to"].map(|name| {
            let made = ask(
                "workspace.create",
                json!({"name": name, "cwd": home.path()}),
            );
            made["workspace_id"].as_u64().unwrap()
        });
        let view = |workspace: u64| ask("workspace.view", json!({"workspace_id": workspace}));
        let tab = view(from)["tabs"][0]["tab_id"].as_u64().unwrap();
        let dragged = json!(paneflow_layout::Op::MoveTab {
            tab: paneflow_layout::TabId(tab),
            workspace: paneflow_layout::WorkspaceId(to),
            index: Some(0),
            before: None,
            focus: true,
        });
        let since = paneflow_api::history::History::shipped()
            .request_since("layout.apply", &json!({"ops": [dragged.clone()]}));
        let relay = Arc::new(Relay::default());
        relay.speaks.store(since - 1, Ordering::Release);
        let link = Link::open(
            relay.to("older", &server.endpoint, SilenceLimits::default()),
            LinkHello::new("window", "paneflow-test", "test"),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(link.revision(), Some(since - 1));
        let moved = apply_ops(&link, vec![dragged]);
        assert!(moved.is_ok(), "{moved:?}");
        let shown = view(to);
        assert_eq!(shown["tabs"][0]["tab_id"], tab, "{shown}");
        assert_eq!(shown["active_tab_id"], tab, "{shown}");
        link.close();
        server.stop();
    }

    #[test]
    fn a_terminal_asked_on_a_saved_machine_opens_in_the_local_layout_or_says_why() {
        use crate::test_server::{Network, TestServer, call, pair_through, pairing_address};

        const PATIENCE: Duration = Duration::from_secs(60);
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let home = |more: Value| {
            let home = tempfile::tempdir().unwrap();
            let mut config = json!({"default_shell": shell, "shell_integration": false});
            config
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
            home
        };
        let address = pairing_address();
        let network = Network::to(address);
        let far_home = home(json!({"server": {"pairing": {"listen": [address.to_string()]}}}));
        let near_home = home(json!({}));
        let far = TestServer::start(far_home.path());
        let near = TestServer::start(near_home.path());
        let (entry, _) = pair_through(&network, &far, near_home.path());
        let own = crate::control_link::link(&near.endpoint).unwrap();
        entry.register(&own, "Studio").unwrap();
        let host = network.saved_as_a_host(&entry).id;
        let folder = json!({"name": "here", "cwd": near_home.path()});
        let workspace =
            call(&near.endpoint, "workspace.create", folder, PATIENCE)["workspace_id"].clone();
        let shown = || {
            let asked = json!({"workspace_id": workspace});
            let view = call(&near.endpoint, "workspace.view", asked, PATIENCE);
            view["tabs"][0]["panes"].as_array().unwrap().clone()
        };
        let first = shown()[0]["surface"]["surface_id"].as_u64();
        assert!(first.is_some(), "{:?}", shown());

        let link = LayoutLink::start(near.endpoint.clone(), None, None).unwrap();
        while !matches!(
            link.incoming
                .recv_timeout(PATIENCE)
                .expect("the link opens"),
            Incoming::Connected(_)
        ) {}
        link.send(Request::TerminalOn {
            host: "nowhere".into(),
            beside: first,
            direction: None,
        });
        let refused = loop {
            let incoming = link.incoming.recv_timeout(PATIENCE);
            if let Incoming::TerminalNotOpened(message) = incoming.expect("the reason comes") {
                break message;
            }
        };
        assert!(refused.contains("nowhere"), "{refused}");
        assert_eq!(shown().len(), 1);

        link.send(Request::TerminalOn {
            host: host.clone(),
            beside: first,
            direction: Some(SplitDirection::Vertical),
        });
        let deadline = std::time::Instant::now() + PATIENCE;
        while shown().len() < 2 {
            for incoming in link.incoming.try_iter() {
                assert!(
                    !matches!(incoming, Incoming::TerminalNotOpened(_)),
                    "{incoming:?}"
                );
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", shown());
            std::thread::sleep(Duration::from_millis(20));
        }
        let hosts: Vec<Value> = shown()
            .iter()
            .map(|pane| pane["surface"]["host"].clone())
            .collect();
        assert_eq!(hosts, [Value::Null, json!(host)]);
        drop(link);
        drop(own);
        network.cut();
    }

    #[test]
    fn the_answer_maps_each_placeholder_to_the_id_the_server_gave() {
        let ids = placeholder_ids(&json!({"4503599627370496": 17, "4503599627370497": 18}));
        assert_eq!(
            ids,
            BTreeMap::from([(4_503_599_627_370_496, 17), (4_503_599_627_370_497, 18)])
        );
    }
}
