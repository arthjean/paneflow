use std::sync::{Arc, Mutex};

use paneflow_api::{Gates, Principal};
use serde_json::{Value, json};

use super::{
    ConnectionAliases, ERR_INCOMPATIBLE, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    METHOD_AGENT_FOLLOW, METHOD_APPROVAL_DECIDE, METHOD_APPROVAL_FOLLOW, METHOD_HOST_GRANTS_SET,
    METHOD_PEER_CLASSIFY, SessionHost, answer_request, classify_for, error_envelope, handshake,
    result_envelope,
};

const STREAMED: &[&str] = &[
    "session.attach",
    "session.output",
    METHOD_AGENT_FOLLOW,
    METHOD_APPROVAL_FOLLOW,
    METHOD_APPROVAL_DECIDE,
];

pub(crate) struct InProcess {
    host: Arc<SessionHost>,
    aliases: Mutex<ConnectionAliases>,
    client: String,
    typed_input: bool,
}

impl InProcess {
    pub(crate) fn new(host: Arc<SessionHost>) -> Self {
        Self {
            host,
            aliases: Mutex::new(ConnectionAliases::default()),
            client: String::new(),
            typed_input: false,
        }
    }

    pub(crate) fn call(&mut self, method: &str, params: Value) -> Value {
        let id = Value::Null;
        if method == "host.hello" {
            return match handshake(&self.host, &params) {
                Ok((identity, hello)) => {
                    self.typed_input = hello.attaches();
                    self.client = hello.client;
                    result_envelope(&id, identity)
                }
                Err(message) => error_envelope(&id, ERR_INCOMPATIBLE, message, None),
            };
        }
        if method == "host.shutdown" {
            return error_envelope(
                &id,
                ERR_INVALID_REQUEST,
                "a caller inside the Paneflow server never stops it".to_string(),
                None,
            );
        }
        if STREAMED.contains(&method) {
            return error_envelope(
                &id,
                ERR_INVALID_REQUEST,
                format!(
                    "{method} is a stream; a caller inside the server follows the host directly"
                ),
                None,
            );
        }
        if method == METHOD_PEER_CLASSIFY {
            return classify_for(&self.host, &Principal::Worker, &id, &params);
        }
        if method == METHOD_HOST_GRANTS_SET {
            return match serde_json::from_value::<paneflow_api::grants::GrantSet>(params) {
                Ok(set) => {
                    let revision = set.revision;
                    let installed = self.host.pane_grants().install(set);
                    result_envelope(&id, json!({"revision": revision, "installed": installed}))
                }
                Err(error) => error_envelope(
                    &id,
                    ERR_INVALID_PARAMS,
                    format!("invalid grant set: {error}"),
                    None,
                ),
            };
        }
        let permissions = self.host.permissions_for(Gates::OPEN);
        match answer_request(
            &self.host,
            &self.aliases,
            permissions,
            (&id, method, &params),
            self.typed_input,
            &self.client,
        ) {
            Ok(result) => result_envelope(&id, result),
            Err(envelope) => envelope,
        }
    }
}
