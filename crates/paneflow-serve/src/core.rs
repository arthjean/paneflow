use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, HostClientError, SessionHost};
use paneflow_ipc_client::host_control::HostTransport;
use serde_json::Value;

const CLIENT_NAME: &str = "paneflow-serve";

#[derive(Clone)]
pub enum Core {
    InServer(Arc<SessionHost>),
    Endpoint(PathBuf),
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InServer(_) => f.write_str("Core::InServer"),
            Self::Endpoint(endpoint) => f.debug_tuple("Core::Endpoint").field(endpoint).finish(),
        }
    }
}

impl Core {
    pub fn of_home(home: &Path) -> Self {
        Self::Endpoint(paneflow_home::host_endpoint_path(home))
    }

    pub fn connect(&self, hello: &ClientHello) -> Result<HostClient, HostClientError> {
        match self {
            Self::InServer(host) => HostClient::in_process(Arc::clone(host), hello),
            Self::Endpoint(endpoint) => HostClient::connect_legacy_line(endpoint, hello),
        }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, HostClientError> {
        self.connect(&ClientHello::control(CLIENT_NAME))?
            .call(method, params)
    }

    pub fn transport(&self, client: &str) -> Result<HostTransport, String> {
        match self {
            Self::InServer(host) => {
                let core = Self::InServer(Arc::clone(host));
                Ok(HostTransport::through(move |method, params| {
                    core.call(method, params).map_err(|error| wire_text(&error))
                }))
            }
            Self::Endpoint(endpoint) => HostTransport::connect(endpoint, client),
        }
    }

    pub fn classifier(&self, home: &Path, client: &str) -> paneflow_host::peer::PeerClassifier {
        match self {
            Self::InServer(host) => paneflow_host::peer::PeerClassifier::in_process(
                Arc::clone(host),
                Some(home.to_path_buf()),
                client,
            ),
            Self::Endpoint(endpoint) => paneflow_host::peer::PeerClassifier::new(
                Some(endpoint.clone()),
                Some(home.to_path_buf()),
                client,
            ),
        }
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
