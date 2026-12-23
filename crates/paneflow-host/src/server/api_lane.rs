mod access;
mod attach;
mod data;
mod hosts;
mod ownership;
mod tmux;

use access::Origin;
pub use access::RemoteAccess;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::history::History;
use paneflow_api::methods::host::{
    PERFORM_ACTIONS, PERFORM_DEFAULT_TIMEOUT_MS, PERFORM_MAX_TIMEOUT_MS, PerformParams, ReplyParams,
};
use paneflow_api::{Owner, Principal};
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_peer::PeerRead;
use paneflow_wire::{
    Api, ApiError, Call, ClientInfo, ControlLimits, Delivery, ErrorCode, FrontDoor,
    FrontDoorLimits, Hub, Peer, Service,
};
use serde_json::Value;

use super::{
    CATALOG, ConnectionAliases, ERR_BUSY, ERR_CHECKPOINT_TOO_LARGE, ERR_DEADLINE,
    ERR_ENGINE_REQUIRED, ERR_FRAME_TOO_LARGE, ERR_GENERATION_MISMATCH, ERR_INVALID_PARAMS,
    ERR_INVALID_REQUEST, ERR_LAUNCH_PENDING, ERR_METHOD_NOT_FOUND, ERR_NO_CONTROLLER,
    ERR_OUTPUT_EVICTED, ERR_OWNERSHIP_UNRESOLVED, ERR_PROCESS_UNVERIFIED, ERR_SESSION_LIVE,
    ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN, ERR_SURFACE_GONE,
    ERR_SURFACE_TAKEN, METHOD_AGENT_EVENT, METHOD_AGENT_FOLLOW, METHOD_APPROVAL_DECIDE,
    METHOD_APPROVAL_FOLLOW, METHOD_PEER_CLASSIFY, METHOD_RESUME_ATTEMPT, METHOD_TRUST_FOLDER,
    METHOD_WHOAMI, Placed, SessionHost, agent_event_envelope, answer_request, authorize_request,
    classify_for, classify_read, classify_read_known_as, closed_gate_refusal, decide_approval,
    error_envelope, error_to_envelope, handshake, refuse_window_params_from_outside,
    result_envelope, resume_attempt, resume_start_from_unplaced_caller, shutdown_envelope,
    stop_serving,
};
use crate::host::WriteTarget;
use crate::protocol::ClientHello;
use crate::worker_lane::{BindingOutcome, LaneCaller};

const KEYS_CALL_BUDGET: Duration = Duration::from_secs(1);

struct KeyDesk<'a> {
    caller: LaneCaller<'a>,
    identity: &'a Caller,
    revision: u32,
    scope: Value,
    permissions: crate::control::ControlPermissions,
    lane: &'a Arc<dyn crate::worker_lane::WorkerLane>,
}

fn key_clock_ms() -> u64 {
    static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let elapsed = STARTED.get_or_init(Instant::now).elapsed();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn no_matching_surface() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no matching terminal surface")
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
const METHOD_CLIENT_FOLLOW: &str = "client.follow";
const METHOD_CLIENT_UNFOLLOW: &str = "client.unfollow";
const FOLLOW_LIVENESS: Duration = Duration::from_secs(1);
pub(crate) const PERFORM_EVENT: &str = "client.perform";
const APP_KIND: &str = "app";
const CONTROL_CLAIM: &str = "paneflow-control";

const DATA_STREAMS: &[&str] = &["session.attach", "session.output"];

const METHOD_DATA_CONNECT: &str = crate::worker_lane::DATA_INSTEAD;

const SERVER_WORKSPACE_READS: &[&str] = &["workspace.list", "workspace.current"];

const FOLLOWED: &[&str] = &[METHOD_APPROVAL_FOLLOW, METHOD_AGENT_FOLLOW];

pub(super) struct Caller {
    principal: Principal,
    client: String,
    peer: Option<Arc<paneflow_peer::PeerIdentity>>,
    _control: Option<Arc<Peer>>,
    doubt: Option<Doubt>,
}

struct Doubt {
    claim: &'static str,
    undecided: bool,
    resolved: std::sync::OnceLock<Box<Caller>>,
}

impl Caller {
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
                _control: self._control.clone(),
                doubt: None,
            })
        })
    }
}

struct Pending {
    client: String,
    answer: SyncSender<Result<Value, String>>,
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

pub(crate) struct ControlShared {
    owners: Mutex<ownership::Owners>,
    started: Instant,
    pub(super) pairing: crate::pairing::Service,
    hosts: Mutex<()>,
    hub: Arc<Hub>,
    data: Arc<data::DataBook>,
    performs: Mutex<HashMap<String, Pending>>,
    perform_waits: PerformWaits,
    next_request: AtomicU64,
    teams: Mutex<crate::tmux_compat::teams::TmuxTeams>,
    follows: Mutex<HashMap<(String, String), Arc<AtomicBool>>>,
    attachments: Mutex<HashMap<String, Arc<Mutex<attach::Attachment>>>>,
    #[cfg(windows)]
    pub(super) pipe_accept: super::pipe_accept::PipeAccept,
}

impl ControlShared {
    pub(crate) fn sweep_streams(&self) {
        self.data.sweep();
    }

    pub(super) fn close_clients(&self) {
        self.hub.close_clients();
    }

    pub(crate) fn new() -> Self {
        Self {
            owners: Mutex::default(),
            hub: Hub::new(History::shipped()),
            started: Instant::now(),
            pairing: Default::default(),
            hosts: Mutex::new(()),
            data: Arc::new(data::DataBook::default()),
            performs: Mutex::new(HashMap::new()),
            perform_waits: PerformWaits::default(),
            next_request: AtomicU64::new(1),
            teams: Mutex::new(crate::tmux_compat::teams::TmuxTeams::default()),
            follows: Mutex::new(HashMap::new()),
            attachments: Mutex::new(HashMap::new()),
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
        Box::new(move |frame: Value| {
            if !alive.load(Ordering::Acquire) {
                return false;
            }
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            match frame.get("type").and_then(Value::as_str) {
                Some("keepalive") => return true,
                Some("end") => {
                    shared.attachments().remove(&client);
                    shared.stop_follow(&client, attach::ATTACH_FOLLOW);
                    return false;
                }
                _ => {}
            }
            let passes = attachment
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .passes(&frame);
            if passes {
                let (kind, payload) = attach::delivered(frame);
                shared.hub.publish(&client, &kind, payload);
            }
            alive.load(Ordering::Acquire)
        })
    }

    fn follows(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Arc<AtomicBool>>> {
        self.follows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start_follow(&self, client_id: &str, method: &str) -> crate::worker_lane::FrameSink {
        let alive = Arc::new(AtomicBool::new(true));
        if let Some(earlier) = self.follows().insert(
            (client_id.to_string(), method.to_string()),
            Arc::clone(&alive),
        ) {
            earlier.store(false, Ordering::Release);
        }
        let hub = Arc::clone(&self.hub);
        let client = client_id.to_string();
        let event = method.to_string();
        Box::new(move |frame: Value| {
            if !alive.load(Ordering::Acquire) {
                return false;
            }
            if frame.get("type").and_then(Value::as_str) == Some("keepalive") {
                return true;
            }
            hub.publish(&client, &event, frame);
            alive.load(Ordering::Acquire)
        })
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
        reveal_pids: bool,
    ) -> Result<Value, ApiError> {
        use paneflow_api::methods::host::{
            ClientDescription, ClientList, ClientListParams, ListedClient,
        };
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
            .hub
            .clients()
            .into_iter()
            .filter(|client| {
                client
                    .card
                    .info
                    .as_ref()
                    .and_then(|info| info.actions.as_ref())
                    .is_some_and(|actions| {
                        actions
                            .iter()
                            .any(|action| performable.contains(&action.as_str()))
                    })
            })
            .filter(|client| {
                asked.kinds.as_ref().is_none_or(|kinds| {
                    client
                        .card
                        .info
                        .as_ref()
                        .and_then(|info| info.kind.as_ref())
                        .is_some_and(|kind| kinds.contains(kind))
                })
            })
            .filter(|client| {
                asked.performs.as_ref().is_none_or(|action| {
                    client
                        .card
                        .info
                        .as_ref()
                        .and_then(|info| info.actions.as_ref())
                        .is_some_and(|actions| actions.contains(action))
                })
            })
            .map(|client| ListedClient {
                client_id: client.client_id,
                info: client.card.info.map(|info| ClientDescription {
                    kind: info.kind,
                    platform: info.platform,
                    name: info.name,
                    version: info.version,
                    label: info.label,
                    actions: info.actions,
                }),
                pid: client.card.pid.filter(|_| reveal_pids),
            })
            .collect();
        Ok(serde_json::json!(ClientList { clients }))
    }

    fn perform(&self, payload: Value) -> Result<Value, ApiError> {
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
        let request = format!(
            "perform-{}",
            self.next_request.fetch_add(1, Ordering::Relaxed)
        );
        let (answer, answered) = sync_channel(1);
        self.performs().insert(
            request.clone(),
            Pending {
                client: asked.client_id.clone(),
                answer,
            },
        );
        let delivery = self.hub.publish(
            &asked.client_id,
            PERFORM_EVENT,
            serde_json::json!({
                "request_id": request,
                "action": asked.action,
                "args": asked.args.unwrap_or(Value::Null),
            }),
        );
        if !matches!(delivery, Delivery::Queued { .. }) {
            self.performs().remove(&request);
            return Err(ApiError::new(
                ErrorCode::ClientUnavailable,
                format!("client {} cannot receive the action now", asked.client_id),
            ));
        }
        let outcome = answered.recv_timeout(wait);
        self.performs().remove(&request);
        match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(reason)) => Err(ApiError::new(ErrorCode::Conflict, reason)),
            Err(_) => Err(ApiError::new(
                ErrorCode::Timeout,
                format!(
                    "client {} did not answer {} within {} ms",
                    asked.client_id,
                    asked.action,
                    wait.as_millis()
                ),
            )),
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
            Some(reason) => Err(reason),
            None => Ok(answered.result.unwrap_or(Value::Null)),
        };
        let delivered = pending.answer.try_send(outcome).is_ok();
        performs.remove(&answered.request_id);
        Ok(serde_json::json!({"delivered": delivered}))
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
            let _ = pending
                .answer
                .try_send(Err(format!("client {client_id} disconnected")));
            false
        });
    }
}

pub(super) struct HostApi {
    host: Arc<SessionHost>,
    shared: Arc<ControlShared>,
    origin: Origin,
    shutdown: Arc<AtomicBool>,
    aliases: Mutex<HashMap<String, Arc<Mutex<ConnectionAliases>>>>,
}

pub(super) fn front_door(host: Arc<SessionHost>, shutdown: Arc<AtomicBool>) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        origin: Origin::Local,
        shutdown,
        aliases: Mutex::new(HashMap::new()),
    })
}

pub(super) fn pane_front_door(host: Arc<SessionHost>, pane: Principal) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        origin: Origin::Pane(pane),
        shutdown: Arc::new(AtomicBool::new(false)),
        aliases: Mutex::new(HashMap::new()),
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
    })
}

fn door(api: HostApi) -> FrontDoor {
    let hub = Arc::clone(&api.shared.hub);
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
    let service = Arc::new(api);
    Api::new(service, hub, control)
        .front_door(FrontDoorLimits::default())
        .get(
            paneflow_api::help::HELP_PATH,
            Arc::new(|_, _| paneflow_wire::http::Page {
                status: 200,
                content_type: "application/json",
                body: serde_json::to_vec(&*HELP).unwrap_or_default(),
            }),
        )
        .get(
            paneflow_api::help::LLMS_PATH,
            Arc::new(|_, _| paneflow_wire::http::Page {
                status: 200,
                content_type: "text/plain; charset=utf-8",
                body: LLMS.as_bytes().to_vec(),
            }),
        )
        .websocket_any_subprotocol(
            paneflow_wire::data::DATA_PATH,
            Arc::new(move |upgrade| {
                paneflow_wire::data::serve(&*provider, upgrade, data);
            }),
        )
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

fn performable_actions(
    host: &SessionHost,
    principal: &Principal,
    params: &Value,
) -> Vec<&'static str> {
    let mut scope = serde_json::json!({});
    if let Some(session) = params.get("scope_session") {
        scope["scope_session"] = session.clone();
    }
    PERFORM_ACTIONS
        .iter()
        .filter(|(action, _)| *action != DISPATCH_ACTION_NAME)
        .filter(|(action, _)| {
            let mut asked = serde_json::json!({"action": action, "args": scope.clone()});
            authorize_perform(host, principal, &Value::Null, &mut asked).is_ok()
        })
        .map(|(action, _)| *action)
        .collect()
}

const DISPATCH_ACTION: &str = "client.dispatch_action";
const DISPATCH_ACTION_NAME: &str = "dispatch_action";

fn confine_to_own_session(principal: &Principal, args: &mut Value) {
    use paneflow_api::authorize::SCOPE_SESSION_ONLY;
    let Some(fields) = args.as_object_mut() else {
        return;
    };
    let workspace_less = matches!(
        principal,
        Principal::Pane {
            workspace: None,
            ..
        }
    );
    if workspace_less && fields.contains_key("scope_session") {
        fields.insert(SCOPE_SESSION_ONLY.to_string(), Value::Bool(true));
    } else {
        fields.remove(SCOPE_SESSION_ONLY);
    }
}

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
    confine_to_own_session(principal, &mut args);
    if let Some(envelope) = closed_gate_refusal(host, principal, performed, &args) {
        return Err(api_error(&envelope));
    }
    if args.get("scope_session").is_some()
        && args.get("scope").and_then(Value::as_str) == Some("all")
    {
        return Err(api_error(&super::refusal_envelope(
            id,
            performed,
            principal,
            paneflow_api::Refusal::ScopeRefused,
        )));
    }
    #[cfg(debug_assertions)]
    if performed == <paneflow_api::methods::debug::ScrollReplay as paneflow_api::Method>::SPEC.name
    {
        refuse_replay_in_wider_sandbox(host, principal, &args)?;
    }
    if let Some(fields) = params.as_object_mut() {
        fields.insert("args".to_string(), args);
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn refuse_replay_in_wider_sandbox(
    host: &SessionHost,
    principal: &Principal,
    args: &Value,
) -> Result<(), ApiError> {
    let Some(surface) = args["surface_id"].as_u64() else {
        return Ok(());
    };
    if host.sandbox_inherited_from(principal).is_none() {
        return Ok(());
    }
    let shown = host.worker_lane().and_then(|lane| {
        host.list(None)
            .into_iter()
            .map(|summary| summary.manifest.session)
            .find(|session| {
                lane.terminal_address(session.as_str())
                    .is_some_and(|(_, shown)| shown == surface)
            })
    });
    let Some(session) = shown else {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            format!("surface {surface} shows no terminal of this server"),
        ));
    };
    host.refuse_write_to_wider_sandbox(principal, &session)
        .map_err(|error| api_error(&error_to_envelope(&Value::Null, error.into())))
}

impl SessionHost {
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
        authorize_perform(self, principal, &Value::Null, &mut params)
            .and_then(|()| self.control_shared().perform(params))
            .map_err(|error| error.message)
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
        paneflow_api::methods::layout::ERR_UNSAVED_CHANGES => {
            Some(paneflow_api::methods::layout::UNSAVED)
        }
        _ => None,
    };
    let code = match legacy {
        paneflow_api::principal::ERR_PRINCIPAL_REFUSED
        | ERR_ENGINE_REQUIRED
        | ERR_PROCESS_UNVERIFIED => ErrorCode::Refused,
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
        | paneflow_api::methods::layout::ERR_UNSAVED_CHANGES => ErrorCode::Conflict,
        ERR_NO_CONTROLLER => ErrorCode::ClientUnavailable,
        crate::worker_lane::ERR_STREAM_ON_CONTROL => ErrorCode::NotSupported,
        crate::worker_lane::ERR_NOT_FOUND | ERR_SURFACE_GONE => ErrorCode::NotFound,
        paneflow_api::methods::layout::ERR_LAYOUT_REFUSED
            if error["data"]["reason"].as_str() == Some("not_found") =>
        {
            ErrorCode::NotFound
        }
        paneflow_api::methods::layout::ERR_LAYOUT_REFUSED => ErrorCode::Refused,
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

pub(crate) const FOLLOWABLE: &[&str] = &[
    "events.follow",
    METHOD_AGENT_FOLLOW,
    METHOD_APPROVAL_FOLLOW,
    "prompt.follow",
];

fn retired_on_control(method: &str) -> ApiError {
    ApiError::new(
        ErrorCode::MethodNotFound,
        format!(
            "{method} is not served on {}: the server assigns every id, so send layout.apply with placeholder ids",
            paneflow_wire::CONTROL_PATH
        ),
    )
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
    tab["panes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|pane| zoomed.is_none() || pane["pane_id"].as_u64() == zoomed)
        .filter_map(|pane| {
            let shown = pane["active_surface_id"].as_u64()?;
            let surface = pane["surfaces"]
                .as_array()?
                .iter()
                .find(|surface| surface["surface_id"].as_u64() == Some(shown))?;
            if surface["kind"].as_str() != Some("terminal") {
                return None;
            }
            Some((shown, surface["session"].as_str()?.to_string()))
        })
        .collect()
}

fn listed_in_help(descriptor: &paneflow_api::Descriptor) -> bool {
    descriptor.is_published()
        && (served_on_control(descriptor) || FOLLOWABLE.contains(&descriptor.name()))
}

fn protocol_value() -> Value {
    let control = ControlLimits::default();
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
            "max_pending_requests": control.max_pending_per_connection,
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
        },
        "call": {
            "path": paneflow_wire::CALL_PATH,
            "body_bytes": control.max_message_bytes,
        },
    })
}

pub(crate) fn help_document() -> Value {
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
    )
}

static HELP: std::sync::LazyLock<Value> = std::sync::LazyLock::new(help_document);

static LLMS: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| paneflow_api::help::llms_txt(&HELP));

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

fn system_answer(
    method: &str,
    params: &Value,
    permissions: crate::control::ControlPermissions,
) -> Option<Result<Value, ApiError>> {
    let catalog = CATALOG.as_ref()?;
    let answer = match method {
        "system.ping" => serde_json::json!({"pong": true}),
        "system.identify" => serde_json::json!({
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": paneflow_wire::CONTROL_SUBPROTOCOL,
        }),
        "system.capabilities" => serde_json::json!({
            "scripting": permissions.scripting,
            "orchestration": permissions.orchestration,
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
    fn call_worker(&self, call: &Call<'_, Caller>) -> Result<Value, ApiError> {
        let method = call.method;
        let Some(lane) = self.host.worker_lane() else {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is served by the Paneflow server, and this host runs no worker"),
            ));
        };
        let caller = LaneCaller {
            client_id: call.client_id,
            principal: &call.principal.principal,
            peer: call.principal.peer.as_deref(),
        };
        lane.call(&caller, method, call.payload.clone())
            .map_err(worker_error)
    }

    fn answer_control(
        &self,
        client_id: &str,
        caller: &Caller,
        permissions: crate::control::ControlPermissions,
        (method, params): (&str, &Value),
    ) -> Result<Value, ApiError> {
        let aliases = self.aliases_of(client_id);
        answer_request(
            &self.host,
            &aliases,
            permissions,
            (&Value::Null, method, params),
            &caller.principal,
            crate::protocol::InputOrigin::of_principal(&caller.principal)
                == crate::protocol::InputOrigin::Typed,
            &caller.client,
        )
        .map_err(|envelope| {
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
        let mut scope = serde_json::json!({});
        let permissions = authorize_request(host, principal, &Value::Null, call.method, &mut scope)
            .map_err(|error| api_error(&error))?;
        if !permissions.scripting {
            return Err(ApiError::new(
                ErrorCode::Refused,
                format!("{} requires scripting access", call.method),
            )
            .with_data(Some(
                serde_json::json!({"reason": paneflow_api::authorize::REASON_GATE_CLOSED}),
            )));
        }
        use crate::worker_lane::BindingRequest;
        use paneflow_api::methods::host::{
            ClientActionParams, ClientKeyParams, ClientKeysParams, KeyResult, MAX_KEYS_PER_CALL,
        };
        let invalid =
            |error: serde_json::Error| ApiError::new(ErrorCode::BadRequest, error.to_string());
        let answered = |result: Result<Value, serde_json::Error>| {
            result.map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
        };
        let lane = host
            .worker_lane()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no keymap"))?;
        let desk = KeyDesk {
            caller: LaneCaller {
                client_id: call.client_id,
                principal,
                peer: call.principal.peer.as_deref(),
            },
            identity: call.principal,
            revision: call.revision,
            scope,
            permissions,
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
                self.run_binding(&desk, outcome, session, params.window_id, false)?;
                answered(serde_json::to_value(KeyResult {
                    handled: true,
                    bound: false,
                    written: false,
                    owner: None,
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
            .ok_or_else(no_matching_surface)?;
        crate::control::authorize_write_scope(
            &self.host,
            desk.caller.principal,
            &desk.scope,
            desk.permissions,
            &session,
        )
        .map_err(|error| api_error(&super::control_error_to_envelope(&Value::Null, error)))?;
        let generation =
            input_generation(&self.host, &session, attachment).ok_or_else(no_matching_surface)?;
        Ok((session, generation))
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
                    surface_id: params.surface_id,
                    attachment: params.attachment.clone(),
                    key: typed.key,
                    option_as_meta: params.option_as_meta,
                    shortcut_only: typed.shortcut_only,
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
        use crate::worker_lane::BindingRequest;
        use paneflow_api::methods::host::KeyResult;
        let host = &*self.host;
        let repeat = matches!(
            params.key.action,
            paneflow_api::client_key::KeyAction::Repeat
        );
        let (session, generation) = self.key_target(
            desk,
            params.workspace_id,
            params.surface_id,
            params.attachment,
        )?;
        let input = crate::client_key::from_wire(params.key)
            .map_err(|error| ApiError::new(ErrorCode::BadRequest, error))?;
        let outcome = match crate::client_key::Chord::from_input(&input) {
            Some(chord) => desk
                .lane
                .handle_binding(
                    &desk.caller,
                    params.workspace_id,
                    params.surface_id,
                    BindingRequest::Key(chord),
                )
                .map_err(worker_error)?,
            None => BindingOutcome::Unbound,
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
                writer: desk.caller.principal,
                session: &session,
                generation: Some(generation),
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
    ) -> Result<(), ApiError> {
        let user = *desk.caller.principal == Principal::Window;
        let publish = |event: &str, mut payload: Value| {
            if let Some(window) = window_id {
                payload["window_id"] = window.into();
            }
            self.shared
                .hub
                .publish(desk.caller.client_id, event, payload)
        };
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
                })
                .map_err(action_failed)?;
            }
            BindingOutcome::Client { action, args } => {
                let payload = serde_json::json!({
                    "action": action,
                    "args": args,
                    "user": user,
                    "repeat": repeat,
                });
                if !matches!(publish("client_action", payload), Delivery::Queued { .. }) {
                    return Err(action_failed(ApiError::new(
                        ErrorCode::ClientUnavailable,
                        "the caller cannot receive this action",
                    )));
                }
            }
            BindingOutcome::Shown { surface } => {
                let _ = publish(
                    "client_shown",
                    serde_json::json!({"surface_id": surface, "user": user}),
                );
            }
            BindingOutcome::Handled => {}
        }
        Ok(())
    }

    fn data_connect(
        &self,
        client_id: &str,
        caller: &Caller,
        payload: Value,
    ) -> Result<Value, ApiError> {
        let principal = &caller.principal;
        let subprotocol = match payload.get("subprotocol") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if paneflow_wire::http::well_formed_subprotocol(text) => {
                Some(text.clone())
            }
            Some(_) => {
                return Err(ApiError::new(
                    ErrorCode::BadRequest,
                    "subprotocol must be a WebSocket subprotocol token such as paneflow.data.terminal.v1",
                ));
            }
        };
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
        let (generation, _, _) = self
            .shared
            .data
            .source_for(&self.host, &session, None, &self.origin, principal)
            .map_err(|error| {
                ApiError::new(
                    ErrorCode::NotFound,
                    format!("surface {session} has no terminal data to offer: {error}"),
                )
            })?;
        let address = self
            .host
            .worker_lane()
            .and_then(|lane| lane.terminal_address(session.as_str()));
        let ticket = self
            .shared
            .data
            .issue(
                session,
                generation,
                subprotocol,
                &self.origin,
                params.get("scope_session").and_then(Value::as_str),
                (principal, client_id, caller.process()),
            )
            .ok_or_else(|| ApiError::new(ErrorCode::Refused, "too many unused data tickets"))?;
        let mut reply = serde_json::json!({"ticket": ticket.encode()});
        if let Some((workspace, _)) = address {
            reply["workspace_id"] = Value::from(workspace);
        }
        Ok(reply)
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
        if method == METHOD_APPROVAL_FOLLOW {
            return self.follow_approvals(call, stream_params);
        }
        let Some(lane) = self.host.worker_lane() else {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is served by the Paneflow server, and this host runs no worker"),
            ));
        };
        let caller = LaneCaller {
            client_id: call.client_id,
            principal: &call.principal.principal,
            peer: call.principal.peer.as_deref(),
        };
        let sink = self.shared.start_follow(call.client_id, method);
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
        let change: Box<dyn FnOnce(&mut attach::Attachment)> = if method == "workspace.attach" {
            let asked: paneflow_api::methods::workspace::WorkspaceIdParams =
                serde_json::from_value(params).map_err(bad)?;
            self.call_worker(&Call {
                client_id: call.client_id,
                principal: call.principal,
                method: "workspace.view",
                payload: serde_json::json!({"workspace_id": asked.workspace_id}),
                revision: call.revision,
            })?;
            Box::new(move |attachment| attachment.add_workspace(asked.workspace_id))
        } else {
            let asked: paneflow_api::methods::workspace::AttachAllParams =
                serde_json::from_value(params).map_err(bad)?;
            Box::new(move |attachment| attachment.add_all(asked.event_scope))
        };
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
            let caller = LaneCaller {
                client_id: call.client_id,
                principal: &call.principal.principal,
                peer: call.principal.peer.as_deref(),
            };
            let sink = self
                .shared
                .attachment_sink(call.client_id, Arc::clone(&attachment));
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
        let answer = attachment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .answer();
        serde_json::to_value(answer)
            .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
    }

    fn bootstrap(
        &self,
        call: &Call<'_, Caller>,
        permissions: crate::control::ControlPermissions,
        params: Value,
    ) -> Result<Value, ApiError> {
        let asked: paneflow_api::methods::workspace::BootstrapParams =
            serde_json::from_value(params).map_err(|error| {
                ApiError::new(
                    ErrorCode::BadRequest,
                    format!("invalid client.bootstrap params: {error}"),
                )
            })?;
        let worker = |method: &str, payload: Value| {
            self.call_worker(&Call {
                client_id: call.client_id,
                principal: call.principal,
                method,
                payload,
                revision: call.revision,
            })
        };
        let status = self.answer_control(
            call.client_id,
            call.principal,
            permissions,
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
        let view = match preferred {
            Some(id) => Some(worker(
                "workspace.view",
                serde_json::json!({"workspace_id": id}),
            )?),
            None => None,
        };
        let mut tickets = Vec::new();
        for (surface_id, session) in view.as_ref().map(visible_terminals).unwrap_or_default() {
            match self.data_connect(
                call.client_id,
                call.principal,
                serde_json::json!({"session": session}),
            ) {
                Ok(issued) => tickets.push(serde_json::json!({
                    "surface_id": surface_id,
                    "session": session,
                    "ticket": issued["ticket"],
                })),
                Err(error) => {
                    log::debug!(
                        "client.bootstrap issued no ticket for {session}: {}",
                        error.message
                    )
                }
            }
        }
        Ok(serde_json::json!({
            "status": status,
            "workspaces": rows,
            "view": view,
            "tickets": tickets,
        }))
    }

    fn follow_approvals(&self, call: &Call<'_, Caller>, params: Value) -> Result<Value, ApiError> {
        let principal = &call.principal.principal;
        let mut params = params;
        authorize_request(
            &self.host,
            principal,
            &Value::Null,
            METHOD_APPROVAL_FOLLOW,
            &mut params,
        )
        .map_err(|envelope| api_error(&envelope))?;
        if *principal != Principal::Window {
            return Err(ApiError::new(
                ErrorCode::Refused,
                format!(
                    "{METHOD_APPROVAL_FOLLOW} belongs to the Paneflow window: only the window sees write approvals"
                ),
            ));
        }
        let mut sink = self
            .shared
            .start_follow(call.client_id, METHOD_APPROVAL_FOLLOW);
        let host = Arc::clone(&self.host);
        let shutdown = Arc::clone(&self.shutdown);
        let watch = host.write_approvals().watch();
        let header = host.write_approvals().snapshot(Instant::now());
        let spawned = std::thread::Builder::new()
            .name("paneflow-follow-approvals".into())
            .spawn(move || {
                let approvals = host.write_approvals();
                loop {
                    if shutdown.load(Ordering::Acquire) {
                        sink(serde_json::json!({"type": "end", "reason": "the Paneflow server is stopping"}));
                        break;
                    }
                    let wait = approvals
                        .next_expiry(Instant::now())
                        .map_or(FOLLOW_LIVENESS, |due| due.min(FOLLOW_LIVENESS))
                        .max(Duration::from_millis(10));
                    let alive = match watch.frames.recv_timeout(wait) {
                        Ok(frame) => sink(frame),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            approvals.expire(Instant::now());
                            sink(serde_json::json!({"type": "keepalive"}))
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => false,
                    };
                    if !alive {
                        break;
                    }
                }
                approvals.unwatch(watch.id);
            });
        if let Err(error) = spawned {
            self.shared
                .stop_follow(call.client_id, METHOD_APPROVAL_FOLLOW);
            return Err(ApiError::new(
                ErrorCode::Internal,
                format!("the approval follow could not start: {error}"),
            ));
        }
        Ok(header)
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

impl Service for HostApi {
    type Principal = Caller;

    fn admit(&self, peer: &Peer, client: Option<&ClientInfo>) -> Caller {
        let started = Instant::now();
        let name = client
            .and_then(|client| client.name.clone())
            .unwrap_or_else(|| ONE_SHOT_CLIENT.to_string());
        let app = client.and_then(|client| client.kind.as_deref()) == Some(APP_KIND);
        if let Origin::Remote(access) = &self.origin {
            return Caller {
                principal: access.principal(app),
                client: name,
                peer: None,
                _control: Some(access.register(peer)),
                doubt: None,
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
            principal,
            _control: cfg!(test).then(|| Arc::new(peer.clone())),
            client: name,
            peer: match read {
                PeerRead::Identified(identity) => Some(Arc::new(identity)),
                PeerRead::Unverified { .. } => None,
            },
        }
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
        self.answer(call).map_err(|error| caller.explain(error))
    }

    fn client_dropped(&self, client_id: &str) {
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
        if let Some(lane) = self.host.worker_lane() {
            lane.client_ended(client_id);
        }
        self.aliases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(client_id);
    }
}

impl HostApi {
    fn answer(&self, mut call: Call<'_, Caller>) -> Result<Value, ApiError> {
        if !self.origin.active() {
            return Err(ApiError::new(ErrorCode::Refused, "access revoked"));
        }
        let host = &*self.host;
        call.principal = call.principal.without_doubt(host);
        let principal = &call.principal.principal;
        let method = call.method;
        let id = Value::Null;
        if method == METHOD_WHOAMI {
            return Ok(principal.whoami_value());
        }
        if matches!(method, "layout.lease_ids" | "layout.adopt") {
            return Err(retired_on_control(method));
        }
        if let Some(descriptor) = CATALOG.as_ref().and_then(|catalog| catalog.get(method))
            && descriptor.spec.owner == Owner::Worker
        {
            return self.call_worker(&call);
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
            return self.data_connect(call.client_id, call.principal, call.payload);
        }
        let mut params = std::mem::take(&mut call.payload);
        if matches!(method, "surface.own" | "terminal.resize" | "session.resize") {
            return self.size_control(&call, params);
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
        let permissions = authorize_request(host, principal, &id, method, &mut params)
            .map_err(|envelope| api_error(&envelope))?;
        if method == "surface.event" {
            if !permissions.scripting {
                return Err(api_error(&super::refusal_envelope(
                    &id,
                    method,
                    principal,
                    paneflow_api::Refusal::GateClosed {
                        refusal: "surface.event disabled; enable scripting to use",
                    },
                )));
            }
            let mut scope = serde_json::json!({});
            if let Some(session) = params.get("scope_session") {
                scope["scope_session"] = session.clone();
            }
            let asked: paneflow_api::methods::surface::EventParams = serde_json::from_value(params)
                .map_err(|error| ApiError::new(ErrorCode::BadRequest, error.to_string()))?;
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
            let session = host
                .worker_lane()
                .and_then(|lane| lane.surface_session(asked.workspace_id, asked.surface_id))
                .ok_or_else(missing)?;
            crate::control::authorize_write_scope(host, principal, &scope, permissions, &session)
                .map_err(|error| api_error(&super::control_error_to_envelope(&id, error)))?;
            let origin = crate::protocol::InputOrigin::of_principal(principal);
            let generation =
                input_generation(host, &session, asked.attachment).ok_or_else(missing)?;
            if let crate::surface_event::Event::Pointer { grid, .. } = &mut event {
                *grid = self.pointer_grid(call.client_id, &session, generation);
            }
            let target = WriteTarget {
                writer: principal,
                session: &session,
                generation: Some(generation),
            };
            let count = host
                .surface_event(target, event, origin)
                .map_err(|error| match error {
                    crate::HostError::SessionNotFound(_)
                    | crate::HostError::SessionNotLive(_)
                    | crate::HostError::Runtime(crate::runtime::RuntimeError::NotLive) => missing(),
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
            return Ok(serde_json::json!({"sent": count != 0}));
        }
        if method == METHOD_TRUST_FOLDER {
            if !matches!(self.origin, Origin::Local) || *principal != Principal::Window {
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
        let local_owner = matches!(self.origin, Origin::Local) && principal.is_outside_every_pane();
        if method.starts_with("server.pairing.") {
            if !local_owner {
                return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
            }
            if method == "server.pairing.list" {
                return Ok(serde_json::json!(crate::pairing::Service::devices(
                    host.home()
                )?));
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
                    .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a device ID."))?;
                self.shared
                    .pairing
                    .decide(host.home(), method, &asked.device_id)?;
                return Ok(serde_json::json!(asked));
            }
            let asked: paneflow_api::methods::host::PairingOpenParams =
                serde_json::from_value(params)
                    .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a server name."))?;
            let link = self.shared.pairing.open(
                host.home(),
                &asked.name,
                Some((Arc::downgrade(&self.host), self.shutdown.clone())),
            )?;
            return Ok(serde_json::json!({"link":link}));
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
            return Ok(serde_json::json!(
                paneflow_api::methods::host::ServerStatusResult {
                    pairing: local_owner.then(|| self.shared.pairing.pending()).flatten(),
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
                }
            ));
        }
        if matches!(method, "hosts.list" | "hosts.put" | "hosts.remove") {
            return self.shared.hosts(host.home(), method, params, local_owner);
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
                self.shared.attachments().remove(call.client_id);
                self.update_claims(call.client_id, "detach");
            }
            return Ok(serde_json::json!({"followed": followed}));
        }
        if let Some(answer) = system_answer(method, &params, permissions) {
            return answer;
        }
        if method == "workspace.attach" || method == "workspace.attach_all" {
            return self.workspace_attach(&call, method, params);
        }
        if method == "client.bootstrap" {
            return self.bootstrap(&call, permissions, params);
        }
        if method == METHOD_CLIENT_LIST {
            let performable = performable_actions(host, principal, &params);
            return self.shared.list_clients(params, &performable, local_owner);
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
            return self.shared.perform(params);
        }
        if method == METHOD_CLIENT_REPLY {
            return self.shared.reply(call.client_id, params);
        }
        if method == tmux::METHOD_TMUX_COMPAT {
            return self.tmux_compat(call.client_id, call.principal, &params);
        }
        if SERVER_WORKSPACE_READS.contains(&method) && self.host.worker_lane().is_some() {
            return self.call_worker(&Call {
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
            if let Some(envelope) = closed_gate_refusal(host, principal, method, &params) {
                return Err(api_error(&envelope));
            }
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
            METHOD_APPROVAL_DECIDE if *principal != Principal::Window => error_envelope(
                &id,
                ERR_ENGINE_REQUIRED,
                format!(
                    "{method} belongs to the Paneflow window: only a client that attaches a terminal engine sees or decides write approvals"
                ),
                None,
            ),
            METHOD_APPROVAL_DECIDE => {
                match decide_approval(host, &call.principal.client, &params) {
                    Ok(result) => result_envelope(&id, result),
                    Err(message) => error_envelope(&id, ERR_INVALID_PARAMS, message, None),
                }
            }
            _ => Value::Null,
        };
        if !envelope.is_null() {
            return match envelope.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(api_error(&envelope)),
            };
        }
        let result = self.answer_control(
            call.client_id,
            call.principal,
            permissions,
            (method, &params),
        );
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
    use super::super::tests::{DECISION_TABLE, granted, table_principal, test_endpoint};
    use super::*;

    const AUTHORIZATION_REASONS: &[&str] = &[
        "principal_refused",
        "unverified_caller",
        "gate_closed",
        "scope_refused",
        "source_mismatch",
        "grants_unsynced",
    ];

    const STRICTER_THAN_THE_TABLE: &[(&str, &str)] =
        &[("session.create", "pane"), ("session.create", "external")];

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
        };
        let pane = Caller {
            principal: table_principal("pane").expect("a pane principal"),
            client: "perform-test".to_string(),
            peer: None,
            _control: None,
            doubt: None,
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
            })
        };
        host.override_permissions(granted(false, false));
        assert_eq!(decided(&perform("scroll_replay")), "refused:gate_closed");
        let counters = perform("counters").expect_err("no such client");
        assert_eq!(counters.code, ErrorCode::NotFound, "{counters:?}");
        host.override_permissions(granted(true, true));
        let replay = perform("scroll_replay").expect_err("no such client");
        assert_eq!(replay.code, ErrorCode::NotFound, "{replay:?}");
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn client_perform_refuses_scope_all_to_a_pane_without_orchestration() {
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
        };
        let pane = Caller {
            principal: table_principal("pane").expect("a pane principal"),
            client: "perform-scope".to_string(),
            peer: None,
            _control: None,
            doubt: None,
        };
        let replay_everywhere = || {
            api.call(Call {
                client_id: "perform-scope",
                principal: &pane,
                method: "client.perform",
                payload: serde_json::json!({
                    "client_id": "no-such-client",
                    "action": "scroll_replay",
                    "args": {"surface_id": 3, "scope": "all"},
                }),
                revision: 1,
            })
        };
        host.override_permissions(granted(true, false));
        assert_eq!(
            decided(&replay_everywhere()),
            "refused:scope_refused",
            "the window runs a performed action with its own open gates"
        );
        host.override_permissions(granted(true, true));
        let reached = replay_everywhere().expect_err("no such client");
        assert_eq!(reached.code, ErrorCode::NotFound, "{reached:?}");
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
        for (column, open) in [(3, false), (4, true)] {
            host.override_permissions(granted(open, open));
            for fields in &rows {
                let (method, kind) = (fields[0], fields[2]);
                if method == "host.shutdown" && !open {
                    continue;
                }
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
                    _control: None,
                    doubt: None,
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
                });
                let expected = if !open && STRICTER_THAN_THE_TABLE.contains(&(method, kind)) {
                    "refused:gate_closed"
                } else if fields[column].starts_with("allowed") {
                    "allowed"
                } else {
                    fields[column]
                };
                assert_eq!(
                    decided(&answer),
                    expected,
                    "{method} as {kind} with every gate {}: {answer:?}",
                    if open { "open" } else { "closed" }
                );
                checked += 1;
            }
        }
        assert!(checked >= 2 * 4 * 2, "{checked}");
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
        }
    }

    fn list_as(api: &HostApi, principal: Principal, payload: Value) -> Result<Value, ApiError> {
        let caller = Caller {
            principal,
            client: "client-list".to_string(),
            peer: None,
            _control: None,
            doubt: None,
        };
        api.call(Call {
            client_id: "client-list",
            principal: &caller,
            method: "client.list",
            payload,
            revision: 1,
        })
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
            _control: None,
            doubt: None,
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
                serde_json::json!({"recorded": true})
            );
        });
    }

    #[test]
    fn client_list_names_only_the_clients_the_caller_may_perform_on_in_connection_order() {
        let mut listing = Listing::start();
        let mut lister = opened_control(listing.server.as_ref().unwrap().endpoint(), "cli", &[]);
        listing.host.override_permissions(granted(true, true));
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
            let seen = listing.sees(Origin::Local, Principal::External);
            if !seen.contains(&counting_id) {
                assert_eq!(
                    seen,
                    listing.ids(&[&listing.replaying, &listing.counting]),
                    "a new connection is listed after the ones opened before it"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < left_by,
                "a closed client stays listed: {seen:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn each_principal_learns_only_the_clients_it_may_perform_on() {
        let listing = Listing::start();
        let pane = || table_principal("pane").expect("a pane principal");
        let both = listing.ids(&[&listing.counting, &listing.replaying]);
        let counting_only = listing.ids(&[&listing.counting]);
        let silent = listing.silent.client_id().to_string();
        listing.host.override_permissions(granted(false, false));
        assert_eq!(listing.sees(Origin::Local, Principal::Window), both);
        assert_eq!(
            listing.sees(Origin::Local, Principal::External),
            counting_only,
            "a closed scripting gate hides the client that only replays scroll"
        );
        assert_eq!(
            listing.sees(Origin::Pane(pane()), pane()),
            counting_only,
            "the pane lane sees only what its gates let it perform"
        );
        listing.host.override_permissions(granted(true, true));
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
    fn a_pane_surface_read_perform_carries_its_own_scope_and_never_all() {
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
            _control: None,
            doubt: None,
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
            })
        };
        listing.host.override_permissions(granted(false, false));
        let forged = read(serde_json::json!({"surface_id": 3, "scope_session": "s-forged"}))
            .expect_err("the window never answers");
        assert_eq!(forged.code, ErrorCode::Timeout, "{forged:?}");
        let delivered = window.event().expect("the window receives the read");
        let performed = &delivered["payload"]["payload"];
        assert_eq!(performed["action"], "surface_read", "{delivered}");
        assert_eq!(
            performed["args"]["scope_session"], "s-caller",
            "a pane reads only inside its own scope: {delivered}"
        );
        assert_eq!(performed["args"]["surface_id"], 3, "{delivered}");
        let everywhere = read(serde_json::json!({"surface_id": 3, "scope": "all"}));
        assert_eq!(
            decided(&everywhere),
            "refused:scope_refused",
            "{everywhere:?}"
        );
        window.set_timeout(Duration::from_millis(300));
        assert!(
            window.event().is_err(),
            "a refused read never reaches the window"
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
        };
        let window = Caller {
            principal: Principal::Window,
            client: "perform-waits".to_string(),
            peer: None,
            _control: None,
            doubt: None,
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
