use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_config::schema::{SessionId, SurfaceDefinition, WorkspaceId};
use paneflow_host::drawn::DrawnProgram;
use paneflow_host::host::CreatedSession;
use paneflow_host::protocol::{ClientHello, ERR_SESSION_NOT_FOUND};
use paneflow_host::{CellSize, CreateSession, HostClient, HostError, SessionAppearance};
use paneflow_launch::cwd::{CONFINE_TIMEOUT, SpawnCwd};
use paneflow_layout::{State, SurfaceId, Workspace};

const HOST_CLIENT: &str = "paneflow-serve-launch";
const NO_HELPERS: &str = "this process carries no helper binaries";

#[derive(Clone)]
pub struct LaunchSupport {
    pub helper_bin_dir: Result<PathBuf, String>,
}

impl Default for LaunchSupport {
    fn default() -> Self {
        Self {
            helper_bin_dir: Err(NO_HELPERS.to_string()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LaunchInputs {
    pub cwd: Option<PathBuf>,
    pub confine_to: Option<PathBuf>,
    pub fallback: Option<PathBuf>,
    pub env: Option<HashMap<String, String>>,
    pub size: Option<(usize, usize)>,
    pub appearance: Option<SessionAppearance>,
    pub cell: Option<CellSize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedLaunch {
    pub request: CreateSession,
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    Unreachable(String),
    Refused(String),
}

impl LaunchError {
    pub fn message(&self) -> &str {
        match self {
            Self::Unreachable(message) | Self::Refused(message) => message,
        }
    }
}

pub trait SessionLink {
    fn exists(&mut self, session: &SessionId) -> Result<bool, LaunchError>;
    fn create(
        &mut self,
        request: &CreateSession,
        drawn: Option<DrawnProgram>,
    ) -> Result<Option<CreatedSession>, LaunchError>;

    fn create_with_output(
        &mut self,
        request: &CreateSession,
        drawn: Option<DrawnProgram>,
        _launch_output: Option<&paneflow_host::stream::LaunchOutput>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        self.create(request, drawn)
    }
}

pub trait SessionStarter: Send + Sync {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError>;
}

pub struct HostStarter {
    core: crate::core::Core,
}

impl HostStarter {
    pub fn shared(core: crate::core::Core) -> Arc<dyn SessionStarter> {
        Arc::new(Self { core })
    }
}

struct HostLink {
    core: crate::core::Core,
    client: HostClient,
}

impl SessionStarter for HostStarter {
    fn connect(&self) -> Result<Box<dyn SessionLink>, LaunchError> {
        self.core
            .connect(&ClientHello::local(HOST_CLIENT))
            .map(|client| {
                Box::new(HostLink {
                    core: self.core.clone(),
                    client,
                }) as Box<dyn SessionLink>
            })
            .map_err(|error| LaunchError::Unreachable(error.to_string()))
    }
}

impl SessionLink for HostLink {
    fn exists(&mut self, session: &SessionId) -> Result<bool, LaunchError> {
        match self.client.inspect(session) {
            Ok(_) => Ok(true),
            Err(error) if error.code() == Some(ERR_SESSION_NOT_FOUND) => Ok(false),
            Err(error) if error.is_connection_loss() => {
                Err(LaunchError::Unreachable(error.to_string()))
            }
            Err(error) => Err(LaunchError::Refused(error.to_string())),
        }
    }

    fn create(
        &mut self,
        request: &CreateSession,
        drawn: Option<DrawnProgram>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        self.create_with_output(request, drawn, None)
    }

    fn create_with_output(
        &mut self,
        request: &CreateSession,
        drawn: Option<DrawnProgram>,
        launch_output: Option<&paneflow_host::stream::LaunchOutput>,
    ) -> Result<Option<CreatedSession>, LaunchError> {
        let mut created = None;
        match self.core.host().create_noting_output(
            request.clone(),
            drawn,
            &mut created,
            launch_output,
        ) {
            Ok(_) | Err(HostError::LaunchPending(_)) => Ok(created),
            Err(error) => Err(LaunchError::Refused(error.to_string())),
        }
    }
}

pub fn inputs_from_model(state: &State, surface: SurfaceId) -> Option<LaunchInputs> {
    let tab = state
        .find_surface(surface)
        .and_then(|location| state.tab(location.tab));
    Some(inputs_for_surface(
        state.workspace_of_surface(surface)?,
        tab.and_then(|tab| tab.worktree.as_deref()),
        &state.surface(surface)?.definition,
    ))
}

pub(crate) fn inputs_for_surface(
    workspace: &Workspace,
    worktree: Option<&str>,
    definition: &SurfaceDefinition,
) -> LaunchInputs {
    let requested = definition
        .cwd
        .clone()
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from);
    let workspace_cwd = (!workspace.cwd.is_empty()).then(|| PathBuf::from(&workspace.cwd));
    let spawn = match worktree {
        Some(worktree) => SpawnCwd::within(Some(Path::new(worktree)), requested),
        None => match requested {
            Some(cwd) => SpawnCwd {
                cwd: Some(cwd),
                fallback: workspace_cwd,
                ..SpawnCwd::default()
            },
            None => SpawnCwd {
                cwd: workspace_cwd,
                ..SpawnCwd::default()
            },
        },
    };
    LaunchInputs {
        cwd: spawn.cwd,
        confine_to: spawn.confine_to,
        fallback: spawn.fallback,
        env: definition.env.clone(),
        ..LaunchInputs::default()
    }
}

fn drawn_request(workspace: &Workspace, session: SessionId, inputs: LaunchInputs) -> CreateSession {
    let cells = |count: usize| u16::try_from(count).ok();
    CreateSession {
        session: Some(session),
        workspace: workspace.extras.durable_id.clone(),
        cwd: inputs.cwd.map(|cwd| cwd.display().to_string()),
        env: inputs.env.unwrap_or_default().into_iter().collect(),
        cols: inputs.size.and_then(|(cols, _)| cells(cols)),
        rows: inputs.size.and_then(|(_, rows)| cells(rows)),
        appearance: inputs.appearance,
        cell: inputs.cell,
        ..CreateSession::default()
    }
}

pub fn prepare(
    home: &Path,
    support: &LaunchSupport,
    state: &State,
    surface: SurfaceId,
    session: SessionId,
    inputs: LaunchInputs,
) -> Result<Option<PreparedLaunch>, LaunchError> {
    let Some(known) = state.surface(surface) else {
        return Ok(None);
    };
    if !known.has_session() {
        return Ok(None);
    }
    let Some(ws) = state.workspace_of_surface(surface) else {
        return Ok(None);
    };
    if !known.is_terminal() {
        return Ok(Some(PreparedLaunch {
            request: drawn_request(ws, session, inputs),
            notices: Vec::new(),
        }));
    }
    let config =
        paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(home));
    let space_env = paneflow_launch::space::space_env(&config, ws.space.as_ref());
    let spawn = SpawnCwd {
        cwd: inputs.cwd,
        confine_to: inputs.confine_to,
        fallback: inputs.fallback,
    };
    let working_directory = if spawn.needs_resolving() {
        spawn.resolve(CONFINE_TIMEOUT)
    } else {
        spawn.cwd
    };
    let options = known.definition.options.as_ref();
    let argv = options
        .and_then(|options| options.get("argv"))
        .map(|argv| serde_json::from_value::<Vec<String>>(argv.clone()))
        .transpose()
        .map_err(|error| LaunchError::Refused(format!("invalid terminal command: {error}")))?;
    let spec = paneflow_launch::LaunchSpec {
        config: &config,
        shell: known.definition.shell.as_deref(),
        working_directory,
        workspace_id: ws.id.get(),
        surface_id: surface.get(),
        initial_size: inputs.size,
        space_env: space_env.as_ref(),
        user_env: inputs.env,
    };
    let launch_home = paneflow_launch::LaunchHome {
        shell_integration_dir: Some(paneflow_launch::LaunchHome::shell_integration_dir_in(home)),
        helper_bin_dir: support.helper_bin_dir.clone(),
    };
    let direct = spec.shell == Some("none");
    let (mut launch, shell_notice) = if direct {
        let (program, args) = argv
            .as_deref()
            .and_then(<[_]>::split_first)
            .filter(|(program, _)| !program.trim().is_empty())
            .ok_or_else(|| LaunchError::Refused("shell none requires a command list".into()))?;
        (
            paneflow_launch::resolve_program(spec, launch_home, program, args),
            None,
        )
    } else {
        paneflow_launch::resolve(spec, launch_home)
    };
    if let Some(options) = options {
        configure_terminal_launch(&mut launch, options)?;
    }
    if !direct && let Some(argv) = argv {
        run_in_shell(&mut launch, argv)?;
    }
    let mut notices: Vec<String> = shell_notice.into_iter().collect();
    if let Some(space_env) = &space_env {
        let dirs = paneflow_launch::space::config_dirs(space_env, &launch.env);
        notices.extend(paneflow_launch::space::ensure_config_dirs(&dirs));
    }
    let durable: Option<WorkspaceId> = ws.extras.durable_id.clone();
    let appearance = options
        .and_then(|options| options.get("theme"))
        .map(paneflow_host::data_stream::appearance_from_theme)
        .or(inputs.appearance);
    let mut request =
        paneflow_launch::create_request(&launch, session, durable, appearance, inputs.cell);
    if let Some(unset) = options.and_then(|options| options.get("unset_env")) {
        request.unset_env = serde_json::from_value(unset.clone()).map_err(|error| {
            LaunchError::Refused(format!("invalid environment removal: {error}"))
        })?;
    }
    Ok(Some(PreparedLaunch { request, notices }))
}

fn shell_name(shell: &str) -> String {
    Path::new(shell)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(shell)
        .to_ascii_lowercase()
}

fn run_in_shell(
    launch: &mut paneflow_launch::Launch,
    argv: Vec<String>,
) -> Result<(), LaunchError> {
    if argv.first().is_none_or(|program| program.trim().is_empty())
        || argv.iter().any(|arg| arg.contains('\0'))
    {
        return Err(LaunchError::Refused(
            "invalid terminal command arguments".into(),
        ));
    }
    match shell_name(&launch.shell).as_str() {
        "bash" | "zsh" | "sh" | "dash" | "ksh" => {
            launch
                .extra_args
                .extend(["-c", r#"exec "$@""#, "paneflow"].map(str::to_owned));
        }
        "fish" => {
            launch
                .extra_args
                .extend(["-c", "exec $argv"].map(str::to_owned));
        }
        _ => {
            return Err(LaunchError::Refused(format!(
                "{} does not accept a command list through a shell; use shell none",
                launch.shell
            )));
        }
    }
    launch.extra_args.extend(argv);
    Ok(())
}

fn configure_terminal_launch(
    launch: &mut paneflow_launch::Launch,
    options: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), LaunchError> {
    let enabled = |name| options.get(name).and_then(serde_json::Value::as_bool) == Some(true);
    if enabled("login") || enabled("interactive") {
        let name = shell_name(&launch.shell);
        let posix_options = matches!(
            name.as_str(),
            "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh"
        );
        let flags_at = if name == "bash"
            && launch
                .extra_args
                .first()
                .is_some_and(|arg| matches!(arg.as_str(), "--rcfile" | "--init-file"))
        {
            2.min(launch.extra_args.len())
        } else {
            0
        };
        if enabled("login") {
            let flag = match name.as_str() {
                _ if posix_options => "-l",
                "pwsh" if cfg!(unix) => "-Login",
                _ => {
                    return Err(LaunchError::Refused(format!(
                        "{} does not support starting as a login shell",
                        launch.shell
                    )));
                }
            };
            launch.extra_args.insert(flags_at, flag.into());
        }
        if enabled("interactive") {
            if posix_options {
                launch.extra_args.insert(flags_at, "-i".into());
            } else if !matches!(name.as_str(), "pwsh" | "powershell") {
                return Err(LaunchError::Refused(format!(
                    "{} does not support interactive shell startup for a command",
                    launch.shell
                )));
            }
        }
    }
    if let Some(prefix) = options
        .get("path_prepend")
        .and_then(serde_json::Value::as_array)
        .filter(|paths| !paths.is_empty())
    {
        let existing = launch
            .env
            .get("PATH")
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        let mut parts = existing
            .as_deref()
            .map(std::env::split_paths)
            .into_iter()
            .flatten()
            .peekable();
        let mut path = Vec::new();
        if let Some(bin) = launch.env.get("PANEFLOW_BIN_DIR")
            && parts.peek().is_some_and(|first| first == Path::new(bin))
        {
            path.extend(parts.next());
        }
        path.extend(
            prefix
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(PathBuf::from),
        );
        path.extend(parts);
        let joined = std::env::join_paths(path).map_err(|error| {
            LaunchError::Refused(format!("path_prepend cannot be added to PATH: {error}"))
        })?;
        launch
            .env
            .insert("PATH".into(), joined.to_string_lossy().into_owned());
    }
    Ok(())
}
