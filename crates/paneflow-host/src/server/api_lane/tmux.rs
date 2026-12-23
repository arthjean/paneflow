use std::collections::BTreeMap;

use paneflow_api::Principal;
use serde_json::{Value, json};

use super::{ApiError, Caller, ErrorCode, HostApi, api_error, authorize_request};
use crate::host::SessionHost;
use crate::tmux_compat::command::{self, KeyStep, PaneContext, TmuxCommand};
use crate::tmux_compat::teams::{LEADER, Team, TeamError};
use crate::tmux_compat::{TEAM_ENV, compat_dir_in, teammate_command};
use crate::worker_lane::TeamSplit;

pub(super) const METHOD_TMUX_COMPAT: &str = "tmux.compat";
const SURFACE_ENV: &str = "PANEFLOW_SURFACE_ID";
const MAX_ARGV: usize = 256;
const MAX_ARGV_BYTES: usize = 256 * 1024;
const MAX_TEAM_TOKEN: usize = 64;
const PLACEHOLDER_COMMAND: &str = "cat";

struct TmuxRequest {
    team: String,
    surface_id: u64,
    argv: Vec<String>,
    scope_session: Option<String>,
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, message.to_string())
}

fn request_of(params: &Value) -> Result<TmuxRequest, ApiError> {
    let team = params
        .get("team")
        .and_then(Value::as_str)
        .filter(|team| !team.is_empty() && team.len() <= MAX_TEAM_TOKEN)
        .ok_or_else(|| invalid("Missing or invalid 'team'"))?
        .to_string();
    let surface_id = params
        .get("surface_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("Missing 'surface_id'"))?;
    let argv = params
        .get("argv")
        .and_then(Value::as_array)
        .filter(|argv| argv.len() <= MAX_ARGV)
        .and_then(|argv| {
            argv.iter()
                .map(|arg| arg.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
        })
        .filter(|argv| argv.iter().map(String::len).sum::<usize>() <= MAX_ARGV_BYTES)
        .ok_or_else(|| invalid("'argv' must be a bounded string array"))?;
    let scope_session = params
        .get("scope_session")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(TmuxRequest {
        team,
        surface_id,
        argv,
        scope_session,
    })
}

fn outcome(stdout: String, stderr: String, exit: i32) -> Value {
    json!({ "stdout": stdout, "stderr": stderr, "exit": exit })
}

fn success(stdout: String) -> Value {
    outcome(stdout, String::new(), 0)
}

fn failure(stderr: String) -> Value {
    outcome(String::new(), stderr, 1)
}

fn pane_line(team: &Team, local: u32, caller: u32, format: &str) -> String {
    command::expand_format(
        format,
        &PaneContext {
            local,
            title: team.title(local),
            active: local == caller,
        },
    )
}

struct LivePane {
    session: String,
    surface: u64,
    team: Option<String>,
}

fn live_panes(host: &SessionHost) -> Vec<LivePane> {
    host.live_launches()
        .into_iter()
        .filter_map(|(session, env)| {
            Some(LivePane {
                session: session.to_string(),
                surface: env.get(SURFACE_ENV)?.trim().parse().ok()?,
                team: env.get(TEAM_ENV).cloned(),
            })
        })
        .collect()
}

enum Step {
    Done(Value),
    Split {
        local: u32,
        cwd: Option<String>,
        command: String,
        printed: String,
    },
    Rename {
        surface: u64,
        title: String,
    },
    Close(u64),
    Keys {
        surface: u64,
        steps: Vec<KeyStep>,
    },
}

fn plan(team: &mut Team, caller: u32, parsed: TmuxCommand) -> Result<Step, TeamError> {
    let done = |value| Ok(Step::Done(value));
    match parsed {
        TmuxCommand::Accepted => done(success(String::new())),
        TmuxCommand::Display { target, format } => {
            let local = team.resolve(&target, caller)?;
            let text = format.map_or_else(String::new, |format| {
                pane_line(team, local, caller, &format)
            });
            done(success(text))
        }
        TmuxCommand::ListPanes { format } => {
            let lines: Vec<String> = team
                .locals()
                .into_iter()
                .map(|local| pane_line(team, local, caller, &format))
                .collect();
            done(success(lines.join("\n")))
        }
        TmuxCommand::ListWindows { format } => {
            done(success(pane_line(team, LEADER, caller, &format)))
        }
        TmuxCommand::Split {
            target,
            side_by_side,
            print,
            cwd,
            command,
        } => {
            let anchor = team.resolve(&target, caller)?;
            let local = team.reserve(anchor, side_by_side)?;
            let printed = print
                .map(|format| pane_line(team, local, caller, &format))
                .unwrap_or_default();
            match command.filter(|command| command.trim() != PLACEHOLDER_COMMAND) {
                Some(command) => Ok(Step::Split {
                    local,
                    cwd,
                    command,
                    printed,
                }),
                None => done(success(printed)),
            }
        }
        TmuxCommand::SelectPane { target, title } => {
            let local = team.resolve(&target, caller)?;
            let Some(title) = title else {
                return done(success(String::new()));
            };
            team.set_title(local, title.clone());
            match team.surface_of(local) {
                Some(surface) => Ok(Step::Rename { surface, title }),
                None => done(success(String::new())),
            }
        }
        TmuxCommand::Respawn {
            target,
            cwd,
            command,
        } => {
            let local = team.resolve(&target, caller)?;
            match team.pane(local) {
                None => done(failure(
                    "paneflow tmux-compat: the team leader pane cannot be respawned".to_string(),
                )),
                Some(pane) if pane.surface.is_some() || pane.spawning => done(failure(format!(
                    "paneflow tmux-compat: pane %{local} is already running"
                ))),
                Some(_) => Ok(Step::Split {
                    local,
                    cwd,
                    command,
                    printed: String::new(),
                }),
            }
        }
        TmuxCommand::Kill { target } => {
            let local = team.resolve(&target, caller)?;
            if local == LEADER {
                return done(failure(
                    "paneflow tmux-compat: the team leader pane is closed by its user, not by the team"
                        .to_string(),
                ));
            }
            match team.remove(local).and_then(|pane| pane.surface) {
                Some(surface) => Ok(Step::Close(surface)),
                None => done(success(String::new())),
            }
        }
        TmuxCommand::SendKeys {
            target,
            literal,
            keys,
        } => {
            let local = team.resolve(&target, caller)?;
            match team.surface_of(local) {
                Some(surface) => Ok(Step::Keys {
                    surface,
                    steps: command::key_steps(&keys, literal),
                }),
                None => done(failure(format!(
                    "paneflow tmux-compat: pane %{local} has not started"
                ))),
            }
        }
        TmuxCommand::Unsupported(verb) => done(failure(command::unsupported_verb_message(&verb))),
    }
}

impl HostApi {
    pub(super) fn tmux_compat(
        &self,
        client_id: &str,
        caller: &Caller,
        params: &Value,
    ) -> Result<Value, ApiError> {
        let sandbox = self.host.sandbox_inherited_from(&caller.principal);
        let request = request_of(params)?;
        let panes = live_panes(&self.host);
        let calling = match &caller.principal {
            Principal::Pane { session, .. } => panes
                .iter()
                .find(|pane| pane.session == *session && pane.surface == request.surface_id),
            _ => None,
        };
        let Some(calling) = calling else {
            return Ok(failure(format!(
                "paneflow tmux-compat: the calling process does not run in surface {}; \
                 a team pane can only speak for itself",
                request.surface_id
            )));
        };
        if calling.team.as_deref() != Some(request.team.as_str()) {
            return Ok(failure(TeamError::UnknownTeam.message()));
        }
        let parsed = match command::parse(&request.argv) {
            Ok(TmuxCommand::Unsupported(verb)) => {
                return Err(ApiError::new(
                    ErrorCode::NotSupported,
                    command::unsupported_verb_message(&verb),
                ));
            }
            Ok(parsed) => parsed,
            Err(message) => return Ok(failure(format!("paneflow tmux-compat: {message}"))),
        };
        let alive = |surface: u64| panes.iter().any(|pane| pane.surface == surface);
        let step = {
            let mut teams = self.shared.teams();
            teams.adopt(&request.team);
            let planned = teams
                .enter(&request.team, request.surface_id, alive)
                .and_then(|local| {
                    let team = teams.team_mut(&request.team)?;
                    plan(team, local, parsed)
                });
            match planned {
                Ok(step) => step,
                Err(error) => return Ok(failure(error.message())),
            }
        };
        match step {
            Step::Done(value) => Ok(value),
            Step::Split {
                local,
                cwd,
                command,
                printed,
            } => Ok(self.start_team_pane(
                (caller, sandbox),
                &request.team,
                local,
                cwd,
                &command,
                printed,
            )),
            Step::Rename { surface, title } => {
                if let Some(lane) = self.host.worker_lane() {
                    lane.team_rename(surface, &title)
                        .map_err(|error| ApiError::new(ErrorCode::Internal, error.message))?;
                }
                Ok(success(String::new()))
            }
            Step::Close(surface) => {
                if let Some(lane) = self.host.worker_lane() {
                    lane.team_close(surface)
                        .map_err(|error| ApiError::new(ErrorCode::Internal, error.message))?;
                }
                Ok(success(String::new()))
            }
            Step::Keys { surface, steps } => {
                let Some(target) = panes.iter().find(|pane| pane.surface == surface) else {
                    return Ok(failure(format!(
                        "paneflow tmux-compat: surface {surface} is not running"
                    )));
                };
                for step in steps {
                    let delivered = self.deliver_key(
                        (client_id, caller),
                        &target.session,
                        &request.scope_session,
                        step,
                    );
                    if let Err(error) = delivered {
                        return Ok(failure(error.message));
                    }
                }
                Ok(success(String::new()))
            }
        }
    }

    fn start_team_pane(
        &self,
        (caller, sandbox): (&Caller, Option<crate::host::InheritedSandbox>),
        token: &str,
        local: u32,
        cwd: Option<String>,
        command: &str,
        printed: String,
    ) -> Value {
        let forget = || {
            if let Ok(team) = self.shared.teams().team_mut(token) {
                team.remove(local);
            }
        };
        let prepared = {
            let mut teams = self.shared.teams();
            teams
                .team_mut(token)
                .map_err(|error| error.message())
                .and_then(|team| {
                    let anchor = team.anchor_surface(local).ok_or_else(|| {
                        "paneflow tmux-compat: the team has no live pane to split".to_string()
                    })?;
                    let pane = team
                        .pane_mut(local)
                        .ok_or_else(|| TeamError::NoSuchPane(format!("%{local}")).message())?;
                    pane.spawning = true;
                    Ok((anchor, pane.side_by_side, pane.title.clone()))
                })
        };
        let (anchor, side_by_side, title) = match prepared {
            Ok(prepared) => prepared,
            Err(message) => return failure(message),
        };
        let Some(lane) = self.host.worker_lane() else {
            forget();
            return failure("paneflow tmux-compat: the Paneflow server runs no layout".to_string());
        };
        let wrapped = match teammate_command(&compat_dir_in(self.host.home()), local, command) {
            Ok(wrapped) => wrapped,
            Err(message) => {
                forget();
                return failure(format!("paneflow tmux-compat: {message}"));
            }
        };
        let split = lane.team_split(TeamSplit {
            leader: &caller.principal,
            leader_sandbox: sandbox,
            anchor,
            side_by_side,
            command: wrapped,
            env: BTreeMap::from([(TEAM_ENV.to_string(), token.to_string())]),
            name: (!title.is_empty()).then_some(title),
            cwd,
        });
        match split {
            Ok(surface) => {
                if let Ok(team) = self.shared.teams().team_mut(token) {
                    team.attach(local, surface);
                }
                success(printed)
            }
            Err(error) => {
                forget();
                failure(format!("paneflow tmux-compat: {}", error.message))
            }
        }
    }

    fn deliver_key(
        &self,
        (client_id, caller): (&str, &Caller),
        session: &str,
        scope_session: &Option<String>,
        step: KeyStep,
    ) -> Result<Value, ApiError> {
        let (method, mut params) = match step {
            KeyStep::Type { text, submit } => (
                "surface.send_text",
                json!({"session": session, "text": text, "submit": submit}),
            ),
            KeyStep::Press(chord) => (
                "surface.send_keystroke",
                json!({"session": session, "keystroke": chord}),
            ),
        };
        if let Some(scope) = scope_session {
            params["scope_session"] = Value::String(scope.clone());
        }
        let id = Value::Null;
        let permissions =
            authorize_request(&self.host, &caller.principal, &id, method, &mut params)
                .map_err(|envelope| api_error(&envelope))?;
        self.answer_control(client_id, caller, permissions, (method, &params))
    }
}
