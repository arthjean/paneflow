use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_config::schema::{SessionId, WorkspaceId};
use paneflow_host::{CreateSession, SessionHost};
use serde_json::json;

use crate::worker::{Launching, RunningWorker};

pub(crate) fn host(home: &Path) -> Arc<SessionHost> {
    SessionHost::open(
        home,
        &paneflow_home::host_endpoint_path(home),
        paneflow_host::HostTimings {
            owner_lock_wait: Duration::from_secs(30),
            ..Default::default()
        },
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

pub(crate) fn declare_status(host: &SessionHost, session: &SessionId, home: &Path, state: &str) {
    let declared = || {
        host.agent_snapshot()
            .into_iter()
            .find(|row| row.session == *session)
            .and_then(|row| row.declared_status)
    };
    let finished_before = declared().map_or(0, |status| status.finished);
    let expected = finished_before + u64::from(state == "done");
    let record = format!("{state}.txt");
    std::fs::write(
        home.join(&record),
        format!("\u{1b}]7501;state={state}\u{7}"),
    )
    .expect("the record is written");
    let print = if cfg!(windows) { "type" } else { "cat" };
    host.input(session, None, format!("{print} {record}\r").into_bytes())
        .expect("the shell reads the line");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !declared().is_some_and(|status| status.state == state && status.finished == expected) {
        assert!(Instant::now() < deadline, "{state}: {:?}", declared());
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn start_plain_pane(
    host: &SessionHost,
    workspace: &WorkspaceId,
    cwd: &Path,
) -> SessionId {
    host.create(CreateSession {
        workspace: Some(workspace.clone()),
        cwd: Some(cwd.display().to_string()),
        shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
        ..CreateSession::default()
    })
    .expect("a plain pane starts")
    .manifest
    .session
}
