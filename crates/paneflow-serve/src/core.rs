use std::sync::Arc;

use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, HostClientError, SessionHost};
use serde_json::Value;

const CLIENT_NAME: &str = "paneflow-serve";

#[derive(Clone)]
pub struct Core(Arc<SessionHost>);

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Core")
    }
}

impl Core {
    pub fn new(host: Arc<SessionHost>) -> Self {
        Self(host)
    }

    pub fn host(&self) -> &Arc<SessionHost> {
        &self.0
    }

    pub fn connect(&self, hello: &ClientHello) -> Result<HostClient, HostClientError> {
        HostClient::in_process(Arc::clone(&self.0), hello)
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, HostClientError> {
        self.connect(&ClientHello::control(CLIENT_NAME))?
            .call(method, params)
    }
}

pub(crate) fn wire_text(error: &HostClientError) -> String {
    match error {
        HostClientError::Rpc { code, message, .. } => format!("paneflow error {code}: {message}"),
        other => other.to_string(),
    }
}
