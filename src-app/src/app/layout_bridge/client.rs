use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use paneflow_api::methods::config::{ClientKeymap, KEYMAP_CHANGED};
use paneflow_api::methods::events::WORKSPACE_DETACHED_CHANGED;
use paneflow_api::methods::hosts::HostList;
use paneflow_api::methods::workspace::{
    Bootstrap, DetachedInventory, WorkspaceList, WorkspaceRow, WorkspaceView,
};
use paneflow_config::schema::HostInstanceToken;
use paneflow_wire::link::{Link, LinkError};
use serde_json::{Value, json};

use crate::app::wake::AppWake;
use crate::control_link::StreamFrame;
use crate::terminal::host_link::LaunchedProgram;

const RETRY: Duration = Duration::from_millis(500);
const CALL_DEADLINE: Duration = Duration::from_secs(10);
const IDLE_CHECK: Duration = Duration::from_millis(500);
pub(crate) const VIEW_EVENTS: [&str; 7] = [
    "hosts_changed",
    "workspace_view_changed",
    WORKSPACE_DETACHED_CHANGED,
    "workspaces_changed",
    "surface_event",
    "agent_changed",
    paneflow_api::methods::events::USAGE_CHANGED,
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
    View {
        workspace: u64,
    },
    Detached {
        workspace: u64,
        token: u64,
    },
    List,
    Hosts,
    Keymap,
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
            Self::View { .. } | Self::Detached { .. } | Self::List | Self::Hosts | Self::Keymap => {
                None
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Connected {
    pub(crate) server: Option<HostInstanceToken>,
    pub(crate) rows: Vec<WorkspaceRow>,
    pub(crate) views: Vec<WorkspaceView>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    Unavailable,
    HostsChanged,
    Hosts(HostList),
    RemoteError(String),
    AccessRemoved,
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
        message: String,
    },
    UnsavedAnswered {
        refused: Option<String>,
    },
    Viewed(Box<WorkspaceView>),
    ViewGone {
        workspace: u64,
    },
    Listed(Vec<WorkspaceRow>),
    ViewChanged {
        workspace: u64,
        revision: u64,
    },
    Detached {
        token: u64,
        inventory: Option<DetachedInventory>,
    },
    DetachedChanged {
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
}

impl Shared {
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
                    );

                    Link::open_once(endpoint, hello, move |_, event| match event {
                        LinkEvent::Event {
                            event_type,
                            payload,
                        } if matches!(
                            event_type.as_str(),
                            "workspace_view_changed"
                                | WORKSPACE_DETACHED_CHANGED
                                | "workspaces_changed"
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
                            && LaunchedProgram::from_event(&payload).is_some() =>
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
                link.close();
                serving.lock().remote = None;
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { shared, incoming })
    }

    pub(crate) fn control(&self) -> Option<Link> {
        self.shared.lock().remote.clone()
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
            smol::spawn(smol::unblock(move || link.close())).detach();
        }
        self.shared.ready.notify_all();
    }
}

fn call(link: &Link, method: &str, params: Value) -> Result<Value, LinkError> {
    link.call(method, params, CALL_DEADLINE)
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
    call(link, "workspace.attach_all", json!({"event_scope": "all"}))?;
    crate::terminal::note_ownership_scope_change();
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
        server: None,
        rows,
        views,
    })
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
            Request::Apply { token, ops } => {
                match call(link, "layout.apply", json!({"ops": ops})) {
                    Ok(applied) => Incoming::Applied {
                        token,
                        ids: placeholder_ids(&applied["ids"]),
                    },
                    Err(error) if error.is_transport() => {
                        let _ = inbox.send(Incoming::Refused {
                            token,
                            not_found: false,
                            reason: "unreachable".to_string(),
                            message: error.message,
                        });
                        return true;
                    }
                    Err(error) => Incoming::Refused {
                        token,
                        not_found: is_not_found(&error),
                        reason: error.reason().unwrap_or(&error.code).to_string(),
                        message: error.message,
                    },
                }
            }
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
            Request::View { workspace } => match read_view(link, workspace) {
                Ok(Some(view)) => Incoming::Viewed(Box::new(view)),
                Ok(None) => Incoming::ViewGone { workspace },
                Err(error) => {
                    log::debug!("paneflow: workspace.view failed: {error:?}");
                    return true;
                }
            },
            Request::Detached { workspace, token } => {
                let inventory = match link.call_if_supported(
                    "workspace.detached",
                    json!({"workspace_id": workspace}),
                    CALL_DEADLINE,
                ) {
                    Ok(Some(value)) => match serde_json::from_value::<DetachedInventory>(value) {
                        Ok(inventory) if inventory.workspace_id == workspace => Some(inventory),
                        _ => {
                            log::warn!(
                                "paneflow: workspace.detached returned an invalid inventory"
                            );
                            None
                        }
                    },
                    Ok(None) => None,
                    Err(error) if error.is_transport() => return true,
                    Err(error) => {
                        log::debug!("paneflow: workspace.detached failed: {error}");
                        None
                    }
                };
                Incoming::Detached { token, inventory }
            }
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
        WORKSPACE_DETACHED_CHANGED => Incoming::DetachedChanged {
            workspace: payload["workspace_id"].as_u64()?,
            revision: payload["data"]["revision"].as_u64()?,
        },
        "hosts_changed" => Incoming::HostsChanged,
        "workspaces_changed" => Incoming::ListChanged,
        "surface_event" => Incoming::Surface(payload.clone()),
        "agent_changed" => Incoming::Agent(payload.clone()),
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
    fn the_answer_maps_each_placeholder_to_the_id_the_server_gave() {
        let ids = placeholder_ids(&json!({"4503599627370496": 17, "4503599627370497": 18}));
        assert_eq!(
            ids,
            BTreeMap::from([(4_503_599_627_370_496, 17), (4_503_599_627_370_497, 18)])
        );
    }
}
