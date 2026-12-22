use std::sync::{Arc, Mutex};

use paneflow_api::{Gates, Principal};
use serde_json::Value;

use super::{
    ConnectionAliases, ERR_INCOMPATIBLE, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    METHOD_AGENT_FOLLOW, METHOD_APPROVAL_DECIDE, METHOD_APPROVAL_FOLLOW, METHOD_PEER_CLASSIFY,
    METHOD_TRUST_FOLDER, SessionHost, answer_request, classify_for, error_envelope, handshake,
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

    pub(crate) fn call(&mut self, method: &str, mut params: Value) -> Value {
        let id = Value::Null;
        if let Err(error) = paneflow_api::params::require_object(&mut params) {
            return error_envelope(&id, ERR_INVALID_PARAMS, format!("{method}: {error}"), None);
        }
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
        if method == METHOD_TRUST_FOLDER {
            return error_envelope(
                &id,
                ERR_INVALID_REQUEST,
                "only the user, in the Paneflow window, trusts a folder".to_string(),
                None,
            );
        }
        if method == METHOD_PEER_CLASSIFY {
            return classify_for(&self.host, &Principal::Worker, &id, &params);
        }
        let permissions = self.host.permissions_for(Gates::OPEN);
        match answer_request(
            &self.host,
            &self.aliases,
            permissions,
            (&id, method, &params),
            &Principal::Worker,
            self.typed_input,
            &self.client,
        ) {
            Ok(result) => result_envelope(&id, result),
            Err(envelope) => envelope,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_caller_inside_the_server_names_its_fields_or_sends_nothing() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            &paneflow_home::host_endpoint_path(home.path()),
            crate::HostTimings::default(),
        )
        .unwrap();
        let mut caller = InProcess::new(Arc::clone(&host));

        let positional = json!([null, null, home.path(), "sh", [], {}, 80, 24, "by position"]);
        for (method, params) in [
            ("session.create", positional),
            ("session.list", json!("text")),
            ("host.hello", json!([])),
        ] {
            let refused = caller.call(method, params);
            assert_eq!(refused["error"]["code"], ERR_INVALID_PARAMS, "{refused}");
            let message = refused["error"]["message"].as_str().unwrap();
            assert!(message.contains("params must be an object"), "{refused}");
        }

        for params in [Value::Null, json!({})] {
            let listed = caller.call("session.list", params);
            assert_eq!(listed["result"]["sessions"], json!([]), "{listed}");
        }
        host.request_shutdown(true).unwrap();
    }
}
