mod access;
mod attach;
mod data;
mod hosts;
mod ownership;
mod roster;
mod selections;
mod targets;
mod terminal_files;
mod terminal_input;
mod terminal_reads;
mod tmux;

use access::Origin;
pub use access::RemoteAccess;
pub use hosts::DeclaredHosts;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::history::{History, server_surfaces};
use paneflow_api::methods::announcements::Announcements;
use paneflow_api::methods::clients::{
    InspectClientParams, InspectedClient, LabelSet, SetLabelParams, SetScriptParams,
    WorkspaceClients, WorkspaceClientsParams, read_label,
};
use paneflow_api::methods::config::ClientDeclaredAction;
use paneflow_api::methods::events;
use paneflow_api::methods::host::{
    ActionResult, ClientCallError, DataConnectParams, DataTicket, ListedClient, NOT_SUPPORTED,
    PERFORM_ACTIONS, PERFORM_DEFAULT_TIMEOUT_MS, PERFORM_MAX_TIMEOUT_MS, PerformParams, Performed,
    ReplyParams,
};
use paneflow_api::methods::server::{
    Admission, CallerIdentity, ListenerStatus, SERVER_STOP, SERVER_VERSION, ServerStopParams,
    ServerStopped, ServerVersionResult, Transport,
};
use paneflow_api::methods::surface_type;
use paneflow_api::methods::workspace::TicketKind;
use paneflow_api::{Method, Owner, Principal};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_peer::PeerRead;
use paneflow_wire::bytes;
use paneflow_wire::{
    Api, ApiError, Call, ClientInfo, ControlLimits, Delivery, ErrorCode, Forwarded, FrontDoor,
    FrontDoorLimits, Hub, Peer, Service,
};
use serde_json::Value;

use super::options::BuildInfo;
use super::presence::{Presence, Present};
use super::{
    CATALOG, ConnectionAliases, ERR_BUSY, ERR_CHECKPOINT_TOO_LARGE, ERR_DEADLINE,
    ERR_FRAME_TOO_LARGE, ERR_GENERATION_MISMATCH, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_LAUNCH_PENDING, ERR_METHOD_NOT_FOUND, ERR_NO_CONTROLLER, ERR_OUTPUT_EVICTED,
    ERR_OWNERSHIP_UNRESOLVED, ERR_PROCESS_UNVERIFIED, ERR_SESSION_LIVE, ERR_SESSION_NOT_FOUND,
    ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN, ERR_SURFACE_GONE, ERR_SURFACE_TAKEN,
    METHOD_AGENT_EVENT, METHOD_AGENT_FOLLOW, METHOD_PEER_CLASSIFY, METHOD_RESUME_ATTEMPT,
    METHOD_TRUST_FOLDER, METHOD_WHOAMI, Placed, SessionHost, agent_event_envelope, answer_request,
    authorize_request, classify_for, classify_read, classify_read_known_as, error_to_envelope,
    handshake, refuse_window_params_from_outside, result_envelope, resume_attempt,
    resume_start_from_unplaced_caller, shutdown_envelope, stop_serving,
};
use crate::host::WriteTarget;
use crate::protocol::ClientHello;
use crate::worker_lane::{BindingOutcome, LaneCaller, SurfaceTicketIssuer};
use paneflow_relay_protocol::Identity as DeviceKey;

const KEYS_CALL_BUDGET: Duration = Duration::from_secs(1);

struct KeyDesk<'a> {
    caller: LaneCaller<'a>,
    identity: &'a Caller,
    revision: u32,
    lane: &'a Arc<dyn crate::worker_lane::WorkerLane>,
}

fn key_clock_ms() -> u64 {
    static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let elapsed = STARTED.get_or_init(Instant::now).elapsed();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn outside_the_workspace(surface: &str, workspace: Option<u64>) -> ApiError {
    let workspace = workspace.unwrap_or_default();
    ApiError::new(
        ErrorCode::NotFound,
        format!("{surface} is not in workspace {workspace}"),
    )
}

fn no_matching_surface() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no matching terminal surface")
}

fn tell_where_it_moved(
    refusal: ApiError,
    lane: &Arc<dyn crate::worker_lane::WorkerLane>,
    (workspace, surface): (u64, u64),
    attachment: Option<&paneflow_api::methods::host::SurfaceAttachment>,
) -> ApiError {
    let place = attachment.and_then(|held| lane.terminal_address(&held.session));
    match place {
        Some((now, held)) if held == surface && now != workspace => refusal.with_data(Some(
            serde_json::json!({ paneflow_api::client_key::MOVED_TO: now }),
        )),
        _ => refusal,
    }
}

fn input_generation(
    host: &SessionHost,
    session: &SessionId,
    attachment: Option<paneflow_api::methods::host::SurfaceAttachment>,
) -> Option<SessionGeneration> {
    let generation = host.current_generation(session)?;
    if attachment.is_some_and(|attachment| {
        attachment.session != session.as_str() || attachment.generation != generation.get()
    }) {
        return None;
    }
    Some(generation)
}

const ONE_SHOT_CLIENT: &str = "paneflow-call";
const METHOD_CLIENT_PERFORM: &str = "client.perform";
const METHOD_CLIENT_LIST: &str = "client.list";
const SERVER_NAME: &str = "Paneflow server";
const METHOD_CLIENT_REPLY: &str = "client.reply";
const METHOD_CLIENT_SET_SCRIPT: &str = "client.set_script";
const WORKSPACE_CLOSED: &str = "workspace.closed";
const SERVER_CLIENT: &str = "server";
const SERVER_CALL_WAIT: Duration = Duration::from_secs(10);
const METHOD_CLIENT_FOLLOW: &str = "client.follow";
const METHOD_CLIENT_UNFOLLOW: &str = "client.unfollow";
pub(crate) const PERFORM_EVENT: &str = events::CLIENT_PERFORM;

fn unsent_request(event: &str, delivery: Delivery, unavailable: String) -> Option<ApiError> {
    match delivery {
        Delivery::Queued { .. } => None,
        Delivery::TooLarge { size, limit } => Some(
            ApiError::new(
                ErrorCode::TooLarge,
                format!("the {event} event is {size} bytes and one message holds at most {limit}"),
            )
            .with_data(Some(serde_json::json!({
                "event_type": event,
                "size": size,
                "limit": limit,
            }))),
        ),
        _ => Some(ApiError::new(ErrorCode::ClientUnavailable, unavailable)),
    }
}
const APP_KIND: &str = "app";
const CONTROL_CLAIM: &str = "paneflow-control";

const DATA_STREAMS: &[&str] = &["session.attach", "session.output"];

const METHOD_DATA_CONNECT: &str = crate::worker_lane::DATA_INSTEAD;
const MAX_REF_BYTES: usize = 256;

const SERVER_WORKSPACE_READS: &[&str] = &["workspace.list", "workspace.current"];

const FOLLOWED: &[&str] = &[METHOD_AGENT_FOLLOW];

pub(super) struct Caller {
    principal: Principal,
    client: String,
    peer: Option<Arc<paneflow_peer::PeerIdentity>>,
    identity: Option<CallerIdentity>,
    present: Option<Arc<Present>>,
    _control: Option<Arc<Peer>>,
    doubt: Option<Doubt>,
    since: Instant,
}

struct Doubt {
    claim: &'static str,
    undecided: bool,
    resolved: std::sync::OnceLock<Box<Caller>>,
}

impl Caller {
    fn on_the_lane<'a>(&'a self, client_id: &'a str) -> LaneCaller<'a> {
        LaneCaller {
            client_id,
            principal: &self.principal,
            peer: self.peer.as_deref(),
            user: match (&self.principal, &self.identity) {
                (Principal::Unverified { .. }, _) => None,
                (_, Some(identity)) => super::identity::user_of(identity),
                (_, None) => Some(super::identity::THIS_USER.to_string()),
            },
        }
    }

    fn process(&self) -> Option<data::ProcessKey> {
        self.peer
            .as_ref()
            .map(|peer| (peer.pid(), peer.started_at()))
    }

    fn explain(&self, mut error: ApiError) -> ApiError {
        use paneflow_api::authorize::{PLACED_AGAIN_ON_THE_NEXT_CALL, REASON_UNVERIFIED_CALLER};
        if self.doubt.as_ref().is_some_and(|doubt| doubt.undecided)
            && let Some(Value::Object(data)) = &mut error.data
            && data.get("reason").and_then(Value::as_str) == Some(REASON_UNVERIFIED_CALLER)
        {
            data.insert(PLACED_AGAIN_ON_THE_NEXT_CALL.to_string(), Value::Bool(true));
        }
        error
    }

    fn without_doubt(&self, host: &SessionHost) -> &Self {
        let (Some(doubt), Some(peer)) = (&self.doubt, &self.peer) else {
            return self;
        };
        if let Some(resolved) = doubt.resolved.get() {
            return resolved;
        }
        let membership = host.classify_peer_within(peer.pid(), peer.started_at(), Duration::ZERO);
        let principal = crate::peer::host_principal(
            membership,
            &ClientHello::control(doubt.claim),
            host.genuine_callers(),
            Some(peer),
        );
        if matches!(principal, Principal::Unverified { .. }) {
            return self;
        }
        doubt.resolved.get_or_init(|| {
            Box::new(Self {
                principal,
                client: self.client.clone(),
                peer: Some(Arc::clone(peer)),
                identity: self.identity.clone(),
                present: self.present.clone(),
                _control: self._control.clone(),
                doubt: None,
                since: Instant::now(),
            })
        })
    }
}

struct Pending {
    client: String,
    answer: SyncSender<Result<Value, ClientCallError>>,
}

struct Question<'a> {
    client_id: &'a str,
    event: &'a str,
    what: &'a str,
    wait: Duration,
}

enum Unanswered {
    Unsent(ApiError),
    Refused(ClientCallError),
    Late(ApiError),
}

impl Unanswered {
    fn into_error(self) -> ApiError {
        match self {
            Self::Unsent(error) | Self::Late(error) => error,
            Self::Refused(error) => ApiError::new(ErrorCode::Conflict, error.message)
                .with_data(Some(serde_json::json!({"client_error": error.code}))),
        }
    }
}

struct PerformWaits {
    default_ms: u64,
    ceiling_ms: u64,
}

impl Default for PerformWaits {
    fn default() -> Self {
        Self {
            default_ms: PERFORM_DEFAULT_TIMEOUT_MS,
            ceiling_ms: PERFORM_MAX_TIMEOUT_MS,
        }
    }
}

impl PerformWaits {
    fn wait(&self, timeout_ms: Option<u64>) -> Duration {
        Duration::from_millis(timeout_ms.unwrap_or(self.default_ms).min(self.ceiling_ms))
    }
}

#[derive(Default)]
struct ServerFacts {
    exit_empty: bool,
    build: BuildInfo,
}

pub(crate) struct ControlShared {
    owners: Mutex<ownership::Owners>,
    started: Instant,
    pub(super) presence: Arc<Presence>,
    listeners: Mutex<Vec<ListenerStatus>>,
    facts: std::sync::OnceLock<ServerFacts>,
    pub(super) network: Arc<super::network::Network>,
    pub(super) pairing: crate::pairing::Service,
    pub(super) tunnels: crate::pairing::Tunnels,
    pub(super) network_plugins: super::network_plugins::Networks,
    hosts: Mutex<()>,
    hub: Arc<Hub>,
    data: Arc<data::DataBook>,
    kept_outputs: crate::kept_output::KeptOutputs,
    performs: Mutex<HashMap<String, Pending>>,
    perform_waits: PerformWaits,
    next_request: AtomicU64,
    teams: Mutex<crate::tmux_compat::teams::TmuxTeams>,
    follows: Mutex<HashMap<(String, String), Arc<AtomicBool>>>,
    attachments: Mutex<HashMap<String, Arc<Mutex<attach::Attachment>>>>,
    roster: roster::Roster,
    plugin_worker: std::sync::OnceLock<std::sync::Weak<dyn crate::worker_lane::WorkerLane>>,
    #[cfg(windows)]
    pub(super) pipe_accept: super::pipe_accept::PipeAccept,
}

impl ControlShared {
    pub(crate) fn client_has_left(&self, client: &str, own_process: Option<u32>) -> bool {
        self.roster.has_left(client, own_process)
    }

    pub(crate) fn forget_launch_screen(&self, session: &SessionId) {
        self.data.forget_launch(session);
    }

    pub(crate) fn set_plugin_worker(&self, worker: &Arc<dyn crate::worker_lane::WorkerLane>) {
        let _ = self.plugin_worker.set(Arc::downgrade(worker));
    }

    fn plugin_notice(&self, notice: crate::worker_lane::PluginNotice) {
        if let Some(worker) = self.plugin_worker.get().and_then(std::sync::Weak::upgrade) {
            worker.plugin_notice(notice);
        }
    }

    pub(crate) fn sweep_streams(&self) {
        self.data.sweep();
        self.kept_outputs.sweep();
    }

    pub(super) fn close_clients(&self) {
        self.hub.close_clients();
    }

    pub(super) fn describe_server(&self, options: &super::ServeOptions) {
        let _ = self.facts.set(ServerFacts {
            exit_empty: options.exit_when_empty_for.is_some(),
            build: options.build.clone(),
        });
    }

    pub(super) fn listens(&self, listener: ListenerStatus) {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(listener);
    }

    fn listeners(&self, host: &SessionHost) -> Vec<ListenerStatus> {
        let endpoint = host.identity().endpoint.clone();
        let primary = ListenerStatus {
            addresses: vec![endpoint.clone()],
            endpoint,
            transport: Transport::LOCAL,
            admission: Admission::PeerCredentials,
            primary: true,
        };
        let network = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        std::iter::once(primary)
            .chain(network)
            .chain(self.pairing.listeners())
            .collect()
    }

    pub(crate) fn new() -> Self {
        Self::speaking(History::shipped())
    }

    pub(crate) fn speaking(history: History) -> Self {
        let hub = Hub::new(history, events::check_event);
        let network = Arc::<super::network::Network>::default();
        Self {
            data: Arc::new(data::DataBook::within(hub.stream_memory())),
            owners: Mutex::default(),
            hub,
            started: Instant::now(),
            presence: Arc::default(),
            listeners: Mutex::default(),
            facts: std::sync::OnceLock::new(),
            pairing: crate::pairing::Service::on(network.clone()),
            tunnels: crate::pairing::Tunnels::on(network.clone()),
            network_plugins: Default::default(),
            network,
            hosts: Mutex::new(()),
            kept_outputs: Default::default(),
            performs: Mutex::new(HashMap::new()),
            perform_waits: PerformWaits::default(),
            next_request: AtomicU64::new(1),
            teams: Mutex::new(crate::tmux_compat::teams::TmuxTeams::default()),
            follows: Mutex::new(HashMap::new()),
            attachments: Mutex::new(HashMap::new()),
            roster: roster::Roster::default(),
            plugin_worker: std::sync::OnceLock::new(),
            #[cfg(windows)]
            pipe_accept: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_perform_waits(default_ms: u64, ceiling_ms: u64) -> Self {
        Self {
            perform_waits: PerformWaits {
                default_ms,
                ceiling_ms,
            },
            ..Self::new()
        }
    }

    fn attachments(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Mutex<attach::Attachment>>>> {
        self.attachments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn attach(
        &self,
        client_id: &str,
        change: impl FnOnce(&mut attach::Attachment),
    ) -> (Arc<Mutex<attach::Attachment>>, bool) {
        let mut attachments = self.attachments();
        let fresh = !attachments.contains_key(client_id);
        let attachment = Arc::clone(attachments.entry(client_id.to_string()).or_default());
        change(&mut attachment.lock().unwrap_or_else(PoisonError::into_inner));
        (attachment, fresh)
    }

    fn attachment_sink(
        self: &Arc<Self>,
        client_id: &str,
        attachment: Arc<Mutex<attach::Attachment>>,
        lane: std::sync::Weak<dyn crate::worker_lane::WorkerLane>,
        local_owner: bool,
    ) -> crate::worker_lane::FrameSink {
        let alive = Arc::new(AtomicBool::new(true));
        if let Some(earlier) = self.follows().insert(
            (client_id.to_string(), attach::ATTACH_FOLLOW.to_string()),
            Arc::clone(&alive),
        ) {
            earlier.store(false, Ordering::Release);
        }
        let shared = Arc::downgrade(self);
        let client = client_id.to_string();
        Box::new(move |frame| {
            let crate::worker_lane::Frame {
                value: mut frame,
                layouts,
            } = frame;
            if !alive.load(Ordering::Acquire) {
                return false;
            }
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            match frame.get("type").and_then(Value::as_str) {
                Some("keepalive") => return true,
                Some("end") => {
                    shared.leave_attachments(&client);
                    shared.stop_follow(&client, attach::ATTACH_FOLLOW);
                    return false;
                }
                _ => {}
            }
            let workspace = frame["workspace_id"].as_u64();
            let closed = workspace.filter(|_| frame["type"] == WORKSPACE_CLOSED);
            let mut missed = None;
            let followed = attachment.lock().unwrap_or_else(PoisonError::into_inner);
            if followed.passes(&frame) {
                missed = lane
                    .upgrade()
                    .and_then(|lane| lane.script_event(&client, &frame));
                shared.tailnet_login_link(&mut frame, local_owner);
                let (kind, payload) = attach::delivered(frame);
                shared.hub.publish_at(&client, &kind, payload, layouts);
            }
            drop(followed);
            if let Some(missed) = missed {
                shared.script_missed(&client, workspace, &missed);
            }
            if let Some(closed) = closed {
                attachment
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove_workspace(closed);
                shared.places_changed(&client, None);
            }
            alive.load(Ordering::Acquire)
        })
    }

    fn follows(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Arc<AtomicBool>>> {
        self.follows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start_follow(
        self: &Arc<Self>,
        client_id: &str,
        method: &str,
        local_owner: bool,
    ) -> crate::worker_lane::FrameSink {
        let alive = Arc::new(AtomicBool::new(true));
        if let Some(earlier) = self.follows().insert(
            (client_id.to_string(), method.to_string()),
            Arc::clone(&alive),
        ) {
            earlier.store(false, Ordering::Release);
        }
        let hub = Arc::clone(&self.hub);
        let shared = Arc::downgrade(self);
        let client = client_id.to_string();
        let event = method.to_string();
        Box::new(move |frame| {
            let crate::worker_lane::Frame {
                value: mut frame,
                layouts,
            } = frame;
            if !alive.load(Ordering::Acquire) {
                return false;
            }
            if frame.get("type").and_then(Value::as_str) == Some("keepalive") {
                return true;
            }
            if let Some(shared) = shared.upgrade() {
                shared.tailnet_login_link(&mut frame, local_owner);
            }
            hub.publish_at(&client, &event, frame, layouts);
            alive.load(Ordering::Acquire)
        })
    }

    fn tailnet_login_link(&self, frame: &mut Value, local_owner: bool) {
        if local_owner
            && frame["type"] == "tailscale_status_changed"
            && frame["data"]["state"] == "needs_login"
            && let Some(auth_url) = self.network_plugins.tailscale.state(true).auth_url
        {
            frame["data"]["auth_url"] = Value::String(auth_url);
        }
    }

    fn stop_follow(&self, client_id: &str, method: &str) -> bool {
        self.follows()
            .remove(&(client_id.to_string(), method.to_string()))
            .inspect(|alive| alive.store(false, Ordering::Release))
            .is_some()
    }

    fn teams(&self) -> std::sync::MutexGuard<'_, crate::tmux_compat::teams::TmuxTeams> {
        self.teams.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn performs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.performs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn list_clients(
        &self,
        mut payload: Value,
        performable: &[&str],
        reader: &ListReader<'_>,
    ) -> Result<Value, ApiError> {
        use paneflow_api::methods::host::{ClientList, ClientListParams};
        if let Some(fields) = payload.as_object_mut() {
            fields.remove("scope_session");
        }
        let asked: ClientListParams = serde_json::from_value(payload).map_err(|error| {
            ApiError::new(
                ErrorCode::BadRequest,
                format!("invalid client.list params: {error}"),
            )
        })?;
        let clients = self
            .roster
            .all()
            .into_iter()
            .filter(|client| reader.lists_every_client || reader.may_ask(client, performable))
            .filter(|client| {
                asked.kinds.as_ref().is_none_or(|kinds| {
                    client
                        .description
                        .as_ref()
                        .and_then(|info| info.kind.as_ref())
                        .is_some_and(|kind| kinds.contains(kind))
                })
            })
            .filter(|client| {
                asked
                    .performs
                    .as_ref()
                    .is_none_or(|action| !client.is_lost() && client.performs(action))
            })
            .filter(|client| {
                asked
                    .workspace_id
                    .is_none_or(|workspace| client.is_attached_to(workspace))
            })
            .map(|client| reader.describe(&client, performable))
            .collect();
        Ok(serde_json::json!(ClientList { clients }))
    }

    fn inspect_client(
        &self,
        payload: Value,
        performable: &[&str],
        reader: &ListReader<'_>,
    ) -> Result<Value, ApiError> {
        let asked: InspectClientParams = serde_json::from_value(payload).map_err(|error| {
            ApiError::new(
                ErrorCode::BadRequest,
                format!("invalid client.inspect params: {error}"),
            )
        })?;
        let known = self.roster.get(&asked.client_id).ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                format!("no client has the id {}", asked.client_id),
            )
        })?;
        Ok(serde_json::json!(InspectedClient {
            client: reader.describe(&known, performable),
            actions: known.declared(),
        }))
    }

    fn clients_of(&self, workspace: u64, reader: &ListReader<'_>) -> WorkspaceClients {
        let mut clients: Vec<_> = self
            .roster
            .all()
            .iter()
            .filter_map(|known| {
                let own = known.client_id() == reader.client_id;
                known.in_workspace(
                    workspace,
                    own || reader.reads_details,
                    own || !reader.sandboxed,
                )
            })
            .collect();
        clients.sort_by_key(|(order, _)| *order);
        WorkspaceClients {
            clients: clients.into_iter().map(|(_, client)| client).collect(),
        }
    }

    fn perform(
        &self,
        payload: Value,
        requester: &roster::Requester,
    ) -> Result<Performed, ApiError> {
        let asked: PerformParams = serde_json::from_value(payload).map_err(|error| {
            ApiError::new(
                ErrorCode::BadRequest,
                format!("invalid client.perform params: {error}"),
            )
        })?;
        if performed_method(&asked.action).is_none() {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!(
                    "client.perform runs only the actions {}",
                    PERFORM_ACTIONS
                        .iter()
                        .map(|(action, _)| *action)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if !self.hub.connected_clients().contains(&asked.client_id) {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("no connected client has the id {}", asked.client_id),
            ));
        }
        let wait = self.perform_waits.wait(asked.timeout_ms);
        #[cfg(debug_assertions)]
        replay_fits(&asked, wait)?;
        let target = self.reader_of(&asked.client_id);
        let own = asked.client_id == requester.client_id;
        let told = requester.told(own || target.reads_details, own || !target.sandboxed);
        let (client_id, action) = (asked.client_id, asked.action);
        let (origin, args) = (asked.origin.unwrap_or_default(), asked.args);
        let answered = self.ask_client(
            Question {
                client_id: &client_id,
                event: PERFORM_EVENT,
                what: &action,
                wait,
            },
            |request_id| {
                serde_json::json!(events::PerformRequest {
                    request_id,
                    action: action.clone(),
                    args: args.unwrap_or(Value::Null),
                    origin,
                    workspace_id: asked.workspace_id,
                    surface_id: asked.surface_id,
                    requester: Some(told),
                })
            },
        );
        let (outcome, error) = match &answered {
            Ok(_) => (events::PerformOutcome::Performed, None),
            Err(Unanswered::Refused(error)) => (
                match error.code.as_str() {
                    "refused" | NOT_SUPPORTED => events::PerformOutcome::Refused,
                    _ => events::PerformOutcome::Failed,
                },
                Some(error.clone()),
            ),
            Err(Unanswered::Late(error)) => (
                events::PerformOutcome::Timeout,
                Some(ClientCallError {
                    code: ErrorCode::Timeout.as_str().to_string(),
                    message: error.message.clone(),
                }),
            ),
            Err(Unanswered::Unsent(error)) => (
                events::PerformOutcome::Failed,
                Some(ClientCallError {
                    code: error.code.as_str().to_string(),
                    message: error.message.clone(),
                }),
            ),
        };
        self.announce_performed(
            &events::ClientPerformed {
                client_id: client_id.clone(),
                action,
                requester: events::PerformRequester::default(),
                outcome,
                error,
            },
            requester,
        );
        answered
            .map(|result| Performed {
                result: (!result.is_null()).then_some(result),
                performed_by: client_id,
            })
            .map_err(Unanswered::into_error)
    }

    fn ask_client(
        &self,
        question: Question<'_>,
        payload: impl FnOnce(String) -> Value,
    ) -> Result<Value, Unanswered> {
        let Question {
            client_id,
            event,
            what,
            wait,
        } = question;
        let request = format!(
            "perform-{}",
            self.next_request.fetch_add(1, Ordering::Relaxed)
        );
        let (answer, answered) = sync_channel(1);
        let left = answer.clone();
        let _watch = crate::departure::when_the_caller_leaves(move || {
            let _ = left.try_send(Err(ClientCallError::failed(
                "the caller left before the answer",
            )));
        });
        self.performs().insert(
            request.clone(),
            Pending {
                client: client_id.to_string(),
                answer,
            },
        );
        let delivery = self.hub.request(client_id, event, payload(request.clone()));
        let unavailable = format!("client {client_id} cannot receive the action now");
        if let Some(refused) = unsent_request(event, delivery, unavailable) {
            self.performs().remove(&request);
            return Err(Unanswered::Unsent(refused));
        }
        let outcome = answered.recv_timeout(wait);
        self.performs().remove(&request);
        match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(Unanswered::Refused(error)),
            Err(_) => Err(Unanswered::Late(ApiError::new(
                ErrorCode::Timeout,
                format!(
                    "client {client_id} did not answer {what} within {} ms",
                    wait.as_millis()
                ),
            ))),
        }
    }

    fn reply(&self, client_id: &str, payload: Value) -> Result<Value, ApiError> {
        let answered: ReplyParams = serde_json::from_value(payload).map_err(|error| {
            ApiError::new(
                ErrorCode::BadRequest,
                format!("invalid client.reply params: {error}"),
            )
        })?;
        let mut performs = self.performs();
        let Some(pending) = performs
            .get(&answered.request_id)
            .filter(|pending| pending.client == client_id)
        else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!(
                    "no client.perform {} awaits an answer from this client",
                    answered.request_id
                ),
            ));
        };
        let outcome = match answered.error {
            Some(error) => Err(error.clipped()),
            None => Ok(answered.result.unwrap_or(Value::Null)),
        };
        let delivered = pending.answer.try_send(outcome).is_ok();
        performs.remove(&answered.request_id);
        Ok(serde_json::json!({"delivered": delivered}))
    }

    fn leave_attachments(&self, client_id: &str) {
        self.attachments().remove(client_id);
        self.places_changed(client_id, None);
    }

    fn client_ended(&self, client_id: &str) {
        self.attachments().remove(client_id);
        self.follows().retain(|(client, _), alive| {
            if client != client_id {
                return true;
            }
            alive.store(false, Ordering::Release);
            false
        });
        let mut performs = self.performs();
        performs.retain(|_, pending| {
            if pending.client != client_id {
                return true;
            }
            let _ = pending.answer.try_send(Err(ClientCallError::failed(format!(
                "client {client_id} disconnected"
            ))));
            false
        });
    }
}

struct ListReader<'a> {
    client_id: &'a str,
    lists_every_client: bool,
    reads_details: bool,
    sandboxed: bool,
}

impl ListReader<'_> {
    fn may_ask(&self, client: &roster::Known, performable: &[&str]) -> bool {
        performable.iter().any(|action| client.performs(action))
    }

    fn describe(&self, client: &roster::Known, performable: &[&str]) -> ListedClient {
        let own = client.client_id() == self.client_id;
        let named = own || !self.sandboxed || self.may_ask(client, performable);
        client.listed(own || self.reads_details, named)
    }
}

pub(super) struct HostApi {
    me: std::sync::OnceLock<std::sync::Weak<HostApi>>,
    host: Arc<SessionHost>,
    shared: Arc<ControlShared>,
    origin: Origin,
    shutdown: Arc<AtomicBool>,
    aliases: Mutex<HashMap<String, Arc<Mutex<ConnectionAliases>>>>,
}

pub(super) fn front_door(host: Arc<SessionHost>, shutdown: Arc<AtomicBool>) -> FrontDoor {
    local_front_door(host, shutdown, Origin::Local)
}

#[cfg(unix)]
pub(super) fn front_door_of_account(
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    uid: u32,
) -> FrontDoor {
    local_front_door(host, shutdown, Origin::OtherAccount(uid))
}

fn local_front_door(
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    origin: Origin,
) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        origin,
        shutdown,
        aliases: Mutex::new(HashMap::new()),
        me: std::sync::OnceLock::new(),
    })
}

pub(super) fn pane_front_door(host: Arc<SessionHost>, pane: Principal) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        origin: Origin::Pane(pane),
        shutdown: Arc::new(AtomicBool::new(false)),
        aliases: Mutex::new(HashMap::new()),
        me: std::sync::OnceLock::new(),
    })
}

pub fn remote_front_door(
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    access: RemoteAccess,
) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        origin: Origin::Remote(access),
        shutdown,
        aliases: Mutex::new(HashMap::new()),
        me: std::sync::OnceLock::new(),
    })
}

fn door(api: HostApi) -> FrontDoor {
    let hub = Arc::clone(&api.shared.hub);
    let host = Arc::downgrade(&api.host);
    hub.read_layouts_from(Box::new(move || {
        host.upgrade()
            .and_then(|host| host.worker_lane().map(|lane| lane.layouts()))
            .unwrap_or_default()
    }));
    let provider = Arc::new(data::HostData {
        host: Arc::clone(&api.host),
        book: Arc::clone(&api.shared.data),
        origin: api.origin.clone(),
        shutdown: Arc::clone(&api.shutdown),
    });
    let control = ControlLimits::default();
    let data = paneflow_wire::data::DataLimits::default();
    #[cfg(test)]
    let control = ControlLimits {
        ping_interval: api.host.timings().control_idle_period(),
        ..control
    };
    #[cfg(test)]
    let data = paneflow_wire::data::DataLimits {
        ping_interval: api.host.timings().keepalive_period(),
        ..data
    };
    let guide = Arc::new(Guide {
        host: Arc::clone(&api.host),
        written: Mutex::default(),
    });
    let service = Arc::new(api);
    let dialer = Arc::clone(&service);
    let network = Arc::clone(&service);
    let tailnet = Arc::clone(&service);
    let _ = service.me.set(Arc::downgrade(&service));
    Api::new(service, hub, control)
        .front_door(FrontDoorLimits::default())
        .get(
            paneflow_api::help::HELP_PATH,
            guide.page("application/json", |guide| &guide.json),
        )
        .get(
            paneflow_api::help::LLMS_PATH,
            guide.page("text/plain; charset=utf-8", |guide| &guide.text),
        )
        .get(
            paneflow_api::help::LLMS_HTML_PATH,
            guide.page("text/html; charset=utf-8", |guide| &guide.html),
        )
        .tunnel(
            crate::pairing::DIAL_PATH,
            Arc::new(move |head, peer| dialer.dial_paired(head, peer)),
        )
        .tunnel(
            super::network_plugins::DIAL_PATH,
            Arc::new(move |head, peer| network.dial_network(head, peer)),
        )
        .tunnel(
            super::network_plugins::embedded::PATH,
            Arc::new(move |head, peer| tailnet.dial_tailnet(head, peer)),
        )
        .websocket_any_subprotocol(
            paneflow_wire::data::DATA_PATH,
            Arc::new(move |upgrade| {
                paneflow_wire::data::serve(&*provider, upgrade, data);
            }),
        )
}

impl HostApi {
    fn local_dial_principal(&self, peer: &Peer) -> Result<Principal, ApiError> {
        let refused = || ApiError::new(ErrorCode::Refused, "Local control required.");
        if !matches!(self.origin, Origin::Local) {
            return Err(refused());
        }
        let hello = ClientHello::control(CONTROL_CLAIM);
        let principal =
            classify_read(&self.host, &read_peer(peer), &hello, Instant::now()).principal;
        if matches!(principal, Principal::Unverified { .. }) {
            return Err(refused());
        }
        Ok(principal)
    }

    fn dial_tailnet(
        &self,
        head: &paneflow_wire::http::Head,
        peer: &Peer,
    ) -> Result<Box<dyn paneflow_wire::transport::RemoteStream>, ApiError> {
        let principal = self.local_dial_principal(peer)?;
        let present = self.shared.presence.enter(peer.watch());
        if present.is_turned_away() || self.shutdown.load(Ordering::Acquire) {
            return Err(crate::pairing::stopping());
        }
        crate::pairing::may_use(&self.shared.network)?;
        let query: std::collections::BTreeMap<_, _> =
            url::form_urlencoded::parse(head.query.as_deref().unwrap_or_default().as_bytes())
                .collect();
        let host = query
            .get("host")
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
            .filter(|host| super::network_plugins::embedded::is_host_name(host))
            .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Expected a Tailscale host."))?;
        let port = query
            .get("port")
            .and_then(|port| port.parse::<std::num::NonZeroU16>().ok())
            .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Expected a TCP port."))?;
        if !self
            .shared
            .allows_tailnet_address(self.host.home(), &host, port.get())?
        {
            return Err(ApiError::new(
                ErrorCode::Refused,
                "Save this address in hosts.list before dialing it.",
            ));
        }
        let tls = query.get("tls").is_some_and(|value| value == "1");
        self.shared
            .network_plugins
            .tailscale
            .dial(&host, port.get(), tls)
            .map_err(|error| super::network_plugins::visible_dial_error(error, &principal))
    }

    fn dial_network(
        &self,
        head: &paneflow_wire::http::Head,
        peer: &Peer,
    ) -> Result<Box<dyn paneflow_wire::transport::RemoteStream>, ApiError> {
        let principal = self.local_dial_principal(peer)?;
        let present = self.shared.presence.enter(peer.watch());
        if present.is_turned_away() || self.shutdown.load(Ordering::Acquire) {
            return Err(crate::pairing::stopping());
        }
        crate::pairing::may_use(&self.shared.network)?;
        let address =
            url::form_urlencoded::parse(head.query.as_deref().unwrap_or_default().as_bytes())
                .find_map(|(name, value)| (name == "address").then_some(value))
                .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Expected address."))?;
        self.shared
            .network_plugins
            .dial(&self.host, &address)
            .map_err(|error| super::network_plugins::visible_dial_error(error, &principal))
    }

    fn dial_paired(
        &self,
        head: &paneflow_wire::http::Head,
        peer: &Peer,
    ) -> Result<Box<dyn paneflow_wire::transport::RemoteStream>, ApiError> {
        let hello = ClientHello::control(CONTROL_CLAIM);
        let is_known = matches!(self.origin, Origin::Local)
            && !matches!(
                classify_read(&self.host, &read_peer(peer), &hello, Instant::now()).principal,
                Principal::Unverified { .. }
            );
        if !is_known {
            return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
        }
        let present = self.shared.presence.enter(peer.watch());
        if present.is_turned_away() || self.shutdown.load(Ordering::Acquire) {
            return Err(crate::pairing::stopping());
        }
        crate::pairing::may_use(&self.shared.network)?;
        let query = head.query.as_deref().unwrap_or_default();
        let server = url::form_urlencoded::parse(query.as_bytes())
            .find_map(|(name, value)| (name == "server").then_some(value))
            .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Expected server."))?;
        self.shared.tunnels.dial(self.host.home(), &server, present)
    }
}

fn remote_peer() -> PeerRead {
    PeerRead::Unverified {
        reason: "remote stream has no local process identity".into(),
    }
}

#[cfg(windows)]
fn read_peer(peer: &Peer) -> PeerRead {
    peer.with_pipe_handle(paneflow_peer::read_pipe_peer)
        .unwrap_or_else(remote_peer)
}

#[cfg(unix)]
fn read_peer(peer: &Peer) -> PeerRead {
    peer.socket_fd()
        .map_or_else(remote_peer, paneflow_peer::read_unix_peer)
}

fn performable_actions(host: &SessionHost, principal: &Principal) -> Vec<&'static str> {
    PERFORM_ACTIONS
        .iter()
        .filter(|(action, _)| *action != DISPATCH_ACTION_NAME)
        .filter(|(action, _)| {
            let mut asked = serde_json::json!({"action": action, "args": {}});
            authorize_perform(host, principal, &Value::Null, &mut asked).is_ok()
        })
        .map(|(action, _)| *action)
        .collect()
}

const DISPATCH_ACTION: &str = "client.dispatch_action";
const DISPATCH_ACTION_NAME: &str = "dispatch_action";

fn authorize_perform(
    host: &SessionHost,
    principal: &Principal,
    id: &Value,
    params: &mut Value,
) -> Result<(), ApiError> {
    let Some(performed) = params["action"].as_str().and_then(performed_method) else {
        return Ok(());
    };
    let mut args = match params.get("args") {
        Some(args @ Value::Object(_)) => args.clone(),
        _ => serde_json::json!({}),
    };
    authorize_request(host, principal, id, performed, &mut args)
        .map_err(|envelope| api_error(&envelope))?;
    if let Some(fields) = params.as_object_mut() {
        fields.insert("args".to_string(), args);
    }
    Ok(())
}

impl SessionHost {
    pub(crate) fn knows_remote_surface_client(&self, client: &str) -> bool {
        self.control_shared().roster.get(client).is_some()
    }

    pub fn perform_on_client(
        &self,
        principal: &Principal,
        client_id: &str,
        action: &str,
        args: Value,
    ) -> Result<Value, String> {
        let mut params = serde_json::json!({
            "client_id": client_id,
            "action": action,
            "args": args,
        });
        let requester = roster::Requester {
            client_id: SERVER_CLIENT.to_string(),
            ..roster::Requester::default()
        };
        authorize_perform(self, principal, &Value::Null, &mut params)
            .and_then(|()| self.control_shared().perform(params, &requester))
            .map(|performed| performed.result.unwrap_or(Value::Null))
            .map_err(|error| error.message)
    }

    pub fn queue_on_client(
        &self,
        client_id: &str,
        action: &str,
        args: Option<serde_json::Map<String, Value>>,
    ) -> Result<(), String> {
        let payload = serde_json::json!(events::ClientAction {
            action: action.to_string(),
            args,
            user: false,
            repeat: false,
            window_id: None,
        });
        let delivery = self
            .control_shared()
            .hub
            .request(client_id, events::CLIENT_ACTION, payload);
        let unavailable = format!("client {client_id} cannot receive the action now");
        match unsent_request(events::CLIENT_ACTION, delivery, unavailable) {
            Some(refused) => Err(refused.message),
            None => Ok(()),
        }
    }

    pub fn app_attached_to(&self, workspace: u64) -> Option<String> {
        self.control_shared().roster.latest_app_in(workspace)
    }

    pub fn call_through_client(
        &self,
        client_id: &str,
        server: &str,
        method: &str,
        args: Value,
    ) -> Result<Value, String> {
        self.control_shared()
            .ask_client(
                Question {
                    client_id,
                    event: events::CLIENT_CALL_REQUESTED,
                    what: method,
                    wait: SERVER_CALL_WAIT,
                },
                |request_id| {
                    serde_json::json!(events::ClientCallRequested {
                        request_id,
                        server: server.to_string(),
                        method: method.to_string(),
                        args,
                    })
                },
            )
            .map_err(|unanswered| unanswered.into_error().message)
    }

    pub fn client_connected(&self, client_id: &str) -> bool {
        self.control_shared()
            .hub
            .connected_clients()
            .iter()
            .any(|connected| connected == client_id)
    }
}

#[cfg(debug_assertions)]
const SCROLL_REPLAY: &str = "scroll_replay";

#[cfg(debug_assertions)]
fn replay_fits(asked: &PerformParams, wait: Duration) -> Result<(), ApiError> {
    use paneflow_api::methods::debug::{SCROLL_REPLAY_MAX_DURATION_US, ScrollReplayParams};
    if asked.action != SCROLL_REPLAY {
        return Ok(());
    }
    let Some(replay) = asked
        .args
        .clone()
        .and_then(|args| serde_json::from_value::<ScrollReplayParams>(args).ok())
    else {
        return Ok(());
    };
    let span = replay.span();
    if span > Duration::from_micros(SCROLL_REPLAY_MAX_DURATION_US) {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            format!(
                "the trace spans {} ms; debug.scroll_replay spans at most {} ms",
                span.as_millis(),
                SCROLL_REPLAY_MAX_DURATION_US / 1_000
            ),
        ));
    }
    let longest = replay.longest_answer();
    if longest > wait {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            format!(
                "the replay may take {} ms to answer (a {} ms trace and its setup), longer than the {} ms this client.perform waits; pass timeout_ms up to {PERFORM_MAX_TIMEOUT_MS} or shorten the trace",
                longest.as_millis(),
                span.as_millis(),
                wait.as_millis()
            ),
        ));
    }
    Ok(())
}

fn performed_method(action: &str) -> Option<&'static str> {
    PERFORM_ACTIONS
        .iter()
        .find(|(known, _)| *known == action)
        .map(|(_, method)| *method)
}

fn action_failed(mut error: ApiError) -> ApiError {
    let data = paneflow_api::client_key::mark_action_failed(error.data.take());
    error.with_data(Some(data))
}

fn worker_error(error: crate::worker_lane::LaneError) -> ApiError {
    api_error(&serde_json::json!({
        "error": {"code": error.code, "message": error.message, "data": error.data}
    }))
}

pub(crate) fn api_failure(code: i64, message: String, data: Option<Value>) -> ApiError {
    api_error(&crate::protocol::error_envelope(
        &Value::Null,
        code,
        message,
        data,
    ))
}

pub(crate) fn host_failure(error: crate::HostError) -> ApiError {
    api_error(&error_to_envelope(&Value::Null, error.into()))
}

fn api_error(envelope: &Value) -> ApiError {
    let error = &envelope["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or("the host refused the call")
        .to_string();
    let legacy = error["code"].as_i64().unwrap_or_default();
    let reason = match legacy {
        ERR_BUSY => Some("busy"),
        ERR_GENERATION_MISMATCH => Some("generation_mismatch"),
        ERR_SESSION_NOT_LIVE => Some("session_not_live"),
        ERR_SESSION_LIVE => Some("session_live"),
        ERR_LAUNCH_PENDING => Some("launch_pending"),
        ERR_OWNERSHIP_UNRESOLVED => Some("ownership_unresolved"),
        ERR_SHUTTING_DOWN => Some("shutting_down"),
        ERR_OUTPUT_EVICTED => Some("output_evicted"),
        ERR_SURFACE_TAKEN => Some("surface_taken"),
        ERR_SURFACE_GONE => Some("surface_gone"),
        crate::protocol::ERR_IN_USE => Some("in_use"),
        crate::protocol::ERR_HOST_UNREACHABLE => Some("host_unreachable"),
        paneflow_api::methods::layout::ERR_UNSAVED_CHANGES => {
            Some(paneflow_api::methods::layout::UNSAVED)
        }
        _ => None,
    };
    let code = match legacy {
        paneflow_api::principal::ERR_PRINCIPAL_REFUSED | ERR_PROCESS_UNVERIFIED => {
            ErrorCode::Refused
        }
        ERR_INVALID_PARAMS | ERR_INVALID_REQUEST => ErrorCode::BadRequest,
        ERR_METHOD_NOT_FOUND => ErrorCode::MethodNotFound,
        ERR_SESSION_NOT_FOUND => ErrorCode::SessionNotFound,
        ERR_GENERATION_MISMATCH
        | ERR_SESSION_NOT_LIVE
        | ERR_SESSION_LIVE
        | ERR_LAUNCH_PENDING
        | ERR_OWNERSHIP_UNRESOLVED
        | ERR_SHUTTING_DOWN
        | ERR_BUSY
        | ERR_OUTPUT_EVICTED
        | ERR_SURFACE_TAKEN
        | crate::protocol::ERR_IN_USE
        | crate::protocol::ERR_HOST_UNREACHABLE
        | crate::protocol::ERR_CONFLICT
        | paneflow_api::methods::layout::ERR_UNSAVED_CHANGES => ErrorCode::Conflict,
        crate::protocol::ERR_SURFACE_UNAVAILABLE => ErrorCode::SurfaceUnavailable,
        ERR_NO_CONTROLLER => ErrorCode::ClientUnavailable,
        crate::worker_lane::ERR_STREAM_ON_CONTROL => ErrorCode::NotSupported,
        crate::worker_lane::ERR_NOT_FOUND | ERR_SURFACE_GONE => ErrorCode::NotFound,
        paneflow_api::methods::layout::ERR_LAYOUT_REFUSED
            if error["data"]["reason"].as_str() == Some("not_found") =>
        {
            ErrorCode::NotFound
        }
        paneflow_api::methods::layout::ERR_LAYOUT_REFUSED
        | paneflow_api::methods::surface_type::ERR_DRAG_REFUSED => ErrorCode::Refused,
        ERR_CHECKPOINT_TOO_LARGE | ERR_FRAME_TOO_LARGE => ErrorCode::TooLarge,
        ERR_DEADLINE => ErrorCode::Timeout,
        _ => ErrorCode::Internal,
    };
    let data = match (error.get("data").cloned(), reason) {
        (Some(Value::Object(mut fields)), Some(reason)) => {
            fields
                .entry("reason")
                .or_insert_with(|| Value::from(reason));
            Some(Value::Object(fields))
        }
        (None | Some(Value::Null), Some(reason)) => Some(serde_json::json!({"reason": reason})),
        (data, _) => data,
    };
    ApiError::new(code, message).with_data(data)
}

const SERVER_SYSTEM_METHODS: &[&str] = &[
    "system.ping",
    "system.identify",
    "system.capabilities",
    "system.describe",
    METHOD_WHOAMI,
];

pub(crate) const FOLLOWABLE: &[&str] = &["events.follow", METHOD_AGENT_FOLLOW, "prompt.follow"];

fn retired_on_control(method: &str) -> ApiError {
    ApiError::new(
        ErrorCode::MethodNotFound,
        format!(
            "{method} is not served on {}: the server assigns every id, so send layout.apply with placeholder ids",
            paneflow_wire::CONTROL_PATH
        ),
    )
}

const TERMINAL_TYPE: &str = "terminal";
const MAX_TICKET_KINDS: usize = 8;

fn named_subprotocol(given: Option<&str>) -> Result<Option<String>, ApiError> {
    match given {
        Some(text) if !paneflow_wire::http::well_formed_subprotocol(text) => Err(ApiError::new(
            ErrorCode::BadRequest,
            "subprotocol must be a WebSocket subprotocol token such as paneflow.data.terminal.v1",
        )),
        given => Ok(given.map(str::to_string)),
    }
}

fn visible_terminals(view: &Value) -> Vec<(u64, String)> {
    let active = view["active_tab_id"].as_u64();
    let Some(tab) = view["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|tab| tab["tab_id"].as_u64() == active)
    else {
        return Vec::new();
    };
    let zoomed = tab["zoomed_pane_id"].as_u64();
    let mut behind = HashSet::new();
    panes_behind(&tab["root"], &mut behind);
    for layer in tab["floating"].as_array().into_iter().flatten() {
        panes_behind(&layer["root"], &mut behind);
    }
    tab["panes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|pane| {
            let id = pane["pane_id"].as_u64();
            (zoomed.is_none() || id == zoomed) && id.is_none_or(|id| !behind.contains(&id))
        })
        .filter_map(|pane| {
            let surface = &pane["surface"];
            let shows_a_terminal = surface["type"] == TERMINAL_TYPE
                || surface["ui"]
                    .as_array()
                    .is_some_and(|known| known.iter().any(|ui| ui == TERMINAL_TYPE));
            if !shows_a_terminal {
                return None;
            }
            Some((
                surface["surface_id"].as_u64()?,
                surface["session"].as_str()?.to_string(),
            ))
        })
        .collect()
}

fn panes_behind(node: &Value, behind: &mut HashSet<u64>) {
    let active = node["active_pane_id"].as_u64();
    behind.extend(
        node["pane_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .filter(|pane| Some(*pane) != active),
    );
    for child in node["children"].as_array().into_iter().flatten() {
        panes_behind(&child["node"], behind);
    }
}

fn listed_in_help(descriptor: &paneflow_api::Descriptor) -> bool {
    descriptor.is_published()
        && (served_on_control(descriptor) || FOLLOWABLE.contains(&descriptor.name()))
}

fn protocol_value() -> Value {
    let control = ControlLimits::default();
    let memory = paneflow_wire::MemoryLimits::default();
    let data = paneflow_wire::data::DataLimits::default();
    let history = History::shipped();
    serde_json::json!({
        "api_revision": history.newest(),
        "api_min_revision": history.min(),
        "control": {
            "path": paneflow_wire::CONTROL_PATH,
            "subprotocol": paneflow_wire::CONTROL_SUBPROTOCOL,
            "hello_bytes": control.hello_bytes,
            "hello_deadline_s": control.hello_deadline.as_secs(),
            "max_message_bytes": control.max_message_bytes,
            "max_pending_requests": control.max_pending_requests,
            "max_pending_bytes": control.max_pending_bytes,
            "max_payload_memory_bytes": memory.payloads.largest,
            "compression_threshold_bytes": paneflow_wire::COMPRESSION_THRESHOLD,
            "max_idempotency_key_bytes": paneflow_api::retry::MAX_KEY_BYTES,
            "max_idempotency_keys": control.max_retry_keys_per_client,
            "idempotency_key_lifetime_s": control.retry_key_lifetime.as_secs(),
            "idempotency_key_since_revision": paneflow_api::history::RETRY_KEYS_REVISION,
            "max_undoable_for_secs": paneflow_api::methods::closing::MAX_UNDOABLE_SECS,
            "max_open_items": paneflow_api::methods::surface_type::MAX_OPEN_ITEMS,
            "event_backlog_bytes": control.event_backlog_bytes,
            "ping_interval_s": control.ping_interval.as_secs(),
            "pong_timeout_s": control.pong_timeout.as_secs(),
            "missed_pings": control.missed_pings,
            "reconnect_grace_s": control.reconnect_grace.as_secs(),
        },
        "data": {
            "path": paneflow_wire::data::DATA_PATH,
            "subprotocol": paneflow_wire::data::TERMINAL_SUBPROTOCOL,
            "inband_prefix": paneflow_wire::data::INBAND_PREFIX,
            "max_message_bytes": paneflow_wire::data::MAX_STREAM_MESSAGE,
            "ticket_lifetime_s": paneflow_wire::data::TICKET_LIFETIME.as_secs(),
            "handshake_deadline_s": data.handshake_deadline.as_secs(),
            "resume_window_s": paneflow_wire::data::RESUME_WINDOW.as_secs(),
            "surfaces": {
                "subprotocol": bytes::BYTES_SUBPROTOCOL,
                "first_window_bytes": bytes::SMALLEST_WINDOW,
                "largest_window_bytes": bytes::LARGEST_WINDOW,
                "shared_window_bytes": memory.stream_windows,
                "ref_bytes": MAX_REF_BYTES,
                "ends": bytes::EndCode::ALL
                    .iter()
                    .map(|end| {
                        let (code, reason) = end.close_frame();
                        serde_json::json!({
                            "name": end,
                            "close_code": code,
                            "close_reason": reason,
                            "meaning": end.meaning(),
                        })
                    })
                    .collect::<Vec<_>>(),
            },
        },
        "call": {
            "path": paneflow_wire::CALL_PATH,
            "body_bytes": control.max_message_bytes,
        },
        "pairing": {
            "dial_path": crate::pairing::DIAL_PATH,
            "upgrade": paneflow_wire::http::BYTES_PROTOCOL,
        },
        "help_path": paneflow_api::help::HELP_PATH,
        "llms_txt_path": paneflow_api::help::LLMS_PATH,
        "llms_html_path": paneflow_api::help::LLMS_HTML_PATH,
        "errors": ErrorCode::ALL
            .iter()
            .map(|code| (code.as_str().to_string(), Value::from(code.status())))
            .collect::<serde_json::Map<_, _>>(),
    })
}

pub(crate) fn help_document(types: &[surface_type::SurfaceType]) -> Value {
    let history = History::shipped();
    let methods = CATALOG
        .as_ref()
        .map(|catalog| {
            catalog
                .iter()
                .filter(|descriptor| listed_in_help(descriptor))
                .map(|descriptor| {
                    paneflow_api::help::method_entry(
                        descriptor,
                        history.method_since(descriptor.name()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    paneflow_api::help::help_document(
        serde_json::json!({
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        }),
        protocol_value(),
        methods,
        paneflow_api::published_events(),
        types
            .iter()
            .map(paneflow_api::help::surface_type_entry)
            .collect(),
    )
}

struct WrittenGuide {
    generation: u64,
    json: Vec<u8>,
    text: Vec<u8>,
    html: Vec<u8>,
}

struct Guide {
    host: Arc<SessionHost>,
    written: Mutex<Option<Arc<WrittenGuide>>>,
}

impl Guide {
    fn current(&self) -> Arc<WrittenGuide> {
        let known = self
            .host
            .worker_lane()
            .map(|lane| lane.surface_types())
            .unwrap_or_default();
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(guide) = &*written
            && guide.generation == known.generation
        {
            return Arc::clone(guide);
        }
        let help = help_document(&known.types);
        let guide = Arc::new(WrittenGuide {
            generation: known.generation,
            json: serde_json::to_vec(&help).unwrap_or_default(),
            text: paneflow_api::help::llms_txt(&help).into_bytes(),
            html: paneflow_api::help::llms_html(&help).into_bytes(),
        });
        *written = Some(Arc::clone(&guide));
        guide
    }

    fn page(
        self: &Arc<Self>,
        content_type: &'static str,
        body: fn(&WrittenGuide) -> &Vec<u8>,
    ) -> paneflow_wire::http::GetHandler {
        let guide = Arc::clone(self);
        Arc::new(move |_, _| paneflow_wire::http::Page {
            status: 200,
            content_type,
            body: body(&guide.current()).clone(),
        })
    }
}

fn served_on_control(descriptor: &paneflow_api::Descriptor) -> bool {
    let name = descriptor.name();
    match descriptor.spec.owner {
        Owner::Host | Owner::Worker => {
            descriptor.spec.reply != paneflow_api::Reply::Stream
                && !DATA_STREAMS.contains(&name)
                && !FOLLOWED.contains(&name)
        }
        Owner::Window => {
            SERVER_SYSTEM_METHODS.contains(&name)
                || SERVER_WORKSPACE_READS.contains(&name)
                || name == tmux::METHOD_TMUX_COMPAT
                || crate::control::CONTROL_METHODS.contains(&name)
        }
    }
}

fn system_answer(method: &str, params: &Value) -> Option<Result<Value, ApiError>> {
    let catalog = CATALOG.as_ref()?;
    let answer = match method {
        "system.ping" => serde_json::json!({"pong": true}),
        "system.identify" => serde_json::json!({
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": paneflow_wire::CONTROL_SUBPROTOCOL,
        }),
        "system.capabilities" => serde_json::json!({
            "scripting": true,
            "orchestration": true,
            "methods": catalog
                .iter()
                .filter(|descriptor| served_on_control(descriptor))
                .map(paneflow_api::Descriptor::name)
                .collect::<Vec<_>>(),
        }),
        "system.describe" => {
            let describe = |descriptor: &paneflow_api::Descriptor| {
                descriptor.describe_from(served_on_control(descriptor))
            };
            match params.get("method").and_then(Value::as_str) {
                Some(name) => match catalog.get(name) {
                    Some(descriptor) => describe(descriptor),
                    None => {
                        return Some(Err(ApiError::new(
                            ErrorCode::MethodNotFound,
                            format!("unknown method '{name}'; system.describe lists every method"),
                        )));
                    }
                },
                None => serde_json::json!({
                    "methods": catalog.iter().map(describe).collect::<Vec<_>>(),
                }),
            }
        }
        _ => return None,
    };
    Some(Ok(answer))
}

impl HostApi {
    fn call_worker(&self, call: &mut Call<'_, Caller>) -> Result<Value, ApiError> {
        let method = call.method;
        let Some(lane) = self.host.worker_lane() else {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is served by the Paneflow server, and this host runs no worker"),
            ));
        };
        let caller = call.principal.on_the_lane(call.client_id);
        if method == "surface.create"
            && call.forwarded.is_none()
            && self.origin.identified_remote()
            && call.payload["host"].is_null()
            && matches!(
                call.payload["variant"].as_str(),
                Some("terminal" | "terminal.shell")
            )
            && call.payload["detached"] == true
            && !call.payload["options"]["command"].is_null()
            && call.payload["options"]["exit"]["on_completion"] == false
        {
            let output = Arc::new(crate::stream::LaunchOutput::default());
            let created = lane
                .call_with_launch_output(
                    &caller,
                    method,
                    std::mem::take(&mut call.payload),
                    Arc::clone(&output),
                )
                .map_err(worker_error)?;
            if let Some(session) = created["session"]
                .as_str()
                .and_then(|id| SessionId::parse(id).ok())
                && let Some(source) = output.take()
            {
                self.shared.data.keep_launch(
                    session,
                    source,
                    &self.origin,
                    (&call.principal.principal, call.client_id),
                );
            }
            return Ok(created);
        }
        if method == "surface.call"
            && call.forwarded.is_none()
            && let Some(surface) = call.payload["surface_id"].as_u64()
            && let Some(issuer) =
                self.surface_ticket_issuer(call.client_id, call.principal, surface)
        {
            return lane
                .call_with_tickets(&caller, method, std::mem::take(&mut call.payload), issuer)
                .map_err(worker_error);
        }
        lane.call(&caller, method, std::mem::take(&mut call.payload))
            .map_err(worker_error)
    }

    fn surface_ticket_issuer(
        &self,
        client_id: &str,
        caller: &Caller,
        surface: u64,
    ) -> Option<SurfaceTicketIssuer> {
        let api = self.me.get()?.clone();
        let client_id = client_id.to_owned();
        let caller = Caller {
            principal: caller.principal.clone(),
            client: caller.client.clone(),
            peer: caller.peer.clone(),
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        Some(SurfaceTicketIssuer::new(move |reference, subprotocol| {
            let api = api.upgrade().ok_or("the server connection has closed")?;
            if api
                .shared
                .roster
                .get(&client_id)
                .is_none_or(|known| known.is_lost())
            {
                return Err("the client connection has closed".into());
            }
            api.surface_connect(
                (&client_id, &caller),
                None,
                data::Address {
                    surface,
                    reference: reference.to_owned(),
                },
                Channel {
                    subprotocol: named_subprotocol(subprotocol).map_err(|error| error.message)?,
                    nonce: None,
                    forwarded: None,
                },
            )
            .map_err(|error| error.message)
        }))
    }

    fn answer_control(
        &self,
        client_id: &str,
        caller: &Caller,
        (method, params): (&str, &Value),
    ) -> Result<Value, ApiError> {
        let aliases = self.aliases_of(client_id);
        let answered = if method == Announcements::SPEC.name {
            let known = self.shared.roster.get(client_id);
            let listener = known.map(|known| crate::control::Listener {
                client: client_id,
                process: known.pid(),
            });
            let aliases = aliases.lock().unwrap_or_else(PoisonError::into_inner);
            crate::control::announcements(&self.host, &aliases, params, listener)
                .map_err(|error| super::control_error_to_envelope(&Value::Null, error))
        } else {
            answer_request(
                &self.host,
                &aliases,
                (&Value::Null, method, params),
                &caller.principal,
                crate::protocol::InputOrigin::of_principal(&caller.principal)
                    == crate::protocol::InputOrigin::Typed,
                &caller.client,
            )
        };
        answered.map_err(|envelope| {
            let error = api_error(&envelope);
            let names_a_surface = CATALOG
                .as_ref()
                .and_then(|catalog| catalog.get(method))
                .is_some_and(|descriptor| descriptor.spec.owner == Owner::Window);
            if names_a_surface && error.code == ErrorCode::SessionNotFound {
                ApiError::new(ErrorCode::NotFound, error.message).with_data(error.data)
            } else {
                error
            }
        })
    }

    fn client_key(&self, call: Call<'_, Caller>) -> Result<Value, ApiError> {
        let principal = &call.principal.principal;
        let host = &*self.host;
        authorize_request(
            host,
            principal,
            &Value::Null,
            call.method,
            &mut serde_json::json!({}),
        )
        .map_err(|error| api_error(&error))?;
        use crate::worker_lane::BindingRequest;
        use paneflow_api::methods::host::{
            ClientActionParams, ClientKeyParams, ClientKeysParams, MAX_KEYS_PER_CALL,
        };
        let invalid =
            |error: serde_json::Error| ApiError::new(ErrorCode::BadRequest, error.to_string());
        let ordered_after = call.ordered_after.map(str::to_string);
        let answered = |result: Result<Value, serde_json::Error>| {
            result.map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
        };
        let lane = host
            .worker_lane()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no keymap"))?;
        let desk = KeyDesk {
            caller: call.principal.on_the_lane(call.client_id),
            identity: call.principal,
            revision: call.revision,
            lane,
        };
        match call.method {
            "client.keys" => {
                let params: ClientKeysParams =
                    serde_json::from_value(call.payload).map_err(invalid)?;
                if params.keys.len() > MAX_KEYS_PER_CALL {
                    return Err(ApiError::new(
                        ErrorCode::BadRequest,
                        format!("client.keys takes at most {MAX_KEYS_PER_CALL} keys"),
                    ));
                }
                answered(serde_json::to_value(self.type_keys(&desk, params)))
            }
            "client.key" => {
                let params: ClientKeyParams =
                    serde_json::from_value(call.payload).map_err(invalid)?;
                answered(serde_json::to_value(self.type_key(&desk, params)?))
            }
            _ => {
                let params: ClientActionParams =
                    serde_json::from_value(call.payload).map_err(invalid)?;
                check_servers(&params)?;
                let workspace = params.workspace_id.unwrap_or_default();
                let surface = params.surface_id.unwrap_or_default();
                let mut session = if params.surface_id.is_some() && *principal != Principal::Window
                {
                    Some(self.key_target(&desk, workspace, surface, None)?)
                } else {
                    None
                };
                let outcome = desk
                    .lane
                    .handle_binding(
                        &desk.caller,
                        workspace,
                        surface,
                        BindingRequest::Action(&params),
                    )
                    .map_err(worker_error)?;
                if matches!(outcome, BindingOutcome::Session(_)) && session.is_none() {
                    session = Some(self.key_target(&desk, workspace, surface, None)?);
                }
                let result = self.run_binding(&desk, outcome, session, params.window_id, false)?;
                answered(serde_json::to_value(ActionResult {
                    handled: true,
                    result,
                    ordered_after,
                }))
            }
        }
    }

    fn key_target(
        &self,
        desk: &KeyDesk<'_>,
        workspace: u64,
        surface: u64,
        attachment: Option<paneflow_api::methods::host::SurfaceAttachment>,
    ) -> Result<(SessionId, SessionGeneration), ApiError> {
        let session = desk
            .lane
            .surface_session(workspace, surface)
            .or_else(|| {
                self.attached_unplaced_terminal(desk.lane, &desk.caller, attachment.as_ref()?)
            })
            .ok_or_else(|| {
                let place = (workspace, surface);
                tell_where_it_moved(no_matching_surface(), desk.lane, place, attachment.as_ref())
            })?;
        let generation =
            input_generation(&self.host, &session, attachment).ok_or_else(no_matching_surface)?;
        Ok((session, generation))
    }

    fn attached_unplaced_terminal(
        &self,
        lane: &Arc<dyn crate::worker_lane::WorkerLane>,
        caller: &LaneCaller<'_>,
        attachment: &paneflow_api::methods::host::SurfaceAttachment,
    ) -> Option<SessionId> {
        if !self.origin.is_local() || *caller.principal != Principal::Window {
            return None;
        }
        let session = SessionId::parse(&attachment.session).ok()?;
        let generation = self.host.current_generation(&session)?;
        if generation.get() != attachment.generation
            || lane.terminal_address(session.as_str()).is_some()
        {
            return None;
        }
        self.shared
            .data
            .attached(caller.client_id, &session, generation)
            .then_some(session)
    }

    fn type_keys(
        &self,
        desk: &KeyDesk<'_>,
        params: paneflow_api::methods::host::ClientKeysParams,
    ) -> paneflow_api::methods::host::KeysResult {
        use paneflow_api::client_key::KeyAction;
        use paneflow_api::methods::host::{ClientKeyParams, KeyAnswer, KeysResult};
        let started = Instant::now();
        let mut answers = Vec::with_capacity(params.keys.len());
        let mut pressed_in_the_program = std::collections::HashSet::new();
        for typed in params.keys {
            if params.run_by.is_some_and(|run_by| key_clock_ms() >= run_by) {
                break;
            }
            if !answers.is_empty() && started.elapsed() >= KEYS_CALL_BUDGET {
                break;
            }
            let name = typed.key.key.clone();
            let release = matches!(typed.key.action, KeyAction::Release);
            let program_saw_the_press = release && pressed_in_the_program.remove(&name);
            if release && typed.with_its_press && !program_saw_the_press {
                answers.push(KeyAnswer::default());
                continue;
            }
            let answer = self.type_key(
                desk,
                ClientKeyParams {
                    window_id: params.window_id,
                    workspace_id: params.workspace_id,
                    surface_id: Some(params.surface_id),
                    attachment: params.attachment.clone(),
                    key: typed.key,
                    option_as_meta: params.option_as_meta,
                    shortcut_only: typed.shortcut_only,
                    prefix: typed.prefix,
                    binding: typed.binding,
                    program_only: typed.program_only,
                },
            );
            match answer {
                Ok(result) => {
                    if !release && !result.bound && !typed.shortcut_only {
                        pressed_in_the_program.insert(name);
                    }
                    answers.push(KeyAnswer {
                        bound: result.bound,
                        written: result.written,
                        owner: result.owner,
                        error: None,
                    });
                }
                Err(error) => {
                    let ran_a_shortcut = error
                        .data
                        .as_ref()
                        .is_some_and(|data| data[paneflow_api::client_key::ACTION_FAILED] == true);
                    answers.push(KeyAnswer {
                        error: Some(error.to_value()),
                        ..KeyAnswer::default()
                    });
                    if !ran_a_shortcut {
                        break;
                    }
                }
            }
        }
        KeysResult {
            answers,
            clock_ms: key_clock_ms(),
        }
    }

    fn type_key(
        &self,
        desk: &KeyDesk<'_>,
        params: paneflow_api::methods::host::ClientKeyParams,
    ) -> Result<paneflow_api::methods::host::KeyResult, ApiError> {
        use crate::client_key::Chord;
        use crate::worker_lane::{BindingRequest, KeyRequest};
        use paneflow_api::methods::host::KeyResult;
        let host = &*self.host;
        let repeat = matches!(
            params.key.action,
            paneflow_api::client_key::KeyAction::Repeat
        );
        let surface_id = params
            .surface_id
            .or_else(|| desk.lane.surface_in_front(params.workspace_id))
            .ok_or_else(no_matching_surface)?;
        if params.attachment.is_none() && desk.lane.a_window_draws_the_document(surface_id) {
            return Err(no_matching_surface());
        }
        let remote_generation = params
            .attachment
            .as_ref()
            .and_then(|attachment| attachment.remote_generation);
        let (session, generation) =
            self.key_target(desk, params.workspace_id, surface_id, params.attachment)?;
        let event = params.key.clone();
        let input = crate::client_key::from_wire(params.key)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, error))?;
        let prefix = params
            .prefix
            .iter()
            .map(|key| {
                Chord::parse(key).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::BadRequest,
                        format!("prefix holds '{key}', which is not a key"),
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let released = matches!(event.action, paneflow_api::client_key::KeyAction::Release);
        let chords = Chord::candidates(&input, !prefix.is_empty());
        let may_be_bound = !released && (params.binding.is_some() || !chords.is_empty());
        let outcome = if may_be_bound && !params.program_only {
            let typed = KeyRequest {
                prefix,
                chords,
                binding: params.binding,
                event: Some(event),
            };
            desk.lane
                .handle_binding(
                    &desk.caller,
                    params.workspace_id,
                    surface_id,
                    BindingRequest::Key(typed),
                )
                .map_err(worker_error)?
        } else {
            BindingOutcome::Unbound
        };
        if outcome != BindingOutcome::Unbound {
            self.run_binding(
                desk,
                outcome,
                Some((session, generation)),
                params.window_id,
                repeat,
            )?;
            return Ok(KeyResult {
                handled: true,
                bound: true,
                written: false,
                owner: None,
            });
        }
        if params.shortcut_only {
            return Ok(KeyResult {
                handled: true,
                bound: false,
                written: false,
                owner: None,
            });
        }
        let failed = |error| {
            api_error(&error_to_envelope(
                &Value::Null,
                super::DispatchError::Host(error),
            ))
        };
        let bytes = host
            .encode_client_key(&session, Some(generation), input, params.option_as_meta)
            .map_err(failed)?;
        let written = !bytes.is_empty();
        if written {
            let origin = crate::protocol::InputOrigin::of_principal(desk.caller.principal);
            let target = WriteTarget {
                session: &session,
                generation: Some(generation),
                remote_generation,
            };
            host.input_from(target, bytes, origin).map_err(failed)?;
        }
        Ok(KeyResult {
            handled: true,
            bound: false,
            written,
            owner: self.owner_of(&session),
        })
    }

    fn run_binding(
        &self,
        desk: &KeyDesk<'_>,
        outcome: BindingOutcome,
        session: Option<(SessionId, SessionGeneration)>,
        window_id: Option<u64>,
        repeat: bool,
    ) -> Result<Option<Value>, ApiError> {
        let user = *desk.caller.principal == Principal::Window;
        let client = desk.caller.client_id;
        match outcome {
            BindingOutcome::Unbound => {
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    "unknown action or stale binding",
                ));
            }
            BindingOutcome::Session(method) => {
                let (session, generation) = session.ok_or_else(no_matching_surface)?;
                self.call(Call {
                    client_id: desk.caller.client_id,
                    principal: desk.identity,
                    method,
                    payload: serde_json::json!({"session":session,"generation":generation}),
                    revision: desk.revision,
                    ordered_after: None,
                    forwarded: None,
                })
                .map_err(action_failed)?;
            }
            BindingOutcome::Client { action, args } => {
                let payload = serde_json::json!(events::ClientAction {
                    action,
                    args,
                    user,
                    repeat,
                    window_id,
                });
                let delivery = self
                    .shared
                    .hub
                    .request(client, events::CLIENT_ACTION, payload);
                let unavailable = "the caller cannot receive this action".to_string();
                if let Some(refused) = unsent_request(events::CLIENT_ACTION, delivery, unavailable)
                {
                    return Err(action_failed(refused));
                }
            }
            BindingOutcome::Shown { surface } => {
                let shown = events::ClientShown {
                    surface_id: surface,
                    user,
                    window_id,
                };
                self.shared
                    .hub
                    .publish(client, events::CLIENT_SHOWN, serde_json::json!(shown));
            }
            BindingOutcome::Handled => {}
            BindingOutcome::Returned(result) => return Ok(Some(result)),
        }
        Ok(None)
    }

    fn data_connect(
        &self,
        client_id: &str,
        caller: &Caller,
        payload: Value,
        forwarded: Option<&Forwarded>,
    ) -> Result<Value, ApiError> {
        let principal = &caller.principal;
        let nonce = chosen_nonce(&payload["channel_nonce"])?;
        let asked = if ["ref", "workspace_id"]
            .iter()
            .any(|field| !payload[field].is_null())
        {
            serde_json::from_value(payload.clone()).map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("invalid {METHOD_DATA_CONNECT} params: {error}"),
                )
            })?
        } else {
            DataConnectParams::default()
        };
        let subprotocol = match payload.get("subprotocol") {
            None | Some(Value::Null) => None,
            Some(given) => named_subprotocol(Some(given.as_str().unwrap_or_default()))?,
        };
        if let Some(reference) = asked.reference {
            let address = data::Address {
                surface: asked
                    .surface_id
                    .filter(|_| asked.session.is_none())
                    .ok_or_else(|| {
                        ApiError::new(
                            ErrorCode::BadRequest,
                            "a ref belongs to a surface: give surface_id, and no session",
                        )
                    })?,
                reference,
            };
            return self.surface_connect(
                (client_id, caller),
                asked.workspace_id,
                address,
                Channel {
                    subprotocol,
                    nonce,
                    forwarded,
                },
            );
        }
        let resolved = {
            let aliases = self.aliases_of(client_id);
            let aliases = aliases.lock().unwrap_or_else(PoisonError::into_inner);
            crate::control::resolve_session(&aliases, &payload)
        };
        let mut params = payload;
        if let (Ok(session), Some(fields)) = (&resolved, params.as_object_mut()) {
            fields.insert(
                "session".to_string(),
                Value::String(session.as_str().to_string()),
            );
            fields.remove("surface_id");
        }
        authorize_request(
            &self.host,
            principal,
            &Value::Null,
            METHOD_DATA_CONNECT,
            &mut params,
        )
        .map_err(|envelope| {
            let error = api_error(&envelope);
            ApiError::new(ErrorCode::Refused, error.message).with_data(error.data)
        })?;
        let session = resolved.map_err(|error| {
            let message = match error {
                crate::control::ControlError::Params(message) => message,
                other => format!("{other:?}"),
            };
            ApiError::new(ErrorCode::BadRequest, message)
        })?;
        let source =
            self.shared
                .data
                .source_for(&self.host, &session, None, &self.origin, principal);
        let address = self
            .host
            .worker_lane()
            .and_then(|lane| lane.terminal_address(session.as_str()));
        let workspace = address.map(|(workspace, _)| workspace);
        let (generation, source, first_attachment) = match source {
            Ok((generation, runtime_id, stream)) => {
                (generation, Some((runtime_id, stream.follow())), false)
            }
            Err(_)
                if address.is_some()
                    && subprotocol
                        .as_deref()
                        .is_none_or(|asked| asked == paneflow_wire::data::TERMINAL_SUBPROTOCOL)
                    && self.shared.data.has_launch(
                        &session,
                        &self.origin,
                        principal,
                        client_id,
                    )
                    && self.host.ended_data_source(&session).is_some_and(
                        |(generation, _, _)| generation == SessionGeneration::FIRST,
                    ) =>
            {
                (SessionGeneration::FIRST, None, true)
            }
            Err(error) => {
                let message = format!("surface {session} has no terminal data to offer: {error}");
                let passing = if self.host.is_shutting_down() {
                    Some(crate::HostError::ShuttingDown)
                } else {
                    Some(error).filter(|error| matches!(error, crate::HostError::LaunchPending(_)))
                };
                return Err(ApiError::new(ErrorCode::NotFound, message)
                    .with_data(passing.and_then(|error| host_failure(error).data)));
            }
        };
        if asked.workspace_id.is_some() && asked.workspace_id != workspace {
            return Err(outside_the_workspace(
                &format!("surface {session}"),
                asked.workspace_id,
            ));
        }
        self.ticket_for(
            (client_id, caller),
            workspace,
            data::Target::Terminal {
                session,
                generation,
                source,
                first_attachment,
            },
            Channel {
                subprotocol: if first_attachment {
                    Some(paneflow_wire::data::TERMINAL_SUBPROTOCOL.to_string())
                } else {
                    subprotocol
                },
                nonce,
                forwarded,
            },
        )
    }

    fn surface_connect(
        &self,
        (client_id, caller): (&str, &Caller),
        workspace: Option<u64>,
        address: data::Address,
        channel: Channel<'_>,
    ) -> Result<Value, ApiError> {
        if address.reference.is_empty() || address.reference.len() > MAX_REF_BYTES {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                format!("ref must be 1 to {MAX_REF_BYTES} bytes of text"),
            ));
        }
        authorize_request(
            &self.host,
            &caller.principal,
            &Value::Null,
            METHOD_DATA_CONNECT,
            &mut serde_json::json!({
                "surface_id": address.surface,
                "ref": address.reference,
            }),
        )
        .map_err(|envelope| {
            let error = api_error(&envelope);
            ApiError::new(ErrorCode::Refused, error.message).with_data(error.data)
        })?;
        let surface = address.surface;
        let holder = self
            .host
            .worker_lane()
            .map(|lane| lane.streaming_workspace(surface))
            .transpose()
            .map_err(worker_error)?
            .flatten()
            .or_else(|| {
                let reserved =
                    self.host
                        .transfers()
                        .reserved_for(&address.reference, surface, client_id)?;
                ownership::terminal_address(&self.host, &reserved)
                    .filter(|(_, shown)| *shown == surface)
                    .map(|(workspace, _)| workspace)
            })
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("no surface {surface} serves data streams with a ref"),
                )
            })?;
        if workspace.is_some_and(|asked| asked != holder) {
            return Err(outside_the_workspace(
                &format!("surface {surface}"),
                workspace,
            ));
        }
        self.ticket_for(
            (client_id, caller),
            Some(holder),
            data::Target::Surface(address),
            channel,
        )
    }

    fn ticket_for(
        &self,
        (client_id, caller): (&str, &Caller),
        workspace_id: Option<u64>,
        target: data::Target,
        channel: Channel<'_>,
    ) -> Result<Value, ApiError> {
        let data_ref_id = match &target {
            data::Target::Surface(address) => Some(address.reference.clone()),
            data::Target::Terminal { .. } => None,
        };
        let nonce = channel
            .nonce
            .unwrap_or_else(paneflow_wire::data::random_nonce);
        let ticket = self
            .shared
            .data
            .issue(
                target,
                (channel.subprotocol.clone(), nonce),
                &self.origin,
                (&caller.principal, client_id, caller.process()),
            )
            .map_err(|error| match error {
                data::IssueError::Quota => {
                    ApiError::new(ErrorCode::Refused, "too many unused data tickets")
                }
                data::IssueError::LaunchUnavailable => ApiError::new(
                    ErrorCode::NotFound,
                    "the terminal launch no longer has data to attach",
                ),
            })?;
        let lifetime = self.shared.data.ticket_lifetime();
        let expires_in_ms = u64::try_from(lifetime.as_millis()).unwrap_or(u64::MAX);
        if let Some(forwarded) = channel.forwarded {
            forwarded.issued(paneflow_api::methods::host::IssuedTicket {
                ticket: ticket.encode(),
                data_ref_id,
                subprotocol: channel.subprotocol,
                expires_in_ms,
                channel_nonce: nonce.to_string(),
            });
        }
        serde_json::to_value(DataTicket {
            workspace_id,
            ticket: ticket.encode(),
            expires_in_ms,
        })
        .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
    }

    fn follow(&self, call: &Call<'_, Caller>, params: Value) -> Result<Value, ApiError> {
        let asked: paneflow_api::methods::host::FollowParams = serde_json::from_value(params)
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("invalid client.follow params: {error}"),
                )
            })?;
        let method = asked.method.as_str();
        if !FOLLOWABLE.contains(&method) {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!(
                    "client.follow follows only {}; {method} is not one of them",
                    FOLLOWABLE.join(", ")
                ),
            ));
        }
        let mut stream_params = asked.params.unwrap_or_default();
        paneflow_api::params::require_object(&mut stream_params)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, format!("{method}: {error}")))?;
        let Some(lane) = self.host.worker_lane() else {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is served by the Paneflow server, and this host runs no worker"),
            ));
        };
        let caller = call.principal.on_the_lane(call.client_id);
        let local_owner = matches!(self.origin, Origin::Local)
            && call.principal.principal.is_outside_every_pane();
        let sink = self
            .shared
            .start_follow(call.client_id, method, local_owner);
        lane.follow(&caller, method, stream_params, sink)
            .inspect_err(|_| {
                self.shared.stop_follow(call.client_id, method);
            })
            .map_err(|error| {
                api_error(&serde_json::json!({
                    "error": {"code": error.code, "message": error.message, "data": error.data}
                }))
            })
    }

    fn workspace_attach(
        &self,
        call: &Call<'_, Caller>,
        method: &str,
        params: Value,
    ) -> Result<Value, ApiError> {
        let bad = |error: serde_json::Error| {
            ApiError::new(
                ErrorCode::BadRequest,
                format!("invalid {method} params: {error}"),
            )
        };
        let worker = |method: &str, payload: Value| self.ask_worker(call, method, payload);
        if method == "workspace.attach" {
            let asked: paneflow_api::methods::workspace::WorkspaceIdParams =
                serde_json::from_value(params).map_err(bad)?;
            let view = || {
                worker(
                    "workspace.view",
                    serde_json::json!({"workspace_id": asked.workspace_id}),
                )
            };
            view()?;
            let attachment = self.attach_client(call, method, |attachment| {
                attachment.add_workspace(asked.workspace_id);
            })?;
            let view = view()?;
            return Ok(serde_json::json!({
                "workspace_ids": attachment.workspace_ids(),
                "event_scope": attachment.event_scope(),
                "client_id": call.client_id,
                "view": view,
            }));
        }
        let asked: paneflow_api::methods::workspace::AttachAllParams =
            serde_json::from_value(params).map_err(bad)?;
        let attachment = self.attach_client(call, method, |attachment| {
            attachment.add_all(asked.event_scope);
        })?;
        Ok(serde_json::json!({
            "workspace_ids": attachment.workspace_ids(),
            "event_scope": attachment.event_scope(),
            "client_id": call.client_id,
            "workspaces": worker("workspace.list", serde_json::json!({}))?["workspaces"],
        }))
    }

    fn workspace_detach(&self, client_id: &str, params: Value) -> Result<Value, ApiError> {
        let asked: paneflow_api::methods::workspace::WorkspaceIdParams =
            serde_json::from_value(params).map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("invalid workspace.detach params: {error}"),
                )
            })?;
        let detached = {
            let mut attachments = self.shared.attachments();
            let Some(attachment) = attachments.get(client_id).cloned() else {
                return Ok(serde_json::json!({"detached": false}));
            };
            let mut attachment = attachment.lock().unwrap_or_else(PoisonError::into_inner);
            let detached = attachment.leave_workspace(asked.workspace_id);
            if attachment.is_empty() {
                attachments.remove(client_id);
                self.shared.stop_follow(client_id, attach::ATTACH_FOLLOW);
            }
            detached
        };
        self.shared.places_changed(client_id, None);
        self.leave_workspace(client_id, asked.workspace_id);
        Ok(serde_json::json!({"detached": detached}))
    }

    fn ask_worker(
        &self,
        call: &Call<'_, Caller>,
        method: &str,
        payload: Value,
    ) -> Result<Value, ApiError> {
        self.call_worker(&mut Call {
            client_id: call.client_id,
            principal: call.principal,
            method,
            payload,
            revision: call.revision,
            ordered_after: None,
            forwarded: None,
        })
    }

    fn attach_client(
        &self,
        call: &Call<'_, Caller>,
        method: &str,
        change: impl FnOnce(&mut attach::Attachment),
    ) -> Result<attach::Attachment, ApiError> {
        if method == "workspace.attach_all"
            && call.principal.principal == Principal::Window
            && let Some(lane) = self.host.worker_lane()
        {
            lane.note_layout_notices_shown();
        }
        let (attachment, fresh) = self.shared.attach(call.client_id, change);
        if fresh {
            let Some(lane) = self.host.worker_lane() else {
                self.shared.attachments().remove(call.client_id);
                return Err(ApiError::new(
                    ErrorCode::NotSupported,
                    format!(
                        "{method} is served by the Paneflow server, and this host runs no worker"
                    ),
                ));
            };
            let caller = call.principal.on_the_lane(call.client_id);
            let sink = self.shared.attachment_sink(
                call.client_id,
                Arc::clone(&attachment),
                Arc::downgrade(lane),
                matches!(self.origin, Origin::Local)
                    && call.principal.principal.is_outside_every_pane(),
            );
            if let Err(error) =
                lane.follow(&caller, attach::ATTACH_SOURCE, serde_json::json!({}), sink)
            {
                self.shared.attachments().remove(call.client_id);
                self.shared
                    .stop_follow(call.client_id, attach::ATTACH_FOLLOW);
                return Err(api_error(&serde_json::json!({
                    "error": {"code": error.code, "message": error.message, "data": error.data}
                })));
            }
        }
        self.shared
            .places_changed(call.client_id, Some(self.reader(&call.principal.principal)));
        Ok(attachment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn bootstrap(&self, call: &Call<'_, Caller>, params: Value) -> Result<Value, ApiError> {
        let asked: paneflow_api::methods::workspace::BootstrapParams =
            serde_json::from_value(params).map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("invalid client.bootstrap params: {error}"),
                )
            })?;
        let kinds = asked.data_tickets.unwrap_or_else(|| {
            vec![TicketKind {
                type_name: TERMINAL_TYPE.to_string(),
                ..TicketKind::default()
            }]
        });
        if kinds.len() > MAX_TICKET_KINDS {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                format!("data_tickets holds at most {MAX_TICKET_KINDS} entries"),
            ));
        }
        for kind in &kinds {
            if kind.type_name.is_empty() {
                return Err(ApiError::new(
                    ErrorCode::BadRequest,
                    "a data ticket names a surface type",
                ));
            }
            named_subprotocol(kind.subprotocol.as_deref())?;
        }
        let worker = |method: &str, payload: Value| self.ask_worker(call, method, payload);
        let status = self.answer_control(
            call.client_id,
            call.principal,
            ("host.status", &serde_json::json!({})),
        )?;
        let listed = worker("workspace.list", serde_json::json!({}))?;
        let rows = listed["workspaces"].as_array().cloned().unwrap_or_default();
        let named = |id: u64| {
            rows.iter()
                .any(|row| row["workspace_id"].as_u64() == Some(id))
        };
        let preferred = asked
            .preferred_workspace_id
            .filter(|id| named(*id))
            .or_else(|| {
                rows.iter()
                    .find(|row| row["active"].as_bool() == Some(true))
                    .or_else(|| rows.first())
                    .and_then(|row| row["workspace_id"].as_u64())
            });
        let attach: Vec<u64> = match asked.attach_workspace_ids {
            Some(ids) => {
                let mut seen = HashSet::new();
                ids.into_iter()
                    .filter(|id| named(*id) && seen.insert(*id))
                    .collect()
            }
            None => preferred.into_iter().collect(),
        };
        let connected = self.host.client_connected(call.client_id);
        if connected && let Some(scope) = asked.event_scope {
            self.attach_client(call, "client.bootstrap", |attachment| {
                attachment.add_all(scope);
            })?;
        }
        if connected && !attach.is_empty() {
            self.attach_client(call, "client.bootstrap", |attachment| {
                for id in &attach {
                    attachment.add_workspace(*id);
                }
            })?;
        }
        let row_of = |id: u64| {
            rows.iter()
                .find(|row| row["workspace_id"].as_u64() == Some(id))
        };
        let view_of = |id: u64| {
            worker("workspace.view", serde_json::json!({"workspace_id": id})).or_else(|error| {
                match error.code {
                    ErrorCode::NotFound => Ok(Value::Null),
                    _ => Err(error),
                }
            })
        };
        let selected = preferred.map(view_of).transpose()?.unwrap_or_default();
        let mut attached = Vec::new();
        for id in attach.into_iter().filter(|_| connected) {
            let view = if Some(id) == preferred {
                selected.clone()
            } else {
                view_of(id)?
            };
            if !view.is_null() {
                attached.push(serde_json::json!({"workspace": row_of(id), "view": view}));
            }
        }
        let others = attached
            .iter()
            .map(|entry| &entry["view"])
            .filter(|view| view["workspace_id"].as_u64() != preferred);
        let mut tickets = Vec::new();
        for view in std::iter::once(&selected).chain(others) {
            for (surface_id, session) in visible_terminals(view) {
                for kind in kinds.iter().filter(|kind| {
                    kind.type_name == TERMINAL_TYPE
                        && kind.data_ref_id.as_deref().is_none_or(str::is_empty)
                }) {
                    match self.data_connect(
                        call.client_id,
                        call.principal,
                        serde_json::json!({"session": session, "subprotocol": kind.subprotocol}),
                        None,
                    ) {
                        Ok(issued) => tickets.push(serde_json::json!({
                            "workspace_id": view["workspace_id"],
                            "surface_id": surface_id,
                            "session": session,
                            "data_ref_id": kind.data_ref_id,
                            "subprotocol": kind.subprotocol,
                            "ticket": issued["ticket"],
                            "expires_in_ms": u64::try_from(self.shared.data.ticket_lifetime().as_millis())
                                .unwrap_or(u64::MAX),
                        })),
                        Err(error) => {
                            log::debug!(
                                "client.bootstrap issued no ticket for {session}: {}",
                                error.message
                            )
                        }
                    }
                }
            }
        }
        Ok(serde_json::json!({
            "client_id": call.client_id,
            "status": status,
            "workspace": preferred.filter(|_| !selected.is_null()).and_then(row_of),
            "workspaces": rows,
            "view": selected,
            "attached_workspaces": attached,
            "tickets": tickets,
        }))
    }

    fn aliases_of(&self, client_id: &str) -> Arc<Mutex<ConnectionAliases>> {
        Arc::clone(
            self.aliases
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(client_id.to_string())
                .or_default(),
        )
    }
}

struct Channel<'a> {
    subprotocol: Option<String>,
    nonce: Option<u64>,
    forwarded: Option<&'a Forwarded>,
}

fn chosen_nonce(given: &Value) -> Result<Option<u64>, ApiError> {
    if given.is_null() {
        return Ok(None);
    }
    given
        .as_str()
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()) && !text.starts_with('0'))
        .and_then(|text| text.parse::<std::num::NonZeroU64>().ok())
        .map(|nonce| Some(nonce.get()))
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::BadRequest,
                "channel_nonce must be a decimal number from 1 to 18446744073709551615",
            )
        })
}

impl Service for HostApi {
    type Principal = Caller;

    fn admit(&self, peer: &Peer, client: Option<&ClientInfo>) -> Caller {
        let started = Instant::now();
        let present = Some(Arc::new(self.shared.presence.enter(peer.watch())));
        let name = client
            .and_then(|client| client.name.clone())
            .unwrap_or_else(|| ONE_SHOT_CLIENT.to_string());
        let app = client.and_then(|client| client.kind.as_deref()) == Some(APP_KIND);
        if let Origin::Remote(access) = &self.origin {
            return Caller {
                principal: access.principal(app),
                client: name,
                peer: None,
                identity: peer.origin::<CallerIdentity>().cloned(),
                present,
                _control: Some(access.register(peer)),
                doubt: None,
                since: Instant::now(),
            };
        }
        let claim = if app {
            crate::peer::WINDOW_CLIENT_PREFIX
        } else {
            CONTROL_CLAIM
        };
        let read = read_peer(peer);
        let Placed {
            principal,
            undecided,
        } = match &self.origin {
            Origin::Pane(pane) => Placed {
                principal: pane.clone(),
                undecided: false,
            },
            _ => classify_read(&self.host, &read, &ClientHello::control(claim), started),
        };
        Caller {
            doubt: matches!(principal, Principal::Unverified { .. }).then(|| Doubt {
                claim,
                undecided,
                resolved: std::sync::OnceLock::new(),
            }),
            since: started,
            principal,
            _control: cfg!(test).then(|| Arc::new(peer.clone())),
            client: name,
            identity: Some(super::identity::local(
                read.identity(),
                matches!(self.origin, Origin::Pane(_)),
            )),
            present,
            peer: match read {
                PeerRead::Identified(identity) => Some(Arc::new(identity)),
                PeerRead::Unverified { .. } => None,
            },
        }
    }

    fn client_identity(&self, caller: &Caller) -> Option<Value> {
        serde_json::to_value(caller.identity.as_ref()?).ok()
    }

    fn client_pid(&self, caller: &Caller) -> Option<u32> {
        caller.peer.as_ref().map(|peer| peer.pid())
    }

    fn caller_key(&self, caller: &Caller) -> String {
        if let Origin::Remote(access) = &self.origin {
            return format!(
                "{}:{}",
                access.control_key(),
                caller.principal.whoami_value()
            );
        }
        if let Origin::OtherAccount(uid) = &self.origin {
            return format!("uid {uid}:{}", caller.principal.whoami_value());
        }
        caller.principal.whoami_value().to_string()
    }

    fn ordered(&self, method: &str) -> bool {
        CATALOG
            .as_ref()
            .and_then(|catalog| catalog.get(method))
            .is_some_and(|descriptor| descriptor.is_ordered())
    }

    fn call(&self, call: Call<'_, Caller>) -> Result<Value, ApiError> {
        let caller = call.principal;
        let sender = crate::far::receipt::Sender {
            client: call.client_id.into(),
            since: caller.since,
            is_a_window: caller.principal == Principal::Window,
            place: self
                .origin
                .place(&caller.without_doubt(&self.host).principal),
        };
        sender
            .asks(|| self.answer(call))
            .map_err(|error| caller.explain(error))
    }

    fn client_connected(
        &self,
        client_id: &str,
        caller: &Arc<Caller>,
        card: &paneflow_wire::ClientCard,
    ) {
        let reader = self.reader(&caller.without_doubt(&self.host).principal);
        self.shared.client_joined(client_id, card, reader);
    }

    fn client_dropped(&self, client_id: &str) {
        self.shared.client_lost(client_id);
        self.update_claims(client_id, "lost");
        if let Some(lane) = self.host.worker_lane() {
            lane.client_interrupted(client_id);
        }
    }

    fn client_resumed(&self, client_id: &str) {
        self.update_claims(client_id, "restore");
        if let Some(lane) = self.host.worker_lane() {
            lane.client_interrupted(client_id);
        }
    }

    fn client_ended(&self, client_id: &str) {
        self.update_claims(client_id, "disconnect");
        self.shared.client_ended(client_id);
        self.shared.client_left(client_id);
        self.host.transfers().client_left(client_id);
        self.host.machines().client_ended(client_id);
        if let Some(lane) = self.host.worker_lane() {
            lane.client_ended(client_id);
        }
        self.aliases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(client_id);
    }
}

fn local_control_required(method: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Refused,
        format!(
            "Local control required. {method} answers only the local endpoint of the computer the server runs on."
        ),
    )
}

const LEAVE_TIME: Duration = Duration::from_secs(1);
const LEAVE_POLL: Duration = Duration::from_millis(10);

fn check_servers(params: &paneflow_api::methods::host::ClientActionParams) -> Result<(), ApiError> {
    let bad = |message: String| Err(ApiError::new(ErrorCode::BadRequest, message));
    let mut names = HashSet::new();
    for server in &params.servers {
        if server.name.is_empty() || server.id.is_empty() {
            return bad("each of servers needs a name and an id that are not empty".into());
        }
        if !names.insert(server.name.as_str()) {
            return bad(format!("two servers are named '{}'", server.name));
        }
    }
    match &params.server {
        Some(shown) if !names.contains(shown.as_str()) => {
            bad(format!("servers has no server named '{shown}'"))
        }
        _ => Ok(()),
    }
}

fn lane_error(error: ApiError) -> crate::worker_lane::LaneError {
    crate::worker_lane::LaneError {
        code: match error.code {
            ErrorCode::BadRequest => ERR_INVALID_PARAMS,
            ErrorCode::MethodNotFound => ERR_METHOD_NOT_FOUND,
            ErrorCode::Refused => paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
            ErrorCode::NotFound => crate::worker_lane::ERR_NOT_FOUND,
            ErrorCode::SessionNotFound => ERR_SESSION_NOT_FOUND,
            ErrorCode::ClientUnavailable => ERR_NO_CONTROLLER,
            ErrorCode::Timeout => ERR_DEADLINE,
            ErrorCode::TooLarge => ERR_FRAME_TOO_LARGE,
            ErrorCode::Conflict => ERR_BUSY,
            ErrorCode::SurfaceUnavailable => crate::protocol::ERR_SURFACE_UNAVAILABLE,
            ErrorCode::NotSupported | ErrorCode::RevisionTooLow | ErrorCode::Internal => {
                crate::protocol::ERR_INTERNAL
            }
        },
        message: error.message,
        data: error.data,
    }
}

const REFUSED_FROM_A_SCRIPT: &[&str] = &[
    METHOD_CLIENT_SET_SCRIPT,
    METHOD_CLIENT_FOLLOW,
    METHOD_CLIENT_UNFOLLOW,
];

impl HostApi {
    fn reader(&self, principal: &Principal) -> roster::Reader {
        let sandboxed = self.is_sandboxed(principal);
        roster::Reader {
            reads_details: self.origin.is_local() && !sandboxed,
            sandboxed,
        }
    }

    fn known_client(&self, client_id: &str, method: &str) -> Result<(), ApiError> {
        if self.shared.roster.get(client_id).is_some() {
            return Ok(());
        }
        Err(ApiError::new(
            ErrorCode::NotSupported,
            format!("{method} is for a client on a control connection, not for a single HTTP call"),
        ))
    }

    fn set_label(&self, client_id: &str, params: Value) -> Result<Value, ApiError> {
        let asked: SetLabelParams = serde_json::from_value(params)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
        self.known_client(client_id, "client.set_label")?;
        let label = read_label(&asked.label)
            .map_err(|message| ApiError::new(ErrorCode::BadRequest, message))?;
        self.shared.label_client(client_id, label.clone());
        Ok(serde_json::json!(LabelSet { label }))
    }

    fn set_script(&self, call: &Call<'_, Caller>, params: Value) -> Result<Value, ApiError> {
        let asked: SetScriptParams = serde_json::from_value(params)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
        self.known_client(call.client_id, METHOD_CLIENT_SET_SCRIPT)?;
        let lane = self.host.worker_lane().ok_or_else(|| {
            ApiError::new(ErrorCode::NotSupported, "this host runs no client script")
        })?;
        let caller = call.principal.on_the_lane(call.client_id);
        let (shared, client_id) = (Arc::downgrade(&self.shared), call.client_id.to_string());
        let stopped = Arc::new(move |reason: &str| {
            if let Some(shared) = shared.upgrade() {
                shared.script_stopped(&client_id, reason);
            }
        });
        lane.set_script(&caller, asked.scripts, self.voice_of(call), stopped)
            .map(|set| serde_json::json!(set))
            .map_err(worker_error)
    }

    fn voice_of(&self, call: &Call<'_, Caller>) -> crate::worker_lane::Voice {
        let api = self.me.get().cloned().unwrap_or_default();
        let client_id = call.client_id.to_string();
        let speaker = Caller {
            principal: call.principal.principal.clone(),
            client: call.principal.client.clone(),
            peer: call.principal.peer.clone(),
            identity: call.principal.identity.clone(),
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        Arc::new(move |method, payload| {
            if REFUSED_FROM_A_SCRIPT.contains(&method) {
                return Err(lane_error(ApiError::new(
                    ErrorCode::Refused,
                    format!("client scripts cannot call {method}"),
                )));
            }
            let Some(api) = api.upgrade() else {
                return Err(lane_error(ApiError::new(
                    ErrorCode::Internal,
                    "the server is stopping",
                )));
            };
            api.answer(Call {
                client_id: &client_id,
                principal: &speaker,
                method,
                payload,
                revision: paneflow_api::history::API_REVISION,
                ordered_after: None,
                forwarded: None,
            })
            .map_err(lane_error)
        })
    }

    fn is_sandboxed(&self, principal: &Principal) -> bool {
        match principal {
            Principal::Pane { session, .. } => {
                matches!(self.origin, Origin::Pane(_))
                    || !self
                        .host
                        .is_a_pane_without_a_sandbox(std::ffi::OsStr::new(session))
            }
            _ => false,
        }
    }

    fn stop(&self, caller: &Caller, params: Value) -> Result<Value, ApiError> {
        if !self.origin.is_local() || self.is_sandboxed(&caller.principal) {
            return Err(local_control_required(SERVER_STOP));
        }
        let asked: ServerStopParams = serde_json::from_value(params)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
        let stopped = if asked.if_idle == Some(true) {
            super::stop_if_idle(&self.host, usize::from(caller.present.is_some()))
        } else {
            self.host.shut_down(true, true)
        };
        stopped
            .map_err(|error| api_error(&super::shutdown_error(&self.host, &Value::Null, error)))?;
        let link = caller.present.as_ref().map(|present| present.link());
        let host = Arc::clone(&self.host);
        let shutdown = Arc::clone(&self.shutdown);
        let leaving = std::thread::Builder::new()
            .name("paneflow-host-leave".into())
            .spawn(move || {
                let deadline = Instant::now() + LEAVE_TIME;
                while link.as_ref().is_some_and(|link| !link.has_left())
                    && Instant::now() < deadline
                {
                    std::thread::sleep(LEAVE_POLL);
                }
                stop_serving(&host, &shutdown);
            });
        if let Err(error) = leaving {
            log::warn!("paneflow-host: the server stops without waiting for its caller: {error}");
            stop_serving(&self.host, &self.shutdown);
        }
        Ok(serde_json::json!(ServerStopped {}))
    }

    fn answer(&self, mut call: Call<'_, Caller>) -> Result<Value, ApiError> {
        if !self.origin.active() {
            return Err(ApiError::new(ErrorCode::Refused, "access revoked"));
        }
        if call
            .principal
            .present
            .as_ref()
            .is_some_and(|present| present.is_turned_away())
        {
            return Err(api_error(&error_to_envelope(
                &Value::Null,
                crate::HostError::ShuttingDown.into(),
            )));
        }
        let host = &*self.host;
        call.principal = call.principal.without_doubt(host);
        let principal = &call.principal.principal;
        let method = call.method;
        let id = Value::Null;
        if method == METHOD_WHOAMI {
            let mut known = principal.whoami();
            known.identity.clone_from(&call.principal.identity);
            known.account = super::identity::own_account();
            return Ok(serde_json::json!(known));
        }
        let descriptor = CATALOG.as_ref().and_then(|catalog| catalog.get(method));
        if matches!(self.origin, Origin::Remote(_))
            && (matches!(method, SERVER_STOP | "host.shutdown" | "config.reload")
                || descriptor.is_some_and(|descriptor| descriptor.spec.local))
        {
            return Err(local_control_required(method));
        }
        if matches!(method, "layout.lease_ids" | "layout.adopt") {
            return Err(retired_on_control(method));
        }
        if descriptor.is_some_and(|descriptor| descriptor.spec.owner == Owner::Worker) {
            if method == surface_type::CallSurface::SPEC.name
                && let Some((method, params)) = host
                    .worker_lane()
                    .and_then(|lane| lane.surface_api_call(&call.payload))
            {
                let surface = call.payload["surface_id"].take();
                call.method = method;
                call.payload = params;
                return self
                    .answer(call)
                    .map(|answer| crate::control::answer_about_surface(answer, surface));
            }
            let declared = (method == "client.keymap")
                .then(|| call.payload["actions"].clone())
                .and_then(|actions| {
                    serde_json::from_value::<Vec<ClientDeclaredAction>>(actions).ok()
                })
                .filter(|actions| !actions.is_empty());
            let answer = self.call_worker(&mut call)?;
            if let Some(actions) = declared {
                self.shared.roster.declare(call.client_id, actions);
            }
            if method == surface_type::Create::SPEC.name
                && let Some(session) = answer["session"]
                    .as_str()
                    .and_then(|session| SessionId::parse(session).ok())
            {
                self.own_created(&call, &session);
            }
            return Ok(answer);
        }
        if method == METHOD_PEER_CLASSIFY {
            let envelope = classify_for(host, principal, &id, &call.payload);
            return match envelope.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(api_error(&envelope)),
            };
        }
        if matches!(method, "client.key" | "client.keys" | "client.action") {
            return self.client_key(call);
        }
        if method == METHOD_DATA_CONNECT {
            return self.data_connect(call.client_id, call.principal, call.payload, call.forwarded);
        }
        let mut params = std::mem::take(&mut call.payload);
        if matches!(method, "surface.own" | "surface.disown") {
            return self.change_owner(&call, params);
        }
        if matches!(method, "terminal.resize" | "session.resize") {
            return self.size_control(&call, params);
        }
        if terminal_reads::METHODS.contains(&method) {
            return self.read_terminal(&call, params);
        }
        if terminal_files::METHODS.contains(&method) {
            return self.files_of_terminal(&call, params);
        }
        if method == terminal_input::METHOD {
            return self.input_to_terminal(&call, params);
        }
        if method == "session.appearance" {
            return self.look_control(&call, params);
        }
        if method == METHOD_RESUME_ATTEMPT
            && let Some(report) = resume_start_from_unplaced_caller(
                host,
                principal,
                call.principal.peer.as_deref(),
                &params,
            )
        {
            return Ok(report);
        }
        authorize_request(host, principal, &id, method, &mut params)
            .map_err(|envelope| api_error(&envelope))?;
        if method == "surface.event" {
            let asked: paneflow_api::methods::surface::EventParams = serde_json::from_value(params)
                .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
            if let Some(answered) = host.worker_lane().and_then(|lane| {
                lane.surface_event(
                    call.client_id,
                    asked.workspace_id,
                    asked.surface_id,
                    &asked.event,
                    asked.run.as_deref(),
                )
            }) {
                return answered
                    .map(|sent| serde_json::json!({"sent": sent}))
                    .map_err(worker_error);
            }
            let mut event = crate::surface_event::Event::try_from(asked.event)
                .map_err(|error| ApiError::new(ErrorCode::BadRequest, error))?;
            let missing = || {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!(
                        "no live terminal on surface {} in workspace {}",
                        asked.surface_id, asked.workspace_id
                    ),
                )
            };
            if asked.attachment.is_none()
                && host
                    .worker_lane()
                    .is_some_and(|lane| lane.a_window_draws_the_document(asked.surface_id))
            {
                return Err(missing());
            }
            let session = host
                .worker_lane()
                .and_then(|lane| {
                    lane.surface_session(asked.workspace_id, asked.surface_id)
                        .or_else(|| {
                            self.attached_unplaced_terminal(
                                lane,
                                &call.principal.on_the_lane(call.client_id),
                                asked.attachment.as_ref()?,
                            )
                        })
                })
                .ok_or_else(|| match host.worker_lane() {
                    Some(lane) => {
                        let place = (asked.workspace_id, asked.surface_id);
                        tell_where_it_moved(missing(), lane, place, asked.attachment.as_ref())
                    }
                    None => missing(),
                })?;
            let origin = crate::protocol::InputOrigin::of_principal(principal);
            let remote_generation = asked
                .attachment
                .as_ref()
                .and_then(|attachment| attachment.remote_generation);
            let generation =
                input_generation(host, &session, asked.attachment).ok_or_else(missing)?;
            if let crate::surface_event::Event::Pointer { grid, hand, .. } = &mut event {
                *grid = self.pointer_grid(call.client_id, &session, generation);
                hand.client = Some(call.client_id.to_owned());
            }
            let target = WriteTarget {
                session: &session,
                generation: Some(generation),
                remote_generation,
            };
            let (count, outcome) =
                host.surface_event(target, event, origin)
                    .map_err(|error| match error {
                        crate::HostError::SessionNotFound(_)
                        | crate::HostError::SessionNotLive(_)
                        | crate::HostError::Runtime(crate::runtime::RuntimeError::NotLive) => {
                            missing()
                        }
                        other => api_error(&error_to_envelope(&id, other.into())),
                    })?;
            if origin == crate::protocol::InputOrigin::Program && count != 0 {
                log::info!(
                    "paneflow-host: {}",
                    crate::control::control_input_audit(
                        &call.principal.client,
                        &session,
                        count as u64
                    )
                );
            }
            if let Some(news) = outcome
                .and_then(|outcome| self.shared.pointer_news(call.client_id, &session, outcome))
            {
                self.shared.tell_the_client(
                    call.client_id,
                    (asked.workspace_id, asked.surface_id),
                    &session,
                    &news,
                );
            }
            return Ok(serde_json::json!({"sent": count != 0}));
        }
        if method == METHOD_TRUST_FOLDER {
            if !self.origin.is_local() || *principal != Principal::Window {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    "Only the Paneflow window on this computer can trust a folder.",
                ));
            }
            let asked: paneflow_api::methods::session::TrustFolderParams =
                serde_json::from_value(params)
                    .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a folder."))?;
            host.trust_folder(std::path::Path::new(&asked.folder))
                .map_err(|error| api_error(&error_to_envelope(&id, error.into())))?;
            log::info!("paneflow-host: the user trusts {} again", asked.folder);
            return Ok(serde_json::json!({"trusted": true}));
        }
        if method == SERVER_STOP {
            return self.stop(call.principal, params);
        }
        let local_owner = self.origin.is_local() && principal.is_outside_every_pane();
        if super::apple_privacy::handles(method) {
            if !matches!(self.origin, Origin::Local) || !principal.is_outside_every_pane() {
                return Err(local_control_required(method));
            }
            return super::apple_privacy::call(method, params);
        }
        if method.starts_with("server.tailscale.") {
            if !matches!(self.origin, Origin::Local) || !principal.is_outside_every_pane() {
                return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
            }
            crate::pairing::may_use(&self.shared.network)?;
            let embedded = &self.shared.network_plugins.tailscale;
            let status = match method {
                "server.tailscale.enable" => {
                    let wanted = serde_json::from_value(params).map_err(|_| {
                        ApiError::new(ErrorCode::BadRequest, "Invalid Tailscale settings.")
                    })?;
                    embedded.enable(&self.host, wanted)?
                }
                "server.tailscale.disable" | "server.tailscale.logout" => {
                    let status = embedded.disable(method == "server.tailscale.logout")?;
                    if let Some(lane) = self.host.worker_lane() {
                        lane.tailscale_status_changed(status.clone());
                    }
                    status
                }
                "server.tailscale.login" => {
                    embedded.control(serde_json::json!({"type":"login"}))?
                }
                "server.tailscale.rename" => {
                    let wanted: paneflow_api::methods::tailscale::RenameParams =
                        serde_json::from_value(params).map_err(|_| {
                            ApiError::new(
                                ErrorCode::BadRequest,
                                "Expected a Tailscale device name.",
                            )
                        })?;
                    embedded
                        .control(serde_json::json!({"type":"rename","hostname":wanted.hostname}))?
                }
                _ => {
                    return Err(ApiError::new(
                        ErrorCode::MethodNotFound,
                        "Unknown Tailscale action.",
                    ));
                }
            };
            return Ok(serde_json::json!({"tailscale":status}));
        }
        if method.starts_with("server.pairing.") {
            if !local_owner {
                return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
            }
            if method == "server.pairing.list" {
                return Ok(serde_json::json!(crate::pairing::Service::devices(
                    host.home()
                )?));
            }
            let service = &self.shared.pairing;
            if method == "server.pairing.close" {
                service.close();
                return Ok(serde_json::json!({"pairing": service.status(host.home())}));
            }
            if method == "server.pairing.set_relay" {
                let asked: paneflow_api::methods::host::SetRelayParams =
                    serde_json::from_value(params).map_err(|_| {
                        ApiError::new(ErrorCode::BadRequest, "Expected a relay address or null.")
                    })?;
                let pairing = service.set_relay(
                    host.home(),
                    asked.address.as_deref(),
                    Some((Arc::downgrade(&self.host), self.shutdown.clone())),
                )?;
                return Ok(serde_json::json!({"pairing": pairing}));
            }
            if method != "server.pairing.open" {
                if !matches!(
                    method,
                    "server.pairing.confirm" | "server.pairing.reject" | "server.pairing.remove"
                ) {
                    return Err(ApiError::new(
                        ErrorCode::MethodNotFound,
                        "Unknown pairing method.",
                    ));
                }
                let asked = serde_json::from_value::<paneflow_api::methods::host::DeviceId>(params)
                    .ok()
                    .filter(|asked| asked.device_id.parse::<DeviceKey>().is_ok())
                    .ok_or_else(|| ApiError::new(ErrorCode::BadRequest, "Expected a device ID."))?;
                match method {
                    "server.pairing.remove" => service.remove(host.home(), &asked.device_id)?,
                    _ => service.decide(&asked.device_id, method == "server.pairing.confirm")?,
                }
                return Ok(serde_json::json!(
                    paneflow_api::methods::host::PairingChange {
                        device_id: asked.device_id,
                        pairing: service.status(host.home()),
                    }
                ));
            }
            let asked: paneflow_api::methods::host::PairingOpenParams =
                serde_json::from_value(params)
                    .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a server name."))?;
            let opened = service.open(
                host.home(),
                asked.name.as_deref(),
                Some((Arc::downgrade(&self.host), self.shutdown.clone())),
            )?;
            return Ok(serde_json::json!(opened));
        }
        if method == "server.plugin_restart" {
            if !self.origin.is_local()
                || self.is_sandboxed(principal)
                || matches!(principal, Principal::Unverified { .. })
            {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    "A plugin can only be restarted from the local server.",
                ));
            }
            let asked: paneflow_api::methods::host::ServerPluginRestartParams =
                serde_json::from_value(params)
                    .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a plugin name."))?;
            let lane = host.worker_lane().ok_or_else(|| {
                ApiError::new(ErrorCode::Conflict, "The session worker is unavailable.")
            })?;
            paneflow_wire::step_aside();
            lane.restart_plugin(&asked.name)?;
            return Ok(serde_json::json!({}));
        }
        if method == "server.status" {
            let mut counters = host.work_counters();
            if let (Value::Object(all), Some(Value::Object(worker))) = (
                &mut counters,
                host.worker_lane().and_then(|lane| lane.work_counters()),
            ) {
                all.extend(worker);
            }
            let identity = host.identity();
            let history = History::shipped();
            let (plugins_generation, plugins) = host
                .worker_lane()
                .map_or_else(|| (0, Vec::new()), |lane| lane.plugins());
            return Ok(serde_json::json!(
                paneflow_api::methods::host::ServerStatusResult {
                    pairing: local_owner.then(|| self.shared.pairing.status(host.home())),
                    plugins_generation,
                    plugins,
                    network_plugins: self.shared.network_plugins.status(local_owner),
                    tailscale: Some(
                        self.shared
                            .network_plugins
                            .tailscale
                            .state(matches!(self.origin, Origin::Local) && local_owner)
                    ),
                    counters,
                    pid: identity.pid,
                    version: identity.version.clone(),
                    build_id: host
                        .worker_lane()
                        .map_or(identity.build_id.as_str(), |lane| lane.server_build_id())
                        .to_owned(),
                    api_revision: history.newest(),
                    api_min_revision: history.min(),
                    endpoint: identity.endpoint.clone(),
                    uptime_ms: u64::try_from(self.shared.started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    instance_id: identity.host_instance.as_str().to_owned(),
                    host_id: crate::machine::host_id().map(str::to_owned),
                    started_at: paneflow_api::time::rfc3339(identity.started_at_ms / 1000),
                    exit_empty: self
                        .shared
                        .facts
                        .get()
                        .is_some_and(|facts| facts.exit_empty),
                    session_count: host.owned_sessions().len(),
                    asleep_count: host.asleep_count(),
                    sleep_after_ms: u64::try_from(host.sleep_after().as_millis())
                        .unwrap_or(u64::MAX),
                    config: host.worker_lane().map(|lane| lane.loaded_config()),
                    listeners: self.shared.listeners(host),
                    limits: host.worker_lane().and_then(|lane| lane.layout_limits()),
                }
            ));
        }
        if method == SERVER_VERSION {
            let build = self
                .shared
                .facts
                .get()
                .map(|facts| facts.build.clone())
                .unwrap_or_default();
            let history = History::shipped();
            return Ok(serde_json::json!(ServerVersionResult {
                version: host.identity().version.clone(),
                platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
                commit: build.commit.map(str::to_owned),
                built_at: build.built_at.map(paneflow_api::time::rfc3339),
                dirty: build.dirty,
                api_revision: history.newest(),
                api_min_revision: history.min(),
            }));
        }
        if matches!(
            method,
            "hosts.list" | "hosts.put" | "hosts.patch" | "hosts.remove"
        ) {
            let asker = hosts::Asker {
                client: &call.principal.client,
                local_owner,
                revision: call.revision,
                host: Some(host),
            };
            return self.shared.hosts(host.home(), method, params, &asker);
        }
        if method == METHOD_CLIENT_FOLLOW {
            return self.follow(&call, params);
        }
        if method == METHOD_CLIENT_UNFOLLOW {
            let asked: paneflow_api::methods::host::UnfollowParams = serde_json::from_value(params)
                .map_err(|error| {
                    ApiError::new(
                        ErrorCode::BadRequest,
                        format!("invalid client.unfollow params: {error}"),
                    )
                })?;
            let followed = self.shared.stop_follow(call.client_id, &asked.method);
            if asked.method == attach::ATTACH_FOLLOW {
                self.shared.leave_attachments(call.client_id);
                self.update_claims(call.client_id, "detach");
            }
            return Ok(serde_json::json!({"followed": followed}));
        }
        if let Some(answer) = system_answer(method, &params) {
            return answer;
        }
        if method == "workspace.attach" || method == "workspace.attach_all" {
            return self.workspace_attach(&call, method, params);
        }
        if method == "workspace.detach" {
            return self.workspace_detach(call.client_id, params);
        }
        if method == "client.bootstrap" {
            return self.bootstrap(&call, params);
        }
        if method == METHOD_CLIENT_SET_SCRIPT {
            return self.set_script(&call, params);
        }
        if method == "client.set_label" {
            return self.set_label(call.client_id, params);
        }
        if matches!(
            method,
            METHOD_CLIENT_LIST | "client.inspect" | "workspace.list_clients"
        ) {
            let performable = performable_actions(host, principal);
            let current = call.revision >= server_surfaces::REVISION;
            let sandboxed = self.is_sandboxed(principal);
            let reader = ListReader {
                client_id: call.client_id,
                lists_every_client: current,
                reads_details: if current {
                    self.origin.is_local() && !sandboxed
                } else {
                    local_owner
                },
                sandboxed,
            };
            return match method {
                METHOD_CLIENT_LIST => self.shared.list_clients(params, &performable, &reader),
                "client.inspect" => self.shared.inspect_client(params, &performable, &reader),
                _ => {
                    let asked: WorkspaceClientsParams = serde_json::from_value(params)
                        .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
                    self.call_worker(&mut Call {
                        client_id: call.client_id,
                        principal: call.principal,
                        method: "workspace.view",
                        payload: serde_json::json!({"workspace_id": asked.workspace_id}),
                        revision: call.revision,
                        ordered_after: None,
                        forwarded: None,
                    })?;
                    Ok(serde_json::json!(
                        self.shared.clients_of(asked.workspace_id, &reader)
                    ))
                }
            };
        }
        if targets::METHODS.contains(&method) {
            return self.find_targets(&call, params);
        }
        if method == METHOD_CLIENT_PERFORM {
            let mut params = params;
            if params["action"].as_str() == Some(DISPATCH_ACTION_NAME)
                && params["client_id"].as_str() != Some(call.client_id)
            {
                return Err(ApiError::new(
                    ErrorCode::Refused,
                    format!(
                        "{DISPATCH_ACTION} reaches only the client that started the run; another client cannot dispatch into it"
                    ),
                ));
            }
            authorize_perform(host, principal, &id, &mut params)?;
            let requester = roster::Requester {
                client_id: call.client_id.to_string(),
                info: self
                    .shared
                    .roster
                    .get(call.client_id)
                    .and_then(|known| known.description),
                identity: call.principal.identity.clone(),
            };
            return self
                .shared
                .perform(params, &requester)
                .map(|performed| serde_json::json!(performed));
        }
        if method == METHOD_CLIENT_REPLY {
            return self.shared.reply(call.client_id, params);
        }
        if method == tmux::METHOD_TMUX_COMPAT {
            return self.tmux_compat(call.client_id, call.principal, &params);
        }
        if SERVER_WORKSPACE_READS.contains(&method) && self.host.worker_lane().is_some() {
            return self.call_worker(&mut Call {
                payload: params,
                ..call
            });
        }
        if DATA_STREAMS.contains(&method) {
            if method == "session.attach" {
                self.host.count_attach_request();
            } else {
                self.host.count_output_request();
            }
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!(
                    "{method} streams terminal bytes; open a data connection with {}",
                    crate::worker_lane::DATA_INSTEAD
                ),
            ));
        }
        if FOLLOWED.contains(&method) {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!(
                    "{method} is a stream; follow the workspace with {}",
                    crate::worker_lane::ATTACH_INSTEAD
                ),
            ));
        }
        if let Some(descriptor) = CATALOG.as_ref().and_then(|catalog| catalog.get(method))
            && descriptor.spec.owner == Owner::Window
            && !served_on_control(descriptor)
            && !crate::control::CONTROL_METHODS.contains(&method)
        {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is answered by the Paneflow window, not by the server"),
            ));
        }
        if method == "host.hello" {
            return handshake(host, &params)
                .map(|(identity, _)| identity)
                .map_err(|message| ApiError::new(ErrorCode::BadRequest, message));
        }
        if let Some(envelope) = refuse_window_params_from_outside(&id, method, principal, &params) {
            return Err(api_error(&envelope));
        }
        let envelope = match method {
            "host.shutdown" => {
                let envelope = shutdown_envelope(host, &id, &params);
                if envelope.get("result").is_some() {
                    stop_serving(host, &self.shutdown);
                }
                envelope
            }
            METHOD_AGENT_EVENT => agent_event_envelope(host, &id, &params),
            METHOD_RESUME_ATTEMPT => match resume_attempt(host, principal, &params) {
                Ok(result) => result_envelope(&id, result),
                Err(error) => error_to_envelope(&id, error),
            },
            _ => Value::Null,
        };
        if !envelope.is_null() {
            return match envelope.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(api_error(&envelope)),
            };
        }
        let mut result = self.answer_control(call.client_id, call.principal, (method, &params));
        if method == "session.resume_records"
            && matches!(self.origin, Origin::Remote(_))
            && let Ok(listed) = &mut result
        {
            super::withhold_listed_variables(listed);
        }
        #[cfg(test)]
        if method == "session.input"
            && super::drops_the_connection_after_this_input(&params)
            && let Some(control) = &call.principal._control
        {
            control.break_off();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{DECISION_TABLE, table_principal, test_endpoint};
    use super::*;

    const AUTHORIZATION_REASONS: &[&str] =
        &["principal_refused", "unverified_caller", "source_mismatch"];

    fn decided(answer: &Result<Value, ApiError>) -> String {
        let reason = answer
            .as_ref()
            .err()
            .and_then(|error| error.data.as_ref())
            .and_then(|data| data["reason"].as_str());
        match reason {
            Some(reason) if AUTHORIZATION_REASONS.contains(&reason) => format!("refused:{reason}"),
            _ => "allowed".to_string(),
        }
    }

    #[test]
    fn a_shown_workspace_streams_only_the_active_pane_of_each_group() {
        let pane = |pane: u64, slot: u64, kind: &str| {
            serde_json::json!({"pane_id": pane, "slot_id": slot, "surface":
                {"surface_id": pane + 100, "type": kind, "session": format!("s{pane}")}})
        };
        let mut view = serde_json::json!({
            "active_tab_id": 2,
            "tabs": [{
                "tab_id": 2,
                "zoomed_pane_id": null,
                "root": {"kind": "split", "children": [
                    {"node": {"kind": "group", "slot_id": 10, "pane_ids": [21, 22], "active_pane_id": 22}},
                    {"node": {"kind": "pane", "slot_id": 11, "pane_id": 23}},
                    {"node": {"kind": "pane", "slot_id": 12, "pane_id": 24}},
                ]},
                "floating": [{"root":
                    {"kind": "group", "slot_id": 13, "pane_ids": [25, 26], "active_pane_id": 25}}],
                "panes": [
                    pane(21, 10, "terminal"), pane(22, 10, "terminal"), pane(23, 11, "terminal"),
                    pane(24, 12, "markdown"), pane(25, 13, "terminal"), pane(26, 13, "terminal"),
                ],
            }],
        });
        let drawn = &mut view["tabs"][0]["panes"][2]["surface"];
        drawn["type"] = serde_json::json!("roster");
        drawn["ui"] = serde_json::json!(["terminal"]);
        let shown = |surface: u64, session: &str| (surface, session.to_string());
        assert_eq!(
            visible_terminals(&view),
            [shown(122, "s22"), shown(123, "s23"), shown(125, "s25")]
        );
        view["tabs"][0]["zoomed_pane_id"] = serde_json::json!(22);
        assert_eq!(visible_terminals(&view), [shown(122, "s22")]);
    }

    #[test]
    fn a_close_refused_for_unsaved_files_reaches_the_client_as_a_conflict_naming_them() {
        let refused = worker_error(crate::worker_lane::LaneError {
            code: paneflow_api::methods::layout::ERR_UNSAVED_CHANGES,
            message: "Unsaved changes in 1 file would be lost: main.rs".into(),
            data: Some(serde_json::json!({
                "reason": paneflow_api::methods::layout::UNSAVED,
                "tab_ids": [2],
                "files": ["main.rs"],
            })),
        });
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(
            refused.data,
            Some(serde_json::json!({"reason": "unsaved", "tab_ids": [2], "files": ["main.rs"]}))
        );
        assert!(refused.message.contains("main.rs"), "{}", refused.message);
    }

    #[test]
    fn client_perform_is_authorized_as_the_method_its_action_stands_for() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let api = HostApi {
            shared: host.control_shared(),
            host: Arc::clone(&host),
            origin: Origin::Local,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
            me: std::sync::OnceLock::new(),
        };
        let pane = Caller {
            principal: table_principal("pane").expect("a pane principal"),
            client: "perform-test".to_string(),
            peer: None,
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        let perform = |action: &str| {
            api.call(Call {
                client_id: "perform-test",
                principal: &pane,
                method: "client.perform",
                payload: serde_json::json!({
                    "client_id": "no-such-client",
                    "action": action,
                    "scope_session": "s-claimed",
                }),
                revision: 1,
                ordered_after: None,
                forwarded: None,
            })
        };
        let counters = perform("counters").expect_err("no such client");
        assert_eq!(counters.code, ErrorCode::NotFound, "{counters:?}");
        let replay = perform("scroll_replay").expect_err("no such client");
        assert_eq!(replay.code, ErrorCode::NotFound, "{replay:?}");
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_pane_never_dispatches_a_window_action_but_can_list_them() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let pane = Principal::Pane {
            session: SessionId::new().to_string(),
            workspace: None,
        };
        let dispatched = host
            .perform_on_client(
                &pane,
                "no-such-client",
                "dispatch_action",
                serde_json::json!({"name": "toggle_zoom"}),
            )
            .expect_err("only the window can dispatch");
        assert!(
            dispatched.contains("does not answer a caller identified as pane"),
            "{dispatched}"
        );
        let listed = host
            .perform_on_client(&pane, "no-such-client", "list_actions", Value::Null)
            .expect_err("no such client");
        assert!(listed.contains("no connected client"), "{listed}");
        let window = host
            .perform_on_client(
                &Principal::Window,
                "no-such-client",
                "dispatch_action",
                serde_json::json!({"name": "toggle_zoom"}),
            )
            .expect_err("no such client");
        assert!(window.contains("no connected client"), "{window}");
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn every_host_case_of_the_decision_table_decides_the_same_on_api_control() {
        decide_every_case_owned_by("host");
    }

    #[test]
    fn every_window_case_of_the_decision_table_decides_the_same_on_api_control() {
        decide_every_case_owned_by("window");
    }

    fn decide_every_case_owned_by(owner: &str) {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &test_endpoint(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let api = HostApi {
            shared: host.control_shared(),
            host: Arc::clone(&host),
            origin: Origin::Local,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
            me: std::sync::OnceLock::new(),
        };
        let cwd = tempfile::tempdir().unwrap();
        let workspace = paneflow_config::schema::WorkspaceId::new();
        let calling_pane = host
            .create(crate::CreateSession {
                workspace: Some(workspace.clone()),
                cwd: Some(cwd.path().display().to_string()),
                shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
                ..crate::CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        let mut rows: Vec<Vec<&str>> = DECISION_TABLE
            .lines()
            .skip(1)
            .take_while(|row| !row.starts_with('#'))
            .map(|row| row.split_whitespace().collect::<Vec<_>>())
            .filter(|fields| fields.get(1) == Some(&owner))
            .collect();
        rows.sort_by_key(|fields| fields[0] == "host.shutdown");
        let mut checked = 0;
        {
            for fields in &rows {
                let (method, kind) = (fields[0], fields[2]);
                let caller = Caller {
                    principal: match kind {
                        "pane" => Principal::Pane {
                            session: calling_pane.to_string(),
                            workspace: Some(workspace.to_string()),
                        },
                        _ => table_principal(kind).expect("a known principal"),
                    },
                    client: "decision-table".to_string(),
                    peer: None,
                    identity: None,
                    present: None,
                    _control: None,
                    doubt: None,
                    since: Instant::now(),
                };
                let mut payload = serde_json::json!({"scope_session": "s-claimed"});
                if method == "session.create" {
                    payload["cwd"] = serde_json::json!(cwd.path());
                }
                let answer = api.call(Call {
                    client_id: "decision-table",
                    principal: &caller,
                    method,
                    payload,
                    revision: 1,
                    ordered_after: None,
                    forwarded: None,
                });
                let expected = if fields[3].starts_with("allowed") {
                    "allowed"
                } else {
                    fields[3]
                };
                assert_eq!(decided(&answer), expected, "{method} as {kind}: {answer:?}");
                checked += 1;
            }
        }
        assert!(checked >= 4 * 2, "{checked}");
        for opened in host.list(None) {
            assert_eq!(opened.manifest.cwd, cwd.path().display().to_string());
            assert!(!opened.manifest.launch.sandbox);
        }
        let _ = host.request_shutdown(true);
    }

    fn opened_control(
        endpoint: &std::path::Path,
        kind: &str,
        actions: &[&str],
    ) -> Box<paneflow_wire::client::Control> {
        let mut hello = paneflow_wire::client::hello(1, 1, None);
        hello["client"]["kind"] = serde_json::json!(kind);
        if !actions.is_empty() {
            hello["client"]["actions"] = serde_json::json!(actions);
        }
        match paneflow_wire::client::Control::open(endpoint, &hello, Duration::from_secs(10))
            .unwrap()
        {
            paneflow_wire::client::Opened::Welcome(control) => control,
            _ => panic!("the host endpoint did not welcome the {kind} client"),
        }
    }

    fn listing_api(host: &Arc<SessionHost>, origin: Origin) -> HostApi {
        HostApi {
            shared: host.control_shared(),
            host: Arc::clone(host),
            origin,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
            me: std::sync::OnceLock::new(),
        }
    }

    fn list_as(api: &HostApi, principal: Principal, payload: Value) -> Result<Value, ApiError> {
        call_as(api, principal, "client.list", payload)
    }

    fn call_as(
        api: &HostApi,
        principal: Principal,
        method: &str,
        payload: Value,
    ) -> Result<Value, ApiError> {
        let caller = Caller {
            principal,
            client: "client-list".to_string(),
            peer: None,
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        api.call(Call {
            client_id: "client-list",
            principal: &caller,
            method,
            payload,
            revision: 1,
            ordered_after: None,
            forwarded: None,
        })
    }

    #[test]
    fn a_kept_variable_is_read_by_local_callers_and_withheld_from_the_others() {
        const VALUE: &str = "hunter2";
        let kept = crate::host::resume_restart_tests::Pane::that_keeps_a_variable("TOKEN", VALUE);
        let pane = |sandboxed| Principal::Pane {
            session: kept.beside_a_pane(sandboxed).to_string(),
            workspace: None,
        };
        let read = |origin: Origin, principal: Principal| {
            call_as(
                &listing_api(kept.host(), origin),
                principal,
                "session.resume_records",
                serde_json::json!({"session": kept.session}),
            )
        };
        let open = pane(false);
        for (origin, principal) in [
            (Origin::Local, Principal::Window),
            (Origin::Local, Principal::External),
            (Origin::Local, open.clone()),
            (Origin::Pane(open.clone()), open),
        ] {
            let listed = read(origin, principal.clone()).unwrap();
            let row = &listed["records"][0];
            assert_eq!(row["trusted"], true, "{principal:?}: {listed}");
            assert_eq!(
                row["env"],
                serde_json::json!([format!("TOKEN={VALUE}")]),
                "{principal:?}"
            );
            assert!(row.get("env_withheld").is_none(), "{principal:?}");
        }
        let fenced = pane(true);
        let paired = || Origin::Remote(super::super::RemoteAccess::authenticated("tablet".into()));
        for (origin, principal) in [
            (Origin::Local, fenced.clone()),
            (Origin::Pane(fenced.clone()), fenced),
            (paired(), Principal::External),
            (paired(), Principal::Window),
        ] {
            let listed = read(origin, principal.clone()).unwrap();
            assert!(!listed.to_string().contains(VALUE), "{principal:?}");
            let row = &listed["records"][0];
            assert_eq!(row["trusted"], true, "{principal:?}: {listed}");
            assert_eq!(row["env_withheld"], true, "{principal:?}: {listed}");
        }
        for origin in [Origin::Local, paired()] {
            let unknown = table_principal("unverified").unwrap();
            let answer = read(origin, unknown);
            assert!(!format!("{answer:?}").contains(VALUE), "{answer:?}");
        }
        for method in ["session.list", "session.inspect"] {
            let listed = call_as(
                &listing_api(kept.host(), Origin::Local),
                Principal::External,
                method,
                serde_json::json!({"session": kept.session}),
            )
            .unwrap();
            assert!(!listed.to_string().contains(VALUE), "{method}: {listed}");
        }
    }

    fn listed_ids(listed: &Value) -> Vec<String> {
        listed["clients"]
            .as_array()
            .unwrap_or_else(|| panic!("a client list: {listed}"))
            .iter()
            .map(|client| client["client_id"].as_str().unwrap().to_string())
            .collect()
    }

    struct Listing {
        host: Arc<SessionHost>,
        server: Option<super::super::ServerHandle>,
        counting: Box<paneflow_wire::client::Control>,
        replaying: Box<paneflow_wire::client::Control>,
        silent: Box<paneflow_wire::client::Control>,
        _home: tempfile::TempDir,
    }

    impl Listing {
        fn start() -> Self {
            let home = tempfile::tempdir().unwrap();
            let endpoint = test_endpoint(home.path());
            let host =
                SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
            let server = super::super::ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
            let counting = opened_control(server.endpoint(), "app", &["counters"]);
            let replaying = opened_control(server.endpoint(), "app", &["scroll_replay"]);
            let silent = opened_control(server.endpoint(), "cli", &[]);
            Self {
                host,
                server: Some(server),
                counting,
                replaying,
                silent,
                _home: home,
            }
        }

        fn ids(&self, controls: &[&paneflow_wire::client::Control]) -> Vec<String> {
            controls
                .iter()
                .map(|control| control.client_id().to_string())
                .collect()
        }

        fn sees(&self, origin: Origin, principal: Principal) -> Vec<String> {
            let api = listing_api(&self.host, origin);
            listed_ids(&list_as(&api, principal, serde_json::json!({})).unwrap())
        }

        fn pids(&self, origin: Origin, principal: Principal) -> Vec<Value> {
            let api = listing_api(&self.host, origin);
            let listed = list_as(&api, principal, serde_json::json!({})).unwrap();
            assert!(!listed_ids(&listed).is_empty(), "{listed}");
            listed["clients"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|client| client.get("pid").cloned().unwrap_or(Value::Null))
                .collect()
        }
    }

    impl Drop for Listing {
        fn drop(&mut self) {
            if let Some(server) = self.server.take() {
                let _ = server.stop();
            }
            let _ = self.host.request_shutdown(true);
        }
    }

    #[test]
    fn client_perform_refuses_external_dispatch_before_queuing_a_window_event() {
        use paneflow_wire::client::Received;

        let listing = Listing::start();
        let mut recorder = opened_control(
            listing.server.as_ref().unwrap().endpoint(),
            "cli",
            &["dispatch_action"],
        );
        let id = recorder
            .send_request(
                "client.perform",
                serde_json::json!({
                    "client_id": recorder.client_id(),
                    "action": "dispatch_action",
                    "args": {"name": "fixture_action"},
                }),
            )
            .unwrap();
        let Received::Json(response) = recorder.next_message() else {
            panic!("the recorder receives a refusal");
        };
        assert_eq!(response["type"], "response", "{response}");
        assert_eq!(response["id"], id, "{response}");
        assert_eq!(
            response["error"]["data"]["reason"], "principal_refused",
            "{response}"
        );
    }

    #[test]
    fn client_perform_dispatches_from_the_window_that_started_the_run() {
        let listing = Listing::start();
        let api = listing_api(&listing.host, Origin::Local);
        let mut recorder = opened_control(
            listing.server.as_ref().unwrap().endpoint(),
            "app",
            &["dispatch_action"],
        );
        let client_id = recorder.client_id().to_string();
        let caller = Caller {
            principal: Principal::Window,
            client: "window-dispatch-fixture".to_string(),
            peer: None,
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        let args = serde_json::json!({"name": "fixture_action"});
        std::thread::scope(|scope| {
            let request = scope.spawn(|| {
                api.call(Call {
                    client_id: &client_id,
                    principal: &caller,
                    method: "client.perform",
                    payload: serde_json::json!({
                        "client_id": client_id,
                        "action": "dispatch_action",
                        "args": args,
                    }),
                    revision: 1,
                    ordered_after: None,
                    forwarded: None,
                })
            });
            let event = recorder.event().unwrap();
            assert_eq!(event["payload"]["type"], "client.perform", "{event}");
            let performed = &event["payload"]["payload"];
            assert_eq!(performed["action"], "dispatch_action", "{event}");
            assert_eq!(performed["args"], args, "{event}");
            let reply = recorder
                .call(
                    "client.reply",
                    serde_json::json!({
                        "request_id": performed["request_id"],
                        "result": {"recorded": true},
                    }),
                )
                .unwrap();
            assert_eq!(reply["payload"]["delivered"], true, "{reply}");
            assert_eq!(
                request.join().unwrap().unwrap(),
                serde_json::json!({
                    "result": {"recorded": true},
                    "performed_by": recorder.client_id(),
                })
            );
        });
    }

    #[test]
    fn client_list_names_only_the_clients_the_caller_may_perform_on_in_connection_order() {
        let mut listing = Listing::start();
        let mut lister = opened_control(listing.server.as_ref().unwrap().endpoint(), "cli", &[]);
        let response = lister.call("client.list", serde_json::json!({})).unwrap();
        let listed = response["payload"].clone();
        assert_eq!(
            listed_ids(&listed),
            listing.ids(&[&listing.counting, &listing.replaying]),
            "a client that declared no action is never listed: {response}"
        );
        let entry = &listed["clients"][0];
        assert_eq!(entry["info"]["kind"], "app", "{listed}");
        assert_eq!(entry["info"]["name"], "paneflow-wire-test", "{listed}");
        assert_eq!(entry["info"]["actions"], serde_json::json!(["counters"]));
        assert_eq!(entry["pid"], std::process::id(), "{listed}");
        let performers = lister
            .call(
                "client.list",
                serde_json::json!({"kinds": ["app"], "performs": "scroll_replay"}),
            )
            .unwrap()["payload"]
            .take();
        assert_eq!(listed_ids(&performers), listing.ids(&[&listing.replaying]));
        let typo = lister
            .call("client.list", serde_json::json!({"kind": "app"}))
            .unwrap();
        assert_eq!(typo["error"]["code"], "bad_request", "{typo}");
        assert!(typo.get("payload").is_none(), "{typo}");
        let counting_id = listing.counting.client_id().to_string();
        drop(lister);
        let replaced = opened_control(
            listing.server.as_ref().unwrap().endpoint(),
            "app",
            &["counters"],
        );
        let gone = std::mem::replace(&mut listing.counting, replaced);
        drop(gone);
        let left_by = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let api = listing_api(&listing.host, Origin::Local);
            let all = |filter| list_as(&api, Principal::External, filter).unwrap();
            let seen = all(serde_json::json!({}));
            if seen["clients"][0]["connection_state"] == "lost" {
                assert_eq!(seen["clients"][0]["client_id"], counting_id, "{seen}");
                assert!(seen["clients"][0]["connection_lost_at"].is_string());
                let mut expected = vec![counting_id];
                expected.extend(listing.ids(&[&listing.replaying, &listing.counting]));
                assert_eq!(
                    listed_ids(&seen),
                    expected,
                    "a new connection is listed after the ones opened before it"
                );
                assert_eq!(
                    listed_ids(&all(serde_json::json!({"performs": "counters"}))),
                    listing.ids(&[&listing.counting]),
                    "a lost client performs nothing"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < left_by,
                "a lost client is said to be connected: {seen}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_sandboxed_pane_sees_that_a_client_is_there_but_not_who_it_is() {
        let listing = Listing::start();
        let pane = || table_principal("pane").expect("a pane principal");
        let list = |origin, principal| {
            let caller = Caller {
                principal,
                client: "client-list".to_string(),
                peer: None,
                identity: None,
                present: None,
                _control: None,
                doubt: None,
                since: Instant::now(),
            };
            listing_api(&listing.host, origin)
                .call(Call {
                    client_id: "client-list",
                    principal: &caller,
                    method: "client.list",
                    payload: serde_json::json!({}),
                    revision: server_surfaces::REVISION,
                    ordered_after: None,
                    forwarded: None,
                })
                .unwrap()
        };
        let everyone = listing.ids(&[&listing.counting, &listing.replaying, &listing.silent]);
        let local = list(Origin::Local, Principal::External);
        assert_eq!(listed_ids(&local), everyone);
        assert_eq!(local["clients"][2]["identity"]["pid"], std::process::id());
        let sandboxed = list(Origin::Pane(pane()), pane());
        assert_eq!(listed_ids(&sandboxed), everyone);
        for client in sandboxed["clients"].as_array().unwrap() {
            assert!(client.get("pid").is_none(), "{sandboxed}");
            assert_eq!(
                client["identity"].as_object().unwrap().len(),
                2,
                "only the kind and the transport: {sandboxed}"
            );
        }
        assert!(
            sandboxed["clients"][2]["info"].get("name").is_none(),
            "{sandboxed}"
        );
    }

    #[test]
    fn a_client_that_arrived_during_a_failed_stop_is_served_afterwards() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = crate::endpoint::host_endpoint_path(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let server = crate::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let shared = host.control_shared();
        assert!(shared.presence.close_unless(|present| present > 0));
        let hello = paneflow_wire::client::hello(server_surfaces::REVISION, 1, None);
        let opened = paneflow_wire::client::Control::open(
            endpoint.as_path(),
            &hello,
            Duration::from_secs(30),
        )
        .unwrap();
        let paneflow_wire::client::Opened::Welcome(mut client) = opened else {
            panic!("the server did not welcome the client");
        };
        let during = client.call("server.status", serde_json::json!({})).unwrap();
        assert_eq!(
            during["error"]["data"]["reason"], "shutting_down",
            "{during}"
        );
        shared.presence.open();
        assert!(matches!(
            super::super::stop_if_idle(&host, 0),
            Err(crate::HostError::InUse { clients: 1, .. })
        ));
        let after = client.call("server.status", serde_json::json!({})).unwrap();
        assert!(after.get("error").is_none(), "{after}");
        drop(client);
        server.stop().unwrap();
    }

    #[test]
    fn a_stream_asked_during_a_stop_is_told_that_the_server_stops() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = crate::endpoint::host_endpoint_path(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let server = crate::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let created = host
            .create(crate::CreateSession {
                shell: Some(shell.to_string()),
                cwd: Some(home.path().display().to_string()),
                ..crate::CreateSession::default()
            })
            .unwrap();
        let hello = paneflow_wire::client::hello(server_surfaces::REVISION, 1, None);
        let wait = Duration::from_secs(30);
        let opened = paneflow_wire::client::Control::open(endpoint.as_path(), &hello, wait);
        let Ok(paneflow_wire::client::Opened::Welcome(mut client)) = opened else {
            panic!("the server did not welcome the client");
        };
        host.shut_down(true, false).unwrap();
        let answer = client
            .call(
                "data.connect",
                serde_json::json!({"session": created.manifest.session}),
            )
            .unwrap();
        assert_eq!(answer["error"]["code"], "not_found", "{answer}");
        assert_eq!(
            answer["error"]["data"]["reason"], "shutting_down",
            "{answer}"
        );
        drop(client);
        server.stop().unwrap();
    }

    #[test]
    fn a_sandboxed_pane_and_a_remote_caller_never_stop_the_server() {
        let listing = Listing::start();
        let pane = || table_principal("pane").expect("a pane principal");
        let remote = super::super::RemoteAccess::authenticated("device-b".into());
        for (origin, principal) in [
            (Origin::Pane(pane()), pane()),
            (Origin::Local, pane()),
            (Origin::Remote(remote), Principal::External),
        ] {
            let caller = Caller {
                principal,
                client: "stopper".to_string(),
                peer: None,
                identity: None,
                present: None,
                _control: None,
                doubt: None,
                since: Instant::now(),
            };
            let answer = listing_api(&listing.host, origin).call(Call {
                client_id: "stopper",
                principal: &caller,
                method: SERVER_STOP,
                payload: serde_json::json!({}),
                revision: server_surfaces::REVISION,
                ordered_after: None,
                forwarded: None,
            });
            let error = answer.expect_err("only the local endpoint stops the server");
            assert_eq!(error.code, ErrorCode::Refused);
            assert!(error.message.contains("Local control"), "{}", error.message);
        }
        assert!(!listing.host.is_shutting_down());
    }

    #[test]
    fn each_principal_learns_only_the_clients_it_may_perform_on() {
        let listing = Listing::start();
        let pane = || table_principal("pane").expect("a pane principal");
        let both = listing.ids(&[&listing.counting, &listing.replaying]);
        let silent = listing.silent.client_id().to_string();
        assert_eq!(listing.sees(Origin::Local, Principal::Window), both);
        assert_eq!(listing.sees(Origin::Local, Principal::External), both);
        assert_eq!(listing.sees(Origin::Pane(pane()), pane()), both);
        for principal in [Principal::Window, Principal::External, pane()] {
            assert!(
                !listing
                    .sees(Origin::Local, principal.clone())
                    .contains(&silent),
                "{principal:?} learns a client it cannot perform on"
            );
        }
        let own = serde_json::json!(std::process::id());
        for principal in [Principal::Window, Principal::External] {
            assert!(
                listing
                    .pids(Origin::Local, principal.clone())
                    .iter()
                    .all(|pid| *pid == own),
                "a local {principal:?} outside every pane reads each client's pid"
            );
        }
        let active_remote = super::super::RemoteAccess::authenticated("device-b".into());
        for (origin, principal) in [
            (Origin::Pane(pane()), pane()),
            (Origin::Local, pane()),
            (Origin::Remote(active_remote), Principal::External),
        ] {
            let pids = listing.pids(origin, principal.clone());
            assert!(
                pids.iter().all(Value::is_null),
                "{principal:?} learns a pid: {pids:?}"
            );
        }
        let unverified = list_as(
            &listing_api(&listing.host, Origin::Local),
            table_principal("unverified").expect("an unverified principal"),
            serde_json::json!({}),
        )
        .expect_err("an unverified caller is refused");
        assert_eq!(
            decided(&Err(unverified.clone())),
            "refused:unverified_caller"
        );
        let revoked_access = super::super::RemoteAccess::authenticated("device-a".into());
        revoked_access.revoke();
        let revoked = list_as(
            &listing_api(&listing.host, Origin::Remote(revoked_access)),
            Principal::External,
            serde_json::json!({}),
        )
        .expect_err("a revoked remote caller is refused");
        assert_eq!(revoked.code, ErrorCode::Refused, "{revoked:?}");
        for refused in [unverified, revoked] {
            let told = format!("{refused:?}");
            for id in both.iter().chain([&silent]) {
                assert!(!told.contains(id.as_str()), "{told}");
            }
            assert!(!told.contains("client:"), "{told}");
            assert!(!told.contains("clients"), "{told}");
        }
    }

    #[test]
    fn a_pane_surface_read_perform_carries_its_own_scope_unless_it_asks_for_all() {
        let listing = Listing::start();
        let endpoint = listing.server.as_ref().unwrap().endpoint().to_path_buf();
        let mut window = opened_control(&endpoint, "app", &["surface_read"]);
        window.set_timeout(Duration::from_secs(10));
        let window_id = window.client_id().to_string();
        let api = listing_api(&listing.host, Origin::Local);
        let pane = Caller {
            principal: table_principal("pane").expect("a pane principal"),
            client: "perform-read".to_string(),
            peer: None,
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        let read = |args: Value| {
            api.call(Call {
                client_id: "perform-read",
                principal: &pane,
                method: "client.perform",
                payload: serde_json::json!({
                    "client_id": window_id,
                    "action": "surface_read",
                    "args": args,
                    "timeout_ms": 200,
                }),
                revision: 1,
                ordered_after: None,
                forwarded: None,
            })
        };
        let forged = read(serde_json::json!({"surface_id": 3, "scope_session": "s-forged"}))
            .expect_err("the window never answers");
        assert_eq!(forged.code, ErrorCode::Timeout, "{forged:?}");
        let delivered = window.event().expect("the window receives the read");
        let performed = &delivered["payload"]["payload"];
        assert_eq!(performed["action"], "surface_read", "{delivered}");
        assert_eq!(
            performed["args"]["scope_session"], "s-caller",
            "a name is looked up from the calling pane first: {delivered}"
        );
        assert_eq!(performed["args"]["surface_id"], 3, "{delivered}");
        read(serde_json::json!({"surface_id": 3, "scope": "all"}))
            .expect_err("the window never answers");
        let everywhere = window.event().expect("the window receives the read");
        let performed = &everywhere["payload"]["payload"];
        assert!(
            performed["args"].get("scope_session").is_none(),
            "{everywhere}"
        );
    }

    #[test]
    fn a_perform_waits_ten_seconds_by_default_and_thirty_at_most() {
        let shipped = ControlShared::new().perform_waits;
        assert_eq!(shipped.wait(None), Duration::from_secs(10));
        assert_eq!(shipped.wait(Some(200)), Duration::from_millis(200));
        assert_eq!(shipped.wait(Some(30_000)), Duration::from_secs(30));
        assert_eq!(shipped.wait(Some(120_000)), Duration::from_secs(30));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_longest_replay_the_window_accepts_answers_within_the_longest_perform_wait() {
        use paneflow_api::methods::debug::{SCROLL_REPLAY_MAX_DURATION_US, ScrollReplayParams};
        let longest: ScrollReplayParams = serde_json::from_value(serde_json::json!({
            "surface_id": 1,
            "events": [{"t_us": SCROLL_REPLAY_MAX_DURATION_US, "kind": "lines", "dx": 0.0, "dy": 1.0, "phase": "moved", "source": "wheel"}],
            "from_bottom": true,
            "view": "markdown",
        }))
        .unwrap();
        let ceiling = ControlShared::new().perform_waits.wait(Some(u64::MAX));
        assert!(
            longest.longest_answer() <= ceiling,
            "{:?} > {ceiling:?}",
            longest.longest_answer()
        );
    }

    #[test]
    fn a_silent_client_times_out_at_the_lane_default_or_its_ceiling() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        assert!(host.install_control_shared(Arc::new(ControlShared::with_perform_waits(150, 300))));
        let server = super::super::ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        let silent = match paneflow_wire::client::Control::open(
            server.endpoint(),
            &paneflow_wire::client::hello(1, 1, None),
            Duration::from_secs(10),
        )
        .unwrap()
        {
            paneflow_wire::client::Opened::Welcome(control) => control,
            _ => panic!("the host endpoint did not welcome the silent client"),
        };
        let api = HostApi {
            shared: host.control_shared(),
            host: Arc::clone(&host),
            origin: Origin::Local,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
            me: std::sync::OnceLock::new(),
        };
        let window = Caller {
            principal: Principal::Window,
            client: "perform-waits".to_string(),
            peer: None,
            identity: None,
            present: None,
            _control: None,
            doubt: None,
            since: Instant::now(),
        };
        let attached_by = std::time::Instant::now() + Duration::from_secs(10);
        while !api
            .shared
            .hub
            .connected_clients()
            .iter()
            .any(|client| client == silent.client_id())
        {
            assert!(
                std::time::Instant::now() < attached_by,
                "the silent client was never attached to the hub"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        for (timeout_ms, waited) in [(None, "within 150 ms"), (Some(120_000), "within 300 ms")] {
            let mut payload = serde_json::json!({
                "client_id": silent.client_id(),
                "action": "counters",
            });
            if let Some(timeout_ms) = timeout_ms {
                payload["timeout_ms"] = serde_json::json!(timeout_ms);
            }
            let refused = api
                .call(Call {
                    client_id: "perform-waits",
                    principal: &window,
                    method: "client.perform",
                    payload,
                    revision: 1,
                    ordered_after: None,
                    forwarded: None,
                })
                .expect_err("the silent client never answers");
            assert_eq!(refused.code, ErrorCode::Timeout, "{refused:?}");
            assert!(refused.message.contains(waited), "{}", refused.message);
        }
        drop(silent);
        server.stop().unwrap();
        let _ = host.request_shutdown(true);
    }
}
