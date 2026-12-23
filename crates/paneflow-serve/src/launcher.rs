use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_config::schema::{SessionId, SurfaceDefinition, WorkspaceId};
use paneflow_host::host::CreatedSession;
use paneflow_host::protocol::{ClientHello, ERR_SESSION_NOT_FOUND};
use paneflow_host::{CellSize, CreateSession, HostClient, HostError, SessionAppearance};
use paneflow_launch::cwd::{CONFINE_TIMEOUT, SpawnCwd};
use paneflow_layout::{ClosedRecord, State, SurfaceId, SurfaceKind, UndoHistory, Workspace};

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
    fn create(&mut self, request: &CreateSession) -> Result<Option<CreatedSession>, LaunchError>;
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

    fn create(&mut self, request: &CreateSession) -> Result<Option<CreatedSession>, LaunchError> {
        let mut created = None;
        match self
            .core
            .host()
            .create_noting(request.clone(), &mut created)
        {
            Ok(_) | Err(HostError::LaunchPending(_)) => Ok(created),
            Err(error) => Err(LaunchError::Refused(error.to_string())),
        }
    }
}

#[derive(Default, PartialEq)]
struct LaunchFields<'a> {
    env: Option<&'a HashMap<String, String>>,
    command: Option<&'a str>,
    prompt: Option<&'a str>,
}

impl<'a> LaunchFields<'a> {
    fn of(definition: &'a SurfaceDefinition) -> Self {
        let non_empty =
            |value: &'a Option<String>| value.as_deref().filter(|text| !text.is_empty());
        Self {
            env: definition.env.as_ref().filter(|env| !env.is_empty()),
            command: non_empty(&definition.command),
            prompt: non_empty(&definition.prompt),
        }
    }
}

pub fn surface_needs_orchestration(definition: &SurfaceDefinition) -> bool {
    LaunchFields::of(definition) != LaunchFields::default()
}

#[derive(Clone, Copy)]
pub(crate) struct HeldLayout<'a> {
    pub(crate) state: &'a State,
    pub(crate) undo: &'a UndoHistory,
}

impl<'a> HeldLayout<'a> {
    fn launch_fields(self) -> impl Iterator<Item = (SurfaceId, LaunchFields<'a>)> {
        self.state
            .workspaces
            .iter()
            .flat_map(Workspace::panes)
            .chain(self.undo.records().flat_map(ClosedRecord::panes))
            .flat_map(|pane| &pane.surfaces)
            .map(|surface| (surface.id, LaunchFields::of(&surface.definition)))
    }

    fn button_commands(self) -> impl Iterator<Item = (u64, &'a str, &'a str)> {
        let shown = self.state.workspaces.iter().map(|ws| (ws.id, &ws.extras));
        let closed = self.undo.records().filter_map(|record| match record {
            ClosedRecord::Tab(tab) => tab
                .removed_workspace
                .as_ref()
                .map(|shell| (tab.workspace, &shell.extras)),
            ClosedRecord::Pane(_) => None,
        });
        shown.chain(closed).flat_map(|(workspace, extras)| {
            extras
                .custom_buttons
                .iter()
                .map(move |button| (workspace.get(), button.id.as_str(), button.command.as_str()))
        })
    }

    pub(crate) fn changes_what_launches_from(self, before: Self) -> bool {
        let known: HashMap<SurfaceId, LaunchFields<'_>> = before.launch_fields().collect();
        let unset = LaunchFields::default();
        if self
            .launch_fields()
            .any(|(surface, fields)| fields != *known.get(&surface).unwrap_or(&unset))
        {
            return true;
        }
        let known: HashSet<(u64, &str, &str)> = before.button_commands().collect();
        self.button_commands()
            .any(|button| !button.2.is_empty() && !known.contains(&button))
    }
}

pub fn inputs_from_model(state: &State, surface: SurfaceId) -> Option<LaunchInputs> {
    let location = state.find_surface(surface)?;
    let ws = state.workspaces.get(location.workspace_index)?;
    let tab = ws.tabs.get(location.tab_index?)?;
    Some(inputs_for_surface(
        ws,
        tab.worktree.as_deref(),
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

pub fn prepare(
    home: &Path,
    support: &LaunchSupport,
    state: &State,
    surface: SurfaceId,
    session: SessionId,
    inputs: LaunchInputs,
) -> Option<PreparedLaunch> {
    let location = state.find_surface(surface)?;
    let known = state.surface(surface)?;
    if known.kind() != SurfaceKind::Terminal {
        return None;
    }
    let ws = state.workspaces.get(location.workspace_index)?;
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
    let (launch, shell_notice) = paneflow_launch::resolve(
        paneflow_launch::LaunchSpec {
            config: &config,
            working_directory,
            workspace_id: ws.id.get(),
            surface_id: surface.get(),
            initial_size: inputs.size,
            space_env: space_env.as_ref(),
            user_env: inputs.env,
        },
        paneflow_launch::LaunchHome {
            shell_integration_dir: Some(paneflow_launch::LaunchHome::shell_integration_dir_in(
                home,
            )),
            helper_bin_dir: support.helper_bin_dir.clone(),
        },
    );
    let mut notices: Vec<String> = shell_notice.into_iter().collect();
    if let Some(space_env) = &space_env {
        let dirs = paneflow_launch::space::config_dirs(space_env, &launch.env);
        notices.extend(paneflow_launch::space::ensure_config_dirs(&dirs));
    }
    let durable: Option<WorkspaceId> = ws.extras.durable_id.clone();
    Some(PreparedLaunch {
        request: paneflow_launch::create_request(
            &launch,
            session,
            durable,
            inputs.appearance,
            inputs.cell,
        ),
        notices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_config::schema::SurfaceDefinition;

    #[test]
    fn a_surface_that_names_a_command_a_prompt_or_variables_needs_orchestration() {
        let plain = SurfaceDefinition::default();
        assert!(!surface_needs_orchestration(&plain));
        for definition in [
            SurfaceDefinition {
                command: Some("make test".to_string()),
                ..SurfaceDefinition::default()
            },
            SurfaceDefinition {
                prompt: Some("review".to_string()),
                ..SurfaceDefinition::default()
            },
            SurfaceDefinition {
                env: Some(HashMap::from([("A".to_string(), "1".to_string())])),
                ..SurfaceDefinition::default()
            },
        ] {
            assert!(surface_needs_orchestration(&definition), "{definition:?}");
        }
        let empty = SurfaceDefinition {
            command: Some(String::new()),
            env: Some(HashMap::new()),
            ..SurfaceDefinition::default()
        };
        assert!(!surface_needs_orchestration(&empty));
    }
}
