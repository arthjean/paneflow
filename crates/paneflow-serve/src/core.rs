use std::sync::Arc;

use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, HostClientError, SessionHost};
use paneflow_ipc_client::host_control::HostTransport;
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

    pub fn transport(&self) -> HostTransport {
        let core = self.clone();
        HostTransport::through(move |method, params| {
            core.call(method, params).map_err(|error| wire_text(&error))
        })
    }
}

pub struct WorkerGrants(pub std::sync::Weak<crate::server::Worker>);

impl paneflow_host::pane_grants::GrantSource for WorkerGrants {
    fn snapshot(&self) -> paneflow_host::pane_grants::MirrorSnapshot {
        paneflow_host::pane_grants::MirrorSnapshot {
            grants: self
                .0
                .upgrade()
                .map(|worker| worker.pane_grants.set().grants)
                .unwrap_or_default(),
            synced: true,
        }
    }
}

fn wire_text(error: &HostClientError) -> String {
    match error {
        HostClientError::Rpc { code, message, .. } => format!("paneflow error {code}: {message}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_ipc_client::IpcTransport;
    use serde_json::json;

    #[test]
    fn a_lua_host_call_on_a_pane_that_left_names_the_surface_and_its_session() {
        let home = tempfile::tempdir().expect("a temporary home");
        let core = Core::new(crate::test_host::host(home.path()));
        let shell = if cfg!(windows) {
            json!({"shell": "cmd.exe", "args": ["/Q", "/D"]})
        } else {
            json!({"shell": "/bin/sh", "args": []})
        };
        let session = core
            .host()
            .create(serde_json::from_value(shell).expect("a create request"))
            .expect("a session starts")
            .manifest
            .session;
        let transport = core.transport();
        let listed = transport
            .call("surface.list", json!({}))
            .expect("the core lists its panes");
        let alias = listed["surfaces"]
            .as_array()
            .expect("surfaces")
            .iter()
            .find(|surface| surface["session"] == json!(session))
            .and_then(|surface| surface["surface_id"].as_u64())
            .expect("the session is listed");

        core.host().stop(&session, None).expect("the session stops");
        core.host()
            .remove(&session)
            .expect("the session is removed");
        let left = transport
            .call("surface.read", json!({"surface_id": alias}))
            .expect_err("a pane that left is not read");
        assert_eq!(
            left,
            format!("Surface not found: pane {alias} (session {session}) has left this host")
        );
    }
}
