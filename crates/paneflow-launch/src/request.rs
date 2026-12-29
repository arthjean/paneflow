use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use paneflow_config::schema::{PaneFlowConfig, SessionId, TerminalSurfaceProfile, WorkspaceId};
use paneflow_host::manifest::SessionLaunch;
use paneflow_host::{CellSize, CreateSession, SessionAppearance};

use crate::pty_env::{assemble_pty_env, augment_wslenv, is_wsl_shell};
use crate::shell::{ResolvedShell, resolve_shell, startup_args};

pub const DEFAULT_SIZE: (usize, usize) = (120, 40);

pub struct LaunchHome {
    pub shell_integration_dir: Option<PathBuf>,
    pub helper_bin_dir: Result<PathBuf, String>,
}

impl LaunchHome {
    pub fn shell_integration_dir_in(data_dir: &Path) -> PathBuf {
        data_dir.join("shell")
    }
}

pub struct LaunchSpec<'a> {
    pub config: &'a PaneFlowConfig,
    pub shell: Option<&'a str>,
    pub working_directory: Option<PathBuf>,
    pub workspace_id: u64,
    pub surface_id: u64,
    pub initial_size: Option<(usize, usize)>,
    pub space_env: Option<&'a HashMap<String, String>>,
    pub user_env: Option<HashMap<String, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub shell: String,
    pub extra_args: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: PathBuf,
    pub cols: usize,
    pub rows: usize,
}

struct ShellStart {
    shell: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    notice: Option<String>,
}

fn start_shell(
    config: &PaneFlowConfig,
    requested: Option<&str>,
    integration_dir: Option<&Path>,
) -> ShellStart {
    let ResolvedShell {
        program: shell,
        args,
        notice,
    } = resolve_shell(config, requested);
    let mut env = HashMap::new();
    let args = if config.shell_integration.unwrap_or(true) {
        startup_args(integration_dir, &shell, args, &mut env)
    } else {
        args
    };
    ShellStart {
        shell,
        args,
        env,
        notice,
    }
}

pub fn reopened_as_shell(
    config: &PaneFlowConfig,
    requested: Option<&str>,
    integration_dir: &Path,
    ran: &SessionLaunch,
) -> SessionLaunch {
    let ShellStart {
        shell, args, env, ..
    } = start_shell(config, requested, Some(integration_dir));
    let mut env: HashMap<_, _> = ran.env.clone().into_iter().chain(env).collect();
    if is_wsl_shell(&shell) {
        augment_wslenv(&mut env);
    }
    SessionLaunch {
        shell,
        args,
        env: env.into_iter().collect(),
        ..ran.clone()
    }
}

pub fn resolve(spec: LaunchSpec<'_>, home: LaunchHome) -> (Launch, Option<String>) {
    resolve_with(spec, home, None)
}

pub fn resolve_program(
    spec: LaunchSpec<'_>,
    home: LaunchHome,
    program: &str,
    args: &[String],
) -> Launch {
    resolve_with(spec, home, Some((program, args))).0
}

fn resolve_with(
    spec: LaunchSpec<'_>,
    home: LaunchHome,
    direct: Option<(&str, &[String])>,
) -> (Launch, Option<String>) {
    let LaunchSpec {
        config,
        shell: requested_shell,
        working_directory,
        workspace_id,
        surface_id,
        initial_size,
        space_env,
        user_env,
    } = spec;
    let ShellStart {
        shell,
        args: extra_args,
        env,
        notice: shell_notice,
    } = match direct {
        Some((program, args)) => ShellStart {
            shell: program.to_owned(),
            args: args.to_vec(),
            env: HashMap::new(),
            notice: None,
        },
        None => start_shell(
            config,
            requested_shell,
            home.shell_integration_dir.as_deref(),
        ),
    };
    log::info!(
        target: "paneflow::terminal::backend",
        "Terminal shell resolved: {shell:?} (requested={requested_shell:?}, default_shell={:?})",
        config.default_shell
    );
    let global_env = config.terminal.as_ref().and_then(|t| t.env.clone());
    let merged_env = crate::space::layered_env([global_env, space_env.cloned(), user_env]);
    let mut env = assemble_pty_env(
        env,
        workspace_id,
        surface_id,
        merged_env,
        home.helper_bin_dir,
    );
    if config
        .agents
        .as_ref()
        .is_some_and(paneflow_config::schema::AgentsConfig::resolved_claude_preassign_session_id)
    {
        env.insert(
            paneflow_agent_config::CLAUDE_PREASSIGN_SESSION_ID_ENV.into(),
            "1".into(),
        );
    }
    if direct.is_none() && is_wsl_shell(&shell) {
        augment_wslenv(&mut env);
    }
    let cwd = working_directory.unwrap_or_else(crate::cwd::implicit_launch_cwd);
    let (cols, rows) = initial_size.unwrap_or(DEFAULT_SIZE);
    (
        Launch {
            shell,
            extra_args,
            env,
            cwd,
            cols,
            rows,
        },
        shell_notice,
    )
}

pub fn create_request(
    launch: &Launch,
    session: SessionId,
    workspace: Option<WorkspaceId>,
    appearance: Option<SessionAppearance>,
    cell: Option<CellSize>,
) -> CreateSession {
    CreateSession {
        session: Some(session),
        workspace,
        cwd: Some(launch.cwd.display().to_string()),
        shell: Some(launch.shell.clone()),
        args: launch.extra_args.clone(),
        env: launch
            .env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
        unset_env: Vec::new(),
        cols: u16::try_from(launch.cols).ok().filter(|c| *c > 0),
        rows: u16::try_from(launch.rows).ok().filter(|r| *r > 0),
        title: None,
        appearance,
        cell,
        sandbox: false,
        sandbox_unix_scope: false,
        profile: TerminalSurfaceProfile::Normal,
        resume: None,
    }
}
