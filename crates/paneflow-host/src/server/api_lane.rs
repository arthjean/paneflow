use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use paneflow_api::Principal;
use paneflow_api::history::History;
use paneflow_peer::PeerRead;
use paneflow_wire::{
    Api, ApiError, Call, ClientInfo, ControlLimits, ErrorCode, FrontDoor, FrontDoorLimits, Hub,
    Peer, Service,
};
use serde_json::Value;

use super::{
    CATALOG, ConnectionAliases, ERR_BUSY, ERR_CHECKPOINT_TOO_LARGE, ERR_DEADLINE,
    ERR_ENGINE_REQUIRED, ERR_FRAME_TOO_LARGE, ERR_GENERATION_MISMATCH, ERR_INVALID_PARAMS,
    ERR_INVALID_REQUEST, ERR_LAUNCH_PENDING, ERR_METHOD_NOT_FOUND, ERR_NO_CONTROLLER,
    ERR_OUTPUT_EVICTED, ERR_OWNERSHIP_UNRESOLVED, ERR_PROCESS_UNVERIFIED, ERR_SESSION_LIVE,
    ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN, METHOD_AGENT_EVENT,
    METHOD_AGENT_FOLLOW, METHOD_APPROVAL_DECIDE, METHOD_APPROVAL_FOLLOW, METHOD_HOST_GRANTS_SET,
    METHOD_PEER_CLASSIFY, METHOD_RESUME_ATTEMPT, METHOD_WHOAMI, SessionHost, answer_request,
    authorize_request, classify_for, classify_read, refuse_resume_from_outside,
};
use crate::protocol::ClientHello;

const ONE_SHOT_CLIENT: &str = "paneflow-call";

const LINE_PROTOCOL_ONLY: &[&str] = &[
    "host.hello",
    "host.shutdown",
    "session.attach",
    "session.output",
    METHOD_APPROVAL_FOLLOW,
    METHOD_APPROVAL_DECIDE,
    METHOD_AGENT_FOLLOW,
    METHOD_AGENT_EVENT,
    METHOD_RESUME_ATTEMPT,
    METHOD_HOST_GRANTS_SET,
];

pub(super) struct Caller {
    principal: Principal,
    client: String,
}

pub(super) struct HostApi {
    host: Arc<SessionHost>,
    aliases: Mutex<HashMap<String, Arc<Mutex<ConnectionAliases>>>>,
}

pub(super) fn front_door(host: Arc<SessionHost>) -> FrontDoor {
    let service = Arc::new(HostApi {
        host,
        aliases: Mutex::new(HashMap::new()),
    });
    Api::new(
        service,
        Hub::new(History::shipped()),
        ControlLimits::default(),
    )
    .front_door(FrontDoorLimits::default())
}

#[cfg(windows)]
fn read_peer(peer: &Peer) -> PeerRead {
    paneflow_peer::read_pipe_peer(peer.pipe_handle())
}

#[cfg(unix)]
fn read_peer(peer: &Peer) -> PeerRead {
    paneflow_peer::read_unix_peer(peer.socket_fd())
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
        ERR_CHECKPOINT_TOO_LARGE | ERR_FRAME_TOO_LARGE => ErrorCode::TooLarge,
        ERR_DEADLINE => ErrorCode::Timeout,
        _ => ErrorCode::Internal,
    };
    ApiError::new(code, message)
}

impl HostApi {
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
        let principal = classify_read(
            &self.host,
            &read_peer(peer),
            &ClientHello::control(name.clone()),
            started,
        );
        Caller {
            principal,
            client: name,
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
        if LINE_PROTOCOL_ONLY.contains(&method) {
            return Err(ApiError::new(
                ErrorCode::NotSupported,
                format!("{method} is served on the host's line protocol only for now"),
            ));
        }
        if method == METHOD_PEER_CLASSIFY {
            let envelope = classify_for(host, principal, &id, &call.payload);
            return match envelope.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(api_error(&envelope)),
            };
        }
        let mut params = call.payload;
        let permissions = authorize_request(host, principal, &id, method, &mut params)
            .map_err(|envelope| api_error(&envelope))?;
        if let Some(envelope) = refuse_resume_from_outside(&id, method, principal, &params) {
            return Err(api_error(&envelope));
        }
        if method == "session.create" {
            host.confine_spawn(principal, &mut params);
        }
        let aliases = self.aliases_of(call.client_id);
        answer_request(
            host,
            &aliases,
            permissions,
            (&id, method, &params),
            false,
            &call.principal.client,
        )
        .map_err(|envelope| api_error(&envelope))
    }

    fn client_ended(&self, client_id: &str) {
        self.aliases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(client_id);
    }
}
