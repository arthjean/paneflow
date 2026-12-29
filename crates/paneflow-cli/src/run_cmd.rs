use std::time::{Duration, Instant};

use clap::{ArgAction, Args};
use paneflow_api::methods::facts::{SessionLifecycle, exit_code_text, signed_exit_code};
use paneflow_api::methods::surface_type::{Created, Described};
use paneflow_api::methods::target::{ResolveParams, TargetCandidate, TargetKind, TargetScope};
use serde_json::{Map, Value, json};

use super::server::Server;
use super::{
    CliError, EXIT_OK, EXIT_RUNTIME, EXIT_TIMEOUT, EXIT_UNREACHABLE, print_json, selector,
};

const FIRST_PLACEHOLDER: u64 = 1 << 52;

#[derive(Debug, Args)]
pub(super) struct RunArgs {
    #[command(flatten)]
    launch: LaunchArgs,
    #[arg(required = true, trailing_var_arg = true, num_args = 1.., value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Debug, Args)]
pub(super) struct SplitArgs {
    #[arg(
        value_name = "DIRECTION",
        conflicts_with = "split",
        help = "Legacy h/horizontal or v/vertical"
    )]
    pub(super) direction: Option<super::SplitDir>,
    #[command(flatten)]
    pub(super) launch: LaunchArgs,
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Debug, Args)]
pub(super) struct LaunchArgs {
    #[command(flatten)]
    scope: Scope,
    #[arg(
        short = 'b',
        long,
        visible_alias = "target",
        help = "Place the program beside this surface"
    )]
    pub(super) block: Option<String>,
    #[arg(long, help = "Split left, right, above, or below the target")]
    split: Option<Split>,
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=99), help = "Percentage of the split for the new surface")]
    ratio: Option<u8>,
    #[arg(long, help = "Run on this saved host")]
    host: Option<String>,
    #[command(flatten)]
    terminal: TerminalArgs,
    #[arg(long, help = "Label for the new surface")]
    label: Option<String>,
    #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1, action = ArgAction::Set, help = "Focus the new surface")]
    focus: bool,
    #[arg(long, help = "Return the program's exit status once it completes")]
    wait: bool,
    #[arg(
        long,
        requires = "wait",
        value_parser = parse_timeout,
        help = "Maximum time to wait, such as 30s or 5m"
    )]
    timeout: Option<Duration>,
    #[arg(long, help = "Print the surface and exit status as JSON")]
    json: bool,
}

#[derive(Debug, Args)]
pub(super) struct TerminalArgs {
    #[arg(long, help = "Working directory of the program")]
    pub cwd: Option<String>,
    #[arg(
        long,
        value_name = "NAME[=VALUE]",
        help = "Set a variable, or copy it from this process when no value is given"
    )]
    env: Vec<String>,
    #[arg(long, help = "Run the command in an interactive shell")]
    interactive: bool,
    #[arg(long, help = "Shell to use, or none to execute the program directly")]
    shell: Option<String>,
    #[arg(long, help = "Keep the surface open when the program exits")]
    keep_open: bool,
}

impl TerminalArgs {
    pub(super) fn overrides_defaults(&self) -> bool {
        !self.env.is_empty() || self.interactive || self.shell.is_some() || self.keep_open
    }

    pub(super) fn options(&self, command: &[String], wait: bool) -> Result<Value, CliError> {
        let mut options = json!({});
        if !command.is_empty() {
            options["command"] = json!(command);
        }
        if let Some(shell) = self
            .shell
            .as_deref()
            .or((!self.interactive && !command.is_empty()).then_some("none"))
        {
            options["shell"] = json!(shell);
        }
        if self.interactive {
            options["interactive"] = json!(true);
        }
        if let Some(cwd) = &self.cwd {
            options["cwd"] = json!(cwd);
        }
        if wait || self.keep_open {
            options["exit"] = json!({"on_completion": false});
        }
        if !self.env.is_empty() {
            let mut env = Map::new();
            for entry in &self.env {
                let (key, value) = entry
                    .split_once('=')
                    .map_or((entry.as_str(), None), |(key, value)| (key, Some(value)));
                if !paneflow_host::env::is_valid_env_name(key) {
                    return Err(CliError {
                        code: 2,
                        message: "--env expects NAME or NAME=VALUE".into(),
                    });
                }
                let value = match value {
                    Some(value) => Value::String(value.to_owned()),
                    None => match std::env::var(key) {
                        Ok(value) => Value::String(value),
                        Err(std::env::VarError::NotPresent) => Value::Null,
                        Err(std::env::VarError::NotUnicode(_)) => {
                            return Err(CliError {
                                code: 2,
                                message: format!(
                                    "--env cannot copy {key:?}: its value is not Unicode"
                                ),
                            });
                        }
                    },
                };
                if cfg!(windows) {
                    env.retain(|name, _| !name.eq_ignore_ascii_case(key));
                }
                env.insert(key.into(), value);
            }
            options["env"] = Value::Object(env);
        }
        Ok(options)
    }
}

fn parse_timeout(raw: &str) -> Result<Duration, String> {
    super::do_cmd::parse_duration(raw).map_err(|error| error.message)
}

#[derive(Debug, Default, Args)]
pub(super) struct Scope {
    #[arg(short = 's', long, help = "Select a workspace")]
    pub(super) session: Option<String>,
    #[arg(short = 'w', long, help = "Select a tab within the workspace")]
    pub(super) window: Option<String>,
}

impl Scope {
    pub(super) fn pick(
        &self,
        client: &impl paneflow_ipc_client::IpcTransport,
        kind: TargetKind,
        query: &str,
    ) -> Result<TargetCandidate, CliError> {
        let asked = ResolveParams {
            kinds: vec![kind],
            queries: vec![query.to_owned()],
            context: None,
            scope: (kind != TargetKind::Workspace).then(|| TargetScope {
                workspace: self.session.clone(),
                tab: if kind == TargetKind::Surface {
                    self.window.clone()
                } else {
                    None
                },
            }),
        };
        let mut results = selector::ask(client, &asked)?;
        let mut result = results.remove(0);
        result
            .target
            .take()
            .ok_or_else(|| selector::failure(kind.label(), &result))
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(super) enum Split {
    Left,
    Right,
    Above,
    Below,
}

impl Split {
    pub(super) fn placement(self) -> (&'static str, &'static str) {
        match self {
            Self::Left => ("vertical", "before"),
            Self::Right => ("vertical", "after"),
            Self::Above => ("horizontal", "before"),
            Self::Below => ("horizontal", "after"),
        }
    }
}

pub(super) fn placement_ops(
    surface: u64,
    target: u64,
    split: Split,
    ratio: Option<u8>,
    focus: bool,
) -> Vec<Value> {
    let (direction, edge) = split.placement();
    const NEW_SLOT: u64 = FIRST_PLACEHOLDER;
    let mut ops = vec![json!({"op":"place_surface", "surface":surface,
        "place":{"at":"beside","target":target,"direction":direction,"edge":edge,"slot":NEW_SLOT},
        "focus":focus})];
    if let Some(ratio) = ratio {
        let ratio = f64::from(ratio) / 100.0;
        let (before, after, ratio) = if edge == "before" {
            (NEW_SLOT, target, ratio)
        } else {
            (target, NEW_SLOT, 1.0 - ratio)
        };
        ops.push(json!({"op":"resize_pane","before":before,"after":after,"direction":direction,"ratio":ratio}));
    }
    ops
}

pub(super) fn call(client: &Server, method: &str, params: Value) -> Result<Value, CliError> {
    client.raw(method, params).map_err(|error| {
        let mut mapped = super::server::cli_error(&error);
        if error.is_transport() && mapped.code != EXIT_TIMEOUT {
            mapped.code = EXIT_UNREACHABLE;
        }
        mapped
    })
}

pub(super) fn slot(client: &Server, surface: u64) -> Result<u64, CliError> {
    let response = call(client, "surface.describe", json!({"surface_id": surface}))?;
    let described: Described = serde_json::from_value(response)
        .map_err(|error| CliError::runtime(format!("invalid surface description: {error}")))?;
    described
        .surface
        .slot_id
        .ok_or_else(|| CliError::target("the surface is outside the layout"))
}

fn empty_workspace(client: &Server, title: &str) -> Result<Option<u64>, CliError> {
    let response = call(client, "workspace.list", json!({}))?;
    let workspaces = response["workspaces"]
        .as_array()
        .ok_or_else(|| CliError::runtime("missing workspace list"))?;
    if !workspaces.is_empty() {
        return Ok(None);
    }
    let reply = call(
        client,
        "layout.apply",
        json!({"ops":[{"op":"create_workspace","select":true,
        "workspace":{"id":FIRST_PLACEHOLDER,"title":title,"cwd":"","space":null,
            "durable_id":null,"custom_buttons":[],"managed_worktrees":[],"tabs":[],"active_tab":0}}]}),
    )?;
    let id = reply["ids"][FIRST_PLACEHOLDER.to_string()]
        .as_u64()
        .ok_or_else(|| CliError::runtime("missing ID of the new workspace"))?;
    Ok(Some(id))
}

fn place(
    client: &Server,
    surface: u64,
    anchor: Option<u64>,
    args: &LaunchArgs,
) -> Result<(), CliError> {
    if let Some(split) = args.split {
        let target = slot(
            client,
            anchor.ok_or_else(|| CliError::target("no surface to split"))?,
        )?;
        let ops = placement_ops(surface, target, split, args.ratio, args.focus);
        call(client, "layout.apply", json!({"ops":ops}))?;
    } else {
        call(
            client,
            "surface.place",
            json!({"surface_id":surface,"beside":anchor,"focus":args.focus}),
        )?;
    }
    Ok(())
}

pub(super) fn status_that_repeats(code: i64) -> i32 {
    let status = signed_exit_code(code).unwrap_or(EXIT_RUNTIME);
    let kept_by_the_system = if cfg!(windows) { status } else { status & 0xFF };
    if status != 0 && kept_by_the_system == 0 {
        EXIT_RUNTIME
    } else {
        status
    }
}

fn wait(client: &Server, session: &str, timeout: Option<Duration>) -> Result<i64, CliError> {
    let started = Instant::now();
    loop {
        let reply = call(client, "session.inspect", json!({"session":session}))?;
        let lifecycle: SessionLifecycle = serde_json::from_value(reply["lifecycle"].clone())
            .map_err(|error| CliError::runtime(format!("invalid session status: {error}")))?;
        match lifecycle {
            SessionLifecycle::Exited { code, .. } => return Ok(code),
            SessionLifecycle::Failed { reason } | SessionLifecycle::Unverified { reason } => {
                return Err(CliError::runtime(reason));
            }
            SessionLifecycle::Lost => return Err(CliError::runtime("the program was lost")),
            SessionLifecycle::Starting | SessionLifecycle::Running => {}
        }
        let mut pause = Duration::from_millis(100);
        if let Some(timeout) = timeout {
            pause = pause.min(timeout.saturating_sub(started.elapsed()));
            if pause.is_zero() {
                return Err(CliError {
                    code: EXIT_TIMEOUT,
                    message: "timed out waiting for the program".into(),
                });
            }
        }
        std::thread::sleep(pause);
    }
}

pub(super) fn run(client: &Server, args: RunArgs) -> Result<i32, CliError> {
    if args.launch.ratio.is_some() && args.launch.split.is_none() {
        return Err(CliError {
            code: 2,
            message: "--ratio requires --split".into(),
        });
    }
    launch(client, args.launch, &args.command)
}

pub(super) fn split(client: &Server, args: SplitArgs) -> Result<i32, CliError> {
    let SplitArgs {
        direction,
        launch: mut options,
        command,
    } = args;
    if let Some(direction) = direction
        && options.split.is_none()
        && options.scope.session.is_none()
        && options.scope.window.is_none()
        && options.ratio.is_none()
        && options.host.is_none()
        && options.terminal.cwd.is_none()
        && !options.terminal.overrides_defaults()
        && options.label.is_none()
        && options.focus
        && !options.wait
        && !options.json
        && command.is_empty()
    {
        return super::control_cmds::split(client, direction.as_ipc(), options.block.as_deref());
    }
    options.split = Some(options.split.unwrap_or(match direction {
        Some(super::SplitDir::Horizontal) => Split::Below,
        Some(super::SplitDir::Vertical) | None => Split::Right,
    }));
    launch(client, options, &command)
}

fn launch(client: &Server, args: LaunchArgs, command: &[String]) -> Result<i32, CliError> {
    let options = args.terminal.options(command, args.wait)?;
    let anchor = if args.block.is_some() || args.scope.window.is_some() || args.split.is_some() {
        Some(args.scope.pick(
            client,
            TargetKind::Surface,
            args.block.as_deref().unwrap_or(""),
        )?)
    } else {
        None
    };
    let workspace = match (&anchor, &args.scope.session) {
        (Some(anchor), _) => anchor.workspace_id,
        (None, Some(workspace)) => {
            super::resolve_cmd::one(client, TargetKind::Workspace, workspace)?.workspace_id
        }
        (None, None) => None,
    };
    let beside = anchor.as_ref().and_then(|anchor| anchor.surface_id);
    let host = args
        .host
        .as_deref()
        .map(|name| super::surface_cmd::saved_host(client, name))
        .transpose()?;
    let workspace = match workspace {
        Some(_) => workspace,
        None => empty_workspace(client, "Terminal")?,
    };
    let reply = call(
        client,
        "surface.create",
        json!({"variant":"terminal.shell","detached":true,
        "workspace_id":workspace,"options":options,"label":args.label,"host":host}),
    )?;
    let created: Created = serde_json::from_value(reply)
        .map_err(|error| CliError::runtime(format!("invalid surface creation: {error}")))?;
    let surface = created.surface_id;
    if let Err(error) = place(client, surface, beside, &args) {
        let _ = call(client, "surface.close", json!({"surface_id":surface}));
        return Err(error);
    }
    let exit_code = if args.wait {
        let session = created
            .session
            .as_deref()
            .ok_or_else(|| CliError::runtime("the program has no session"))?;
        let code = wait(client, session, args.timeout)?;
        if !args.terminal.keep_open {
            let _ = call(client, "surface.close", json!({"surface_id":surface}));
        }
        Some(code)
    } else {
        None
    };
    if args.json {
        print_json(&json!({"surface_id":surface,"session":created.session,"exit_code":exit_code}))?;
    } else if let Some(code) = exit_code {
        println!("Program exited with code {}.", exit_code_text(code));
    } else {
        println!("Started surface {surface}.");
    }
    Ok(exit_code.map_or(EXIT_OK, status_that_repeats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_program_never_makes_the_command_succeed() {
        assert_eq!(status_that_repeats(0), 0);
        assert_eq!(status_that_repeats(3), 3);
        assert_eq!(
            status_that_repeats(0xC000_0005),
            0xC000_0005_u32.cast_signed()
        );
        assert_eq!(
            status_that_repeats(0x1_0000_0000),
            EXIT_RUNTIME,
            "a code no process can leave"
        );
        let low_byte_is_zero = status_that_repeats(256);
        assert_eq!(
            low_byte_is_zero,
            if cfg!(windows) { 256 } else { EXIT_RUNTIME }
        );
    }
}
