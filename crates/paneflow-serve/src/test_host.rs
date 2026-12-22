use std::path::Path;
use std::sync::Arc;

use paneflow_config::schema::SessionId;
use paneflow_host::SessionHost;
use serde_json::json;

use crate::worker::{Launching, RunningWorker};

pub(crate) fn host(home: &Path) -> Arc<SessionHost> {
    SessionHost::open(
        home,
        &paneflow_home::host_endpoint_path(home),
        Default::default(),
    )
    .expect("a host opens in the home")
}

pub(crate) fn open_worker(home: &Path, launching: Launching) -> RunningWorker {
    crate::worker::open_with_build_id(&host(home), "test-build".to_string(), launching)
        .expect("the worker opens")
}

pub(crate) fn open_quiet_worker(home: &Path, launching: Launching) -> RunningWorker {
    let running = crate::worker::assemble(
        &host(home),
        "test-build".to_string(),
        launching,
        paneflow_host::HostTimings::DEFAULT.owner_lock_wait,
    )
    .expect("the worker opens without following its core");
    running.watch_config();
    running
}

pub(crate) fn live_shell(host: &SessionHost, home: &Path) -> SessionId {
    #[cfg(windows)]
    let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
    #[cfg(unix)]
    let (shell, args) = ("/bin/sh", Vec::new());
    host.create(paneflow_host::host::CreateSession {
        shell: Some(shell.to_string()),
        args,
        cwd: Some(home.display().to_string()),
        ..Default::default()
    })
    .expect("a shell starts")
    .manifest
    .session
}

pub(crate) fn report_hook(host: &SessionHost, session: &SessionId, kind: &str, marker: &str) {
    let event = paneflow_host::agent::AgentEvent::from_params(&json!({
        "session": session,
        "runtime_generation": 1,
        "kind": kind,
        "tool": "claude",
        "hook_payload": {"marker": marker},
    }))
    .expect("a hook event");
    let answer = host.ingest_agent_event(&event).expect("the host answers");
    assert_eq!(answer["accepted"], true, "{answer}");
}
