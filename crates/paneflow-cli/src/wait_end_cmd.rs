use std::thread::sleep;
use std::time::{Duration, Instant};

use paneflow_api::methods::facts::SessionLifecycle;
use paneflow_api::methods::target::{ResolveParams, TargetCandidate, TargetKind, TargetStatus};
use serde_json::{Value, json};

use super::run_cmd::Scope;
use super::server::Server;
use super::{CliError, EXIT_OK, EXIT_TIMEOUT, selector};

struct Target {
    kind: TargetKind,
    id: u64,
    session: Option<String>,
}

impl Target {
    fn resolve(client: &Server, query: &str, scope: &Scope) -> Result<Self, CliError> {
        let (kind, label) = match query.split_once(':') {
            Some(("workspace" | "session", label)) => (TargetKind::Workspace, label),
            Some(("tab" | "window", label)) => (TargetKind::Tab, label),
            Some(("block", label)) => (TargetKind::Surface, label),
            _ => (TargetKind::Surface, query),
        };
        let TargetCandidate {
            workspace_id,
            tab_id,
            surface_id,
            session,
            ..
        } = scope.pick(client, kind, label)?;
        let id = match kind {
            TargetKind::Workspace => workspace_id,
            TargetKind::Tab => tab_id,
            TargetKind::Surface => surface_id,
            TargetKind::Client => None,
        }
        .ok_or_else(|| CliError::target("the target is outside the layout"))?;
        Ok(Self { kind, id, session })
    }

    fn report(&self, status: &str, code: i32) -> Value {
        json!({"kind": self.kind, "id": self.id, "session": self.session,
            "status": status, "exit_code": code})
    }

    fn ended(&self, client: &Server) -> Result<Option<(i32, Value)>, CliError> {
        if let Some(session) = &self.session {
            match client.raw("session.inspect", json!({"session": session})) {
                Ok(reply) => {
                    let state =
                        serde_json::from_value::<SessionLifecycle>(reply["lifecycle"].clone())
                            .map_err(|error| {
                                CliError::runtime(format!("invalid session status: {error}"))
                            })?;
                    return match state {
                        SessionLifecycle::Exited { code, signal } => {
                            let code = i32::try_from(code).map_err(|_| {
                                CliError::runtime(format!("program exit code out of range: {code}"))
                            })?;
                            let mut report = self.report("exited", code);
                            if let Some(signal) = signal {
                                report["signal"] = json!(signal);
                            }
                            Ok(Some((code, report)))
                        }
                        SessionLifecycle::Failed { reason }
                        | SessionLifecycle::Unverified { reason } => Err(CliError::runtime(reason)),
                        SessionLifecycle::Lost => Err(CliError::runtime("the program was lost")),
                        SessionLifecycle::Starting | SessionLifecycle::Running => Ok(None),
                    };
                }
                Err(error) if matches!(error.code.as_str(), "not_found" | "session_not_found") => {}
                Err(error) => return Err(super::server::cli_error(&error)),
            }
        }
        let result = selector::ask(
            client,
            &ResolveParams {
                kinds: vec![self.kind],
                queries: vec![format!("{}:{}", self.kind.label(), self.id)],
                context: None,
                scope: None,
            },
        )?;
        match result.first().map(|row| row.status) {
            Some(TargetStatus::NotFound) => Ok(Some((EXIT_OK, self.report("closed", EXIT_OK)))),
            Some(TargetStatus::Resolved) => Ok(None),
            _ => Err(CliError::runtime(
                "the server did not return the state of the selected target",
            )),
        }
    }
}

pub(super) fn run(
    client: &Server,
    query: &str,
    scope: &Scope,
    limit: Option<Duration>,
    json: bool,
) -> Result<i32, CliError> {
    let target = Target::resolve(client, query, scope)?;
    let started = Instant::now();
    loop {
        if let Some((code, report)) = target.ended(client)? {
            if json {
                super::print_json(&report)?;
            } else if code != EXIT_OK {
                eprintln!("Program exited with code {code}.");
            }
            return Ok(code);
        }
        let poll = Duration::from_millis(100);
        let pause = limit.map_or(poll, |limit| {
            poll.min(limit.saturating_sub(started.elapsed()))
        });
        if pause.is_zero() {
            eprintln!("paneflow: timed out waiting for {query:?} to end");
            return Ok(EXIT_TIMEOUT);
        }
        sleep(pause);
    }
}
