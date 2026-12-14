mod data;
mod tmux;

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
    ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN, METHOD_AGENT_EVENT,
    METHOD_AGENT_FOLLOW, METHOD_APPROVAL_DECIDE, METHOD_APPROVAL_FOLLOW, METHOD_HOST_GRANTS_SET,
    METHOD_PEER_CLASSIFY, METHOD_RESUME_ATTEMPT, METHOD_WHOAMI, SessionHost, agent_event_envelope,
    answer_request, authorize_request, classify_for, classify_read, closed_gate_refusal,
    decide_approval, error_envelope, error_to_envelope, grants_set_envelope, handshake,
    refuse_resume_from_outside, result_envelope, resume_attempt, shutdown_envelope, stop_serving,
};
use crate::protocol::ClientHello;
use crate::worker_lane::LaneCaller;

const ONE_SHOT_CLIENT: &str = "paneflow-call";
const METHOD_CLIENT_PERFORM: &str = "client.perform";
const SERVER_NAME: &str = "Paneflow server";
const METHOD_CLIENT_REPLY: &str = "client.reply";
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
    peer: Option<paneflow_peer::PeerIdentity>,
}

struct Pending {
    client: String,
    answer: SyncSender<Result<Value, String>>,
}

pub(crate) struct ControlShared {
    hub: Arc<Hub>,
    data: Arc<data::DataBook>,
    performs: Mutex<HashMap<String, Pending>>,
    next_request: AtomicU64,
    teams: Mutex<crate::tmux_compat::teams::TmuxTeams>,
}

impl ControlShared {
    pub(crate) fn new() -> Self {
        Self {
            hub: Hub::new(History::shipped()),
            data: Arc::new(data::DataBook::default()),
            performs: Mutex::new(HashMap::new()),
            next_request: AtomicU64::new(1),
            teams: Mutex::new(crate::tmux_compat::teams::TmuxTeams::default()),
        }
    }

    fn teams(&self) -> std::sync::MutexGuard<'_, crate::tmux_compat::teams::TmuxTeams> {
        self.teams.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn performs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.performs.lock().unwrap_or_else(PoisonError::into_inner)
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
        let wait = Duration::from_millis(
            asked
                .timeout_ms
                .unwrap_or(PERFORM_DEFAULT_TIMEOUT_MS)
                .min(PERFORM_MAX_TIMEOUT_MS),
        );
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
    pane: Option<Principal>,
    shutdown: Arc<AtomicBool>,
    aliases: Mutex<HashMap<String, Arc<Mutex<ConnectionAliases>>>>,
}

pub(super) fn front_door(host: Arc<SessionHost>, shutdown: Arc<AtomicBool>) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        pane: None,
        shutdown,
        aliases: Mutex::new(HashMap::new()),
    })
}

pub(super) fn pane_front_door(host: Arc<SessionHost>, pane: Principal) -> FrontDoor {
    door(HostApi {
        shared: host.control_shared(),
        host,
        pane: Some(pane),
        shutdown: Arc::new(AtomicBool::new(false)),
        aliases: Mutex::new(HashMap::new()),
    })
}

fn door(api: HostApi) -> FrontDoor {
    let hub = Arc::clone(&api.shared.hub);
    let provider = Arc::new(data::HostData {
        host: Arc::clone(&api.host),
        book: Arc::clone(&api.shared.data),
        user: data::LOCAL_USER.to_string(),
        shutdown: Arc::clone(&api.shutdown),
    });
    let service = Arc::new(api);
    Api::new(service, hub, ControlLimits::default())
        .front_door(FrontDoorLimits::default())
        .websocket_any_subprotocol(
            paneflow_wire::data::DATA_PATH,
            Arc::new(move |upgrade| {
                paneflow_wire::data::serve(
                    &*provider,
                    upgrade,
                    paneflow_wire::data::DataLimits::default(),
                );
            }),
        )
}

#[cfg(windows)]
fn read_peer(peer: &Peer) -> PeerRead {
    paneflow_peer::read_pipe_peer(peer.pipe_handle())
}

#[cfg(unix)]
fn read_peer(peer: &Peer) -> PeerRead {
    paneflow_peer::read_unix_peer(peer.socket_fd())
}

fn performed_method(action: &str) -> Option<&'static str> {
    PERFORM_ACTIONS
        .iter()
        .find(|(known, _)| *known == action)
        .map(|(_, method)| *method)
}

fn api_error(envelope: &Value) -> ApiError {
    let error = &envelope["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or("the host refused the call")
        .to_string();
    let code = match error["code"].as_i64().unwrap_or_default() {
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
        | ERR_OUTPUT_EVICTED => ErrorCode::Conflict,
        ERR_NO_CONTROLLER => ErrorCode::ClientUnavailable,
        crate::worker_lane::ERR_STREAM_ON_CONTROL => ErrorCode::NotSupported,
        crate::worker_lane::ERR_NOT_FOUND => ErrorCode::NotFound,
        ERR_CHECKPOINT_TOO_LARGE | ERR_FRAME_TOO_LARGE => ErrorCode::TooLarge,
        ERR_DEADLINE => ErrorCode::Timeout,
        _ => ErrorCode::Internal,
    };
    ApiError::new(code, message).with_data(error.get("data").cloned())
}

const SERVER_SYSTEM_METHODS: &[&str] = &[
    "system.ping",
    "system.identify",
    "system.capabilities",
    "system.describe",
    METHOD_WHOAMI,
];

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
            peer: call.principal.peer.as_ref(),
        };
        lane.call(&caller, method, call.payload.clone())
            .map_err(|error| {
                api_error(&serde_json::json!({
                    "error": {"code": error.code, "message": error.message, "data": error.data}
                }))
            })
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
            false,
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

    fn data_connect(
        &self,
        client_id: &str,
        principal: &Principal,
        payload: Value,
    ) -> Result<Value, ApiError> {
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
        let (generation, _, _) = self.host.data_source(&session, None).map_err(|error| {
            ApiError::new(
                ErrorCode::NotFound,
                format!("surface {session} has no terminal data to offer: {error}"),
            )
        })?;
        let ticket = self
            .shared
            .data
            .issue(session, generation, subprotocol, data::LOCAL_USER);
        Ok(serde_json::json!({"ticket": ticket.encode()}))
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
        let claim = if client.and_then(|client| client.kind.as_deref()) == Some(APP_KIND) {
            crate::peer::WINDOW_CLIENT_PREFIX
        } else {
            CONTROL_CLAIM
        };
        let read = read_peer(peer);
        let principal = match &self.pane {
            Some(pane) => pane.clone(),
            None => classify_read(&self.host, &read, &ClientHello::control(claim), started),
        };
        Caller {
            principal,
            client: name,
            peer: match read {
                PeerRead::Identified(identity) => Some(identity),
                PeerRead::Unverified { .. } => None,
            },
        }
    }

    fn caller_key(&self, caller: &Caller) -> String {
        caller.principal.whoami_value().to_string()
    }

    fn ordered(&self, method: &str) -> bool {
        CATALOG
            .as_ref()
            .and_then(|catalog| catalog.get(method))
            .is_some_and(|descriptor| descriptor.is_ordered())
    }

    fn call(&self, call: Call<'_, Caller>) -> Result<Value, ApiError> {
        let host = &*self.host;
        let principal = &call.principal.principal;
        let method = call.method;
        let id = Value::Null;
        if method == METHOD_WHOAMI {
            return Ok(principal.whoami_value());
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
        if method == METHOD_DATA_CONNECT {
            return self.data_connect(call.client_id, principal, call.payload);
        }
        let mut params = call.payload;
        let permissions = authorize_request(host, principal, &id, method, &mut params)
            .map_err(|envelope| api_error(&envelope))?;
        if let Some(answer) = system_answer(method, &params, permissions) {
            return answer;
        }
        if method == METHOD_CLIENT_PERFORM {
            let mut params = params;
            if let Some(performed) = params["action"].as_str().and_then(performed_method) {
                let mut args = match params.get("args") {
                    Some(args @ Value::Object(_)) => args.clone(),
                    _ => serde_json::json!({}),
                };
                authorize_request(host, principal, &id, performed, &mut args)
                    .map_err(|envelope| api_error(&envelope))?;
                if let Some(envelope) = closed_gate_refusal(host, principal, performed, &args) {
                    return Err(api_error(&envelope));
                }
                if let Some(fields) = params.as_object_mut() {
                    fields.insert("args".to_string(), args);
                }
            }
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
        if let Some(envelope) = refuse_resume_from_outside(&id, method, principal, &params) {
            return Err(api_error(&envelope));
        }
        if method == "session.create" {
            host.confine_spawn(principal, &mut params);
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
            METHOD_HOST_GRANTS_SET => grants_set_envelope(host, &id, &params),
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
        self.answer_control(
            call.client_id,
            call.principal,
            permissions,
            (method, &params),
        )
    }

    fn client_ended(&self, client_id: &str) {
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
    fn client_perform_is_authorized_as_the_method_its_action_stands_for() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(home.path(), &test_endpoint(home.path())).unwrap();
        let api = HostApi {
            shared: host.control_shared(),
            host: Arc::clone(&host),
            pane: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
        };
        let pane = Caller {
            principal: table_principal("pane").expect("a pane principal"),
            client: "perform-test".to_string(),
            peer: None,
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
    fn every_host_case_of_the_decision_table_decides_the_same_on_api_control() {
        decide_every_case_owned_by("host");
    }

    #[test]
    fn every_window_case_of_the_decision_table_decides_the_same_on_api_control() {
        decide_every_case_owned_by("window");
    }

    fn decide_every_case_owned_by(owner: &str) {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(home.path(), &test_endpoint(home.path())).unwrap();
        let api = HostApi {
            shared: host.control_shared(),
            host: Arc::clone(&host),
            pane: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            aliases: Mutex::new(HashMap::new()),
        };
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
                    principal: table_principal(kind).expect("a known principal"),
                    client: "decision-table".to_string(),
                    peer: None,
                };
                let answer = api.call(Call {
                    client_id: "decision-table",
                    principal: &caller,
                    method,
                    payload: serde_json::json!({"scope_session": "s-claimed"}),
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
        let _ = host.request_shutdown(true);
    }
}
