use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_ipc_client::host_control::{host_endpoint_from, session_id_from, HostControl};
use paneflow_resume_handoff::LAUNCHER_STEM;
use serde_json::{json, Value};

use crate::diagnose::diagnose;

const METHOD_RESUME_ATTEMPT: &str = "session.resume_attempt";
const HOST_ENDPOINT_ENV: &str = "PANEFLOW_HOST_ENDPOINT";
const SESSION_ID_ENV: &str = "PANEFLOW_SESSION_ID";
const REQUEST_DEADLINE: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome<'a> {
    Started(u32),
    Failed(&'a str),
}

pub(crate) fn params(session: &str, attempt: &str, outcome: Outcome<'_>) -> Value {
    match outcome {
        Outcome::Started(pid) => json!({
            "session": session,
            "attempt": attempt,
            "outcome": "started",
            "pid": pid,
        }),
        Outcome::Failed(reason) => json!({
            "session": session,
            "attempt": attempt,
            "outcome": "failed",
            "reason": reason,
        }),
    }
}

pub(crate) fn host_target(
    host_endpoint: Option<&OsStr>,
    session: Option<&str>,
) -> Option<(PathBuf, String)> {
    let endpoint = host_endpoint_from(host_endpoint).filter(|path| path.is_absolute())?;
    let session = session_id_from(session)?;
    Some((endpoint, session))
}

pub(crate) fn report(attempt: &str, outcome: Outcome<'_>) {
    let Ok(session) = std::env::var(SESSION_ID_ENV) else {
        return;
    };
    let Some((endpoint, session)) = host_target(
        std::env::var_os(HOST_ENDPOINT_ENV).as_deref(),
        Some(&session),
    ) else {
        diagnose(format_args!("resume-attempt: no local host endpoint"));
        return;
    };
    if let Err(error) = relay(&endpoint, params(&session, attempt, outcome)) {
        diagnose(format_args!("resume-attempt: {error}"));
    }
}

fn relay(endpoint: &Path, params: Value) -> Result<(), String> {
    let mut control = HostControl::connect_with_deadline(endpoint, LAUNCHER_STEM, REQUEST_DEADLINE)
        .map_err(|error| error.to_string())?;
    control
        .request_with_deadline(METHOD_RESUME_ATTEMPT, params, REQUEST_DEADLINE)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launchers_two_outcomes_become_resume_attempt_params() {
        let attempt = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            params("s-1", attempt, Outcome::Started(4242)),
            json!({"session": "s-1", "attempt": attempt, "outcome": "started", "pid": 4242})
        );
        assert_eq!(
            params("s-1", attempt, Outcome::Failed("not_found")),
            json!({"session": "s-1", "attempt": attempt, "outcome": "failed", "reason": "not_found"})
        );
    }

    #[test]
    fn a_report_needs_an_absolute_host_endpoint_and_a_session() {
        let absolute = if cfg!(windows) {
            r"\\.\pipe\paneflow-host-test"
        } else {
            "/run/user/1000/paneflow-host.sock"
        };
        assert_eq!(
            host_target(Some(OsStr::new(absolute)), Some(" s-1 ")),
            Some((PathBuf::from(absolute), "s-1".to_owned()))
        );
        assert_eq!(
            host_target(Some(OsStr::new("relative.sock")), Some("s-1")),
            None
        );
        assert_eq!(host_target(None, Some("s-1")), None);
        assert_eq!(host_target(Some(OsStr::new(absolute)), Some("  ")), None);
    }
}
