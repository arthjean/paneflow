use std::path::Path;
use std::time::Duration;

use paneflow_host::client::HostClient;
use paneflow_host::protocol::ClientHello;

const RECONCILE_INTERVAL: Duration = Duration::from_millis(500);

const PANES_CLIENT: &str = "paneflow-window-panes";

type SandboxRequests = std::collections::BTreeMap<String, &'static str>;

static SANDBOXED: std::sync::RwLock<SandboxRequests> =
    std::sync::RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn is_sandboxed(session: &str) -> bool {
    sandbox_request_of(session).is_some()
}

pub(crate) fn sandbox_request_of(session: &str) -> Option<&'static str> {
    SANDBOXED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(session)
        .copied()
}

fn remember_sandboxed(requests: SandboxRequests) {
    let mut known = SANDBOXED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *known != requests {
        *known = requests;
    }
}

pub(crate) fn start() {
    let Some(home) = paneflow_home::paneflow_home() else {
        return;
    };
    let host = paneflow_home::host_endpoint_path(&home);
    let spawned = std::thread::Builder::new()
        .name("paneflow-sandbox-panes".into())
        .spawn(move || track_loop(&host));
    if let Err(error) = spawned {
        log::warn!("cannot start tracking the sandboxed panes: {error}");
    }
}

fn sandboxed_rows(client: &mut HostClient) -> Result<SandboxRequests, String> {
    let rows = client.list(None).map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|row| row.sandboxed && row.live)
        .map(|row| {
            let request = paneflow_config::schema::ProfileSandbox {
                unix_scope: row.sandbox_unix_scope,
            }
            .request_value();
            (row.session.to_string(), request)
        })
        .collect())
}

fn track_loop(host: &Path) {
    let mut client: Option<HostClient> = None;
    loop {
        if client.is_none() {
            client = crate::control_link::client(host, &ClientHello::control(PANES_CLIENT)).ok();
        }
        if let Some(connected) = client.as_mut() {
            match sandboxed_rows(connected) {
                Ok(rows) => remember_sandboxed(rows),
                Err(error) => {
                    log::debug!("cannot list the sandboxed panes: {error}");
                    client = None;
                }
            }
        }
        std::thread::sleep(RECONCILE_INTERVAL);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_window_learns_which_panes_run_sandboxed_from_the_host_list() {
        let home = tempfile::Builder::new().prefix("pfp").tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            r#"{"shell_integration": false}"#,
        )
        .unwrap();
        let tools = tempfile::tempdir().unwrap();
        let helper = tools.path().join("paneflow-server");
        std::fs::write(
            &helper,
            "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        host.use_sandbox_helper(helper);
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let created = host.create(paneflow_host::CreateSession {
            cwd: Some(tools.path().display().to_string()),
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 60".into()],
            sandbox: true,
            sandbox_unix_scope: true,
            ..paneflow_host::CreateSession::default()
        });
        match created {
            Ok(summary) => {
                let session = summary.manifest.session.to_string();
                let mut client =
                    HostClient::connect(&endpoint, &ClientHello::control(PANES_CLIENT)).unwrap();
                let rows = sandboxed_rows(&mut client).unwrap();
                assert_eq!(
                    rows,
                    SandboxRequests::from([(
                        session.clone(),
                        paneflow_config::schema::SANDBOX_REQUEST_PANEFLOW_UNIX_SCOPE
                    )])
                );
                remember_sandboxed(rows);
                assert!(is_sandboxed(&session));
            }
            Err(paneflow_host::HostError::SpawnFailed { reason, .. }) => {
                assert!(
                    std::env::var_os("PANEFLOW_SANDBOX_REQUIRED")
                        .is_none_or(|required| required != "1"),
                    "PANEFLOW_SANDBOX_REQUIRED=1 and the sandbox did not start: {reason}"
                );
                assert!(reason.contains("bwrap"), "{reason}");
                eprintln!(
                    "skipped the sandboxed pane check: bwrap could not start the sandbox here; PANEFLOW_SANDBOX_REQUIRED=1 makes this a failure"
                );
            }
            Err(other) => panic!("unexpected launch error: {other}"),
        }
        let _ = host.request_shutdown(true);
        server.stop().unwrap();
    }
}
