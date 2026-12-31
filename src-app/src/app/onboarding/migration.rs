use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AppContext as _, Context, Window};
use paneflow_agents::session::AgentState;
use paneflow_config::schema::SessionId;

use crate::PaneFlowApp;
use crate::agent_launcher::TerminalAgent;
use crate::terminal::TerminalView;
use crate::workspace::{Workspace, next_workspace_id_in};

use super::Step;
use super::route::Activity;

const LAUNCH_DELAY: Duration = Duration::from_secs(2);
const RELOAD_DEADLINE: Duration = Duration::from_secs(10);
const SESSION_TITLE: &str = "Config migration";
const AGENTS: [&str; 4] = ["claude", "codex", "opencode", "pi"];

pub(super) fn agents() -> impl Iterator<Item = TerminalAgent> {
    AGENTS.into_iter().filter_map(TerminalAgent::from_binary)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) name: &'static str,
    paths: Vec<PathBuf>,
}

impl Source {
    pub(super) fn file(&self) -> Option<&Path> {
        self.paths.first().map(PathBuf::as_path)
    }
}

#[derive(Clone, Default)]
struct Folders {
    home: Option<PathBuf>,
    config: Option<PathBuf>,
    roaming: Option<PathBuf>,
    local: Option<PathBuf>,
}

impl Folders {
    fn of_this_user() -> Self {
        let home = dirs::home_dir();
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.as_ref().map(|home| home.join(".config")));
        Self {
            home,
            config,
            roaming: cfg!(windows).then(dirs::config_dir).flatten(),
            local: cfg!(windows).then(dirs::data_local_dir).flatten(),
        }
    }

    fn candidates(&self) -> Vec<(&'static str, Vec<PathBuf>)> {
        let under = |folder: &Option<PathBuf>, files: &[&str]| -> Vec<PathBuf> {
            folder
                .iter()
                .flat_map(|folder| files.iter().map(|file| folder.join(file)))
                .collect()
        };
        let either = |parts: [Vec<PathBuf>; 2]| parts.concat();
        vec![
            (
                "Windows Terminal",
                under(
                    &self.local,
                    &[
                        "Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json",
                        "Packages/Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState/settings.json",
                        "Microsoft/Windows Terminal/settings.json",
                    ],
                ),
            ),
            (
                "WezTerm",
                either([
                    under(&self.home, &[".wezterm.lua"]),
                    under(&self.config, &["wezterm/wezterm.lua"]),
                ]),
            ),
            (
                "Alacritty",
                either([
                    under(
                        &self.roaming,
                        &["alacritty/alacritty.toml", "alacritty/alacritty.yml"],
                    ),
                    under(
                        &self.config,
                        &["alacritty/alacritty.toml", "alacritty/alacritty.yml"],
                    ),
                ]),
            ),
            (
                "Ghostty",
                either([
                    under(&self.config, &["ghostty/config"]),
                    if cfg!(target_os = "macos") {
                        under(
                            &self.home,
                            &["Library/Application Support/com.mitchellh.ghostty/config"],
                        )
                    } else {
                        Vec::new()
                    },
                ]),
            ),
            ("kitty", under(&self.config, &["kitty/kitty.conf"])),
            (
                "tmux",
                either([
                    under(&self.home, &[".tmux.conf"]),
                    under(&self.config, &["tmux/tmux.conf"]),
                ]),
            ),
            (
                "Zellij",
                either([
                    under(&self.roaming, &["Zellij/config/config.kdl"]),
                    under(&self.config, &["zellij/config.kdl"]),
                ]),
            ),
        ]
    }

    fn sources(&self) -> Vec<Source> {
        self.candidates()
            .into_iter()
            .filter_map(|(name, paths)| {
                let paths: Vec<_> = paths.into_iter().filter(|path| path.is_file()).collect();
                (!paths.is_empty()).then_some(Source { name, paths })
            })
            .collect()
    }
}

pub(super) fn found_sources() -> Vec<Source> {
    Folders::of_this_user().sources()
}

pub(super) fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, second] => format!("{first} and {second}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

const SYSTEM_KEYS: (&str, &str) = if cfg!(windows) {
    (
        "alt-tab, alt-f4, ctrl-alt-delete, ctrl-shift-escape, and any key with win",
        "Windows uses this key itself",
    )
} else if cfg!(target_os = "macos") {
    (
        "cmd-tab, cmd-space, cmd-q, and cmd-h",
        "macOS uses this key itself",
    )
} else {
    (
        "alt-tab, alt-f4, and any key with super that your desktop binds",
        "The desktop uses this key itself",
    )
};

fn prompt(sources: &[Source], config: &Path, exists: bool) -> String {
    let files: String = sources
        .iter()
        .flat_map(|source| {
            std::iter::once(format!("- {}:\n", source.name)).chain(
                source
                    .paths
                    .iter()
                    .map(|path| format!("  - {}\n", path.display())),
            )
        })
        .collect();
    let note = if exists {
        "The file exists. Before you change it, copy it beside itself as init.lua.bak-<date>. Then merge: keep every line that is there, add one section per source below it, and never replace or remove a binding the file already makes."
    } else {
        "The file does not exist yet. Create it, and its folder if needed."
    };
    let (system_keys, system_reason) = SYSTEM_KEYS;
    let config = config.display();
    format!(
        r#"Migrate my terminal setup to Paneflow, the terminal this pane runs in.
Run `paneflow api guide` first to learn how Paneflow is configured, and `paneflow api stubs` for the Lua functions init.lua can call.

## Read these files, and nothing else in my home folder
{files}
## Write here
{config}
{note}

## Rules for keys
- Write keys without shift, as the key cap reads on a US layout: `%` is `shift-5`.
- `C-a` means `ctrl-a`, and `M-x` means `alt-x`.
- A key either runs an action or starts a sequence, never both. A sequence such as `ctrl-a>c` keeps `ctrl-a` alone from the terminal, so also bind `ctrl-a>ctrl-a` to send `ctrl-a` to the pane.
- A binding in init.lua replaces the Paneflow default on the same key. Report every default you replace.
- Never bind these system shortcuts: {system_keys}. Put such a line under "Could not migrate" with the reason "{system_reason}".
- When Paneflow has no action for a binding, do not use a different one instead. Leave it out and report it.
- When two sources bind the same key, ask me which one to keep before you write anything, once per pair of sources.

## Check your work
1. Run `paneflow config check`. It must exit 0 and print no error or warning. Fix the file and run it again until it does.
2. Run `paneflow config reload` once. Do not ask me first: nothing is active until the reload, and this migration is what I asked for. If your sandbox blocks it, tell me in one line to run `paneflow config reload` myself.
3. After a reload that worked, run `paneflow keymap --json`. Its diagnostics list must be empty. Fix the file, reload, and check again until it is.

## Report
Keep it short. Do not print the file, the diff, or any command output. Give the path of the file, then four lists with one line per entry: Migrated, Replaced defaults, Conflicts between sources, and Could not migrate (the original line and one sentence on why). Then give the result of each check in one line. Never drop a binding without saying so.
"#
    )
}

pub(super) fn prompt_for(sources: &[Source]) -> Option<String> {
    let config = paneflow_home::init_lua_path()?;
    let exists = config.is_file();
    Some(prompt(sources, &config, exists))
}

fn launch_line(agent: TerminalAgent, command: &str, prompt_file: &Path) -> Option<String> {
    let path = prompt_file.to_str()?.replace('\\', "/");
    if path.contains(['"', '$', '`', '%', '!']) {
        return None;
    }
    let flag = if agent.binary() == "opencode" {
        "--prompt "
    } else {
        ""
    };
    Some(format!(
        "{command} {flag}\"Read {path} and do what it says.\""
    ))
}

#[derive(Clone, Debug)]
struct Backup {
    config: PathBuf,
    content: Option<Vec<u8>>,
    folder: PathBuf,
}

impl Backup {
    fn take(config: PathBuf, folder: PathBuf) -> std::io::Result<Self> {
        let content = match std::fs::read(&config) {
            Ok(content) => Some(content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(content) = &content {
            paneflow_home::write_atomically(&folder.join("init.lua.before-migration"), content)?;
        }
        Ok(Self {
            config,
            content,
            folder,
        })
    }

    fn restore(&self) -> std::io::Result<()> {
        let written = match std::fs::read(&self.config) {
            Ok(written) => Some(written),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if written == self.content {
            return Ok(());
        }
        if let Some(written) = written {
            paneflow_home::write_atomically(&self.folder.join("init.lua.canceled"), &written)?;
        }
        match &self.content {
            Some(content) => paneflow_home::write_atomically(&self.config, content),
            None => std::fs::remove_file(&self.config),
        }
    }
}

pub(super) struct Migration {
    pub(super) agent: TerminalAgent,
    backup: Option<Backup>,
    session: Option<SessionId>,
    was_shown: bool,
    reloads_before: u64,
    pub(super) stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Starting,
    Working,
    Waiting,
    Problems,
    Failed,
    Migrated,
}

fn stage(
    reload_is_clean: Option<bool>,
    agent_runs: bool,
    state: Option<AgentState>,
    before: Stage,
) -> Stage {
    match (reload_is_clean, state) {
        (Some(true), _) => Stage::Migrated,
        (_, Some(AgentState::Errored)) => Stage::Failed,
        (_, Some(AgentState::WaitingForInput)) => Stage::Waiting,
        (Some(false), _) => Stage::Problems,
        (None, Some(AgentState::Finished)) => Stage::Waiting,
        (None, Some(AgentState::Thinking)) => Stage::Working,
        (None, None) if agent_runs => Stage::Working,
        (None, None) => before,
    }
}

impl Stage {
    pub(super) fn activity(self) -> Activity {
        match self {
            Self::Starting | Self::Working => Activity::Running,
            Self::Waiting | Self::Problems | Self::Failed => Activity::Halted,
            Self::Migrated => Activity::Migrated,
        }
    }

    pub(super) fn headline(self, agent: &str) -> String {
        match self {
            Self::Starting => format!("Starting {agent}…"),
            Self::Working => format!("{agent} is migrating your config"),
            Self::Waiting => format!("{agent} is waiting for you"),
            Self::Problems => "Paneflow found problems in the new config".to_string(),
            Self::Failed => format!("{agent} ran into a problem"),
            Self::Migrated => "Your config is migrated".to_string(),
        }
    }

    pub(super) fn detail(self, agent: &str) -> String {
        match self {
            Self::Starting => "Its terminal opens in the pane on the right.".to_string(),
            Self::Working => "It's working in the pane on the right.".to_string(),
            Self::Waiting => "Answer it in the pane on the right.".to_string(),
            Self::Problems => format!("{agent} can fix them in the pane on the right."),
            Self::Failed => "See what happened in the pane on the right.".to_string(),
            Self::Migrated => {
                "Paneflow reloaded it with no problems. Continue when you're ready.".to_string()
            }
        }
    }
}

impl PaneFlowApp {
    pub(super) fn migration_workspace(&self, cx: &gpui::App) -> Option<u64> {
        let session = self
            .onboarding
            .walkthrough
            .as_ref()?
            .migration
            .as_ref()?
            .session
            .as_ref()?;
        self.surface_for_session(session, cx)
            .map(|(workspace, _)| workspace)
    }

    pub(super) fn start_migration(&mut self, agent: TerminalAgent, cx: &mut Context<Self>) {
        let reloads_before = self.lua_config.reloads();
        let command = agent.launch_command(&self.cached_config);
        let Some(walkthrough) = &mut self.onboarding.walkthrough else {
            return;
        };
        walkthrough.migration = Some(Migration {
            agent,
            backup: None,
            session: None,
            was_shown: false,
            reloads_before,
            stage: Stage::Starting,
        });
        let sources = walkthrough.sources.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = smol::unblock(move || prepare(agent, &command, &sources)).await;
            let (backup, line) = match prepared {
                Ok(prepared) => prepared,
                Err(message) => {
                    let _ = this.update(cx, |this, cx| {
                        this.forget_migration(cx);
                        this.show_toast(message, cx);
                    });
                    return;
                }
            };
            cx.background_executor().timer(LAUNCH_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                let still_wanted = this
                    .onboarding
                    .walkthrough
                    .as_ref()
                    .and_then(|walkthrough| walkthrough.migration.as_ref())
                    .is_some_and(|migration| {
                        migration.agent == agent && migration.session.is_none()
                    });
                if still_wanted {
                    this.open_migration_session(backup, &line, cx);
                }
            });
        })
        .detach();
    }

    fn open_migration_session(&mut self, backup: Backup, line: &str, cx: &mut Context<Self>) {
        let id = next_workspace_id_in(self.active_space.as_ref());
        let terminal = cx.new(|cx| TerminalView::with_cwd(id, dirs::home_dir(), None, cx));
        let session = terminal.read(cx).terminal.session_id.clone();
        let pane = self.create_pane(terminal.clone(), id, cx);
        let workspace = Workspace::with_layout_and_id(
            id,
            SESSION_TITLE.to_string(),
            Default::default(),
            crate::layout::LayoutTree::Leaf(pane),
        );
        let idx = self.add_workspace(workspace, cx);
        if !self.layout_is_attached() {
            self.activate_workspace_without_window(idx, cx);
        }
        terminal.read(cx).send_command(line);
        terminal.update(cx, |view, _| view.declare_agent_from_command(line));
        if let Some(migration) = self
            .onboarding
            .walkthrough
            .as_mut()
            .and_then(|walkthrough| walkthrough.migration.as_mut())
        {
            migration.backup = Some(backup);
            migration.session = Some(session);
        }
        cx.notify();
    }

    pub(super) fn follow_migration(&mut self, cx: &mut Context<Self>) {
        let shown = self.migration_workspace(cx).is_some();
        let reload = self.lua_config.last_reload();
        let Some(migration) = self
            .onboarding
            .walkthrough
            .as_ref()
            .and_then(|walkthrough| walkthrough.migration.as_ref())
        else {
            return;
        };
        let row = migration
            .session
            .as_ref()
            .and_then(|session| self.host_agent_row(session));
        let next = stage(
            reload.and_then(|(count, clean)| (count > migration.reloads_before).then_some(clean)),
            row.is_some_and(|row| row.live && row.runtime.is_some()),
            row.and_then(|row| row.state),
            migration.stage,
        );
        let was_closed = migration.was_shown && !shown && next != Stage::Migrated;
        if was_closed {
            self.forget_migration(cx);
            return;
        }
        if let Some(migration) = self
            .onboarding
            .walkthrough
            .as_mut()
            .and_then(|walkthrough| walkthrough.migration.as_mut())
        {
            migration.stage = next;
            migration.was_shown |= shown;
        }
    }

    fn forget_migration(&mut self, cx: &mut Context<Self>) -> Option<Migration> {
        let walkthrough = self.onboarding.walkthrough.as_mut()?;
        cx.notify();
        walkthrough.migration.take()
    }

    pub(super) fn return_to_migration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_step(Step::Migrate, cx);
        let workspace = self.migration_workspace(cx);
        if let Some(idx) =
            workspace.and_then(|id| self.workspaces.iter().position(|ws| ws.id == id))
        {
            self.select_workspace(idx, window, cx);
        }
    }

    pub(super) fn cancel_migration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.migration_workspace(cx);
        let Some(migration) = self.forget_migration(cx) else {
            return;
        };
        if let Some(idx) =
            workspace.and_then(|id| self.workspaces.iter().position(|ws| ws.id == id))
        {
            self.remove_workspace(idx, 0, Some(window), cx);
        }
        window.focus(&self.welcome_focus, cx);
        let Some(backup) = migration.backup else {
            return;
        };
        let endpoint = crate::control_link::current_endpoint();
        cx.spawn(async move |this, cx| {
            let restored = smol::unblock(move || {
                backup.restore().map_err(|error| error.to_string())?;
                match endpoint {
                    Some(endpoint) => crate::control_link::request(
                        &endpoint,
                        "config.reload",
                        serde_json::json!({}),
                        RELOAD_DEADLINE,
                    )
                    .map(|_| ()),
                    None => Ok(()),
                }
            })
            .await;
            if let Err(error) = restored {
                let _ = this.update(cx, |this, cx| {
                    this.show_toast(format!("Couldn't restore init.lua: {error}"), cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
impl PaneFlowApp {
    pub(in crate::app) fn offer_migration_for_test(
        &mut self,
        agents: &[&str],
        sources: &[&'static str],
        cx: &mut Context<Self>,
    ) {
        self.go_to_step(Step::Migrate, cx);
        let walkthrough = self.onboarding.walkthrough.as_mut().unwrap();
        walkthrough.search = None;
        walkthrough.agents = agents
            .iter()
            .filter_map(|name| TerminalAgent::from_binary(name))
            .collect();
        walkthrough.sources = sources
            .iter()
            .map(|name| Source {
                name,
                paths: Vec::new(),
            })
            .collect();
        walkthrough.chosen = 0;
        cx.notify();
    }

    pub(in crate::app) fn migration_route_for_test(
        &self,
        cx: &gpui::App,
    ) -> (Option<&'static str>, bool) {
        let walkthrough = self.onboarding.walkthrough.as_ref().unwrap();
        let (agent, activity) = walkthrough
            .route
            .as_ref()
            .unwrap()
            .read(cx)
            .shown_for_test();
        (
            agent.map(TerminalAgent::binary),
            activity == Activity::Running,
        )
    }

    pub(in crate::app) fn migrate_for_test(&mut self, cx: &mut Context<Self>) {
        let folder = paneflow_home::onboarding_dir().unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let backup = Backup::take(paneflow_home::init_lua_path().unwrap(), folder).unwrap();
        self.go_to_step(Step::Migrate, cx);
        let walkthrough = self.onboarding.walkthrough.as_mut().unwrap();
        walkthrough.migration = Some(Migration {
            agent: TerminalAgent::from_binary("claude").unwrap(),
            backup: None,
            session: None,
            was_shown: false,
            reloads_before: 0,
            stage: Stage::Starting,
        });
        self.open_migration_session(backup, "claude", cx);
    }
}

fn prepare(
    agent: TerminalAgent,
    command: &str,
    sources: &[Source],
) -> Result<(Backup, String), String> {
    let (Some(folder), Some(config), Some(prompt)) = (
        paneflow_home::onboarding_dir(),
        paneflow_home::init_lua_path(),
        prompt_for(sources),
    ) else {
        return Err("Could not find the Paneflow home folder".to_string());
    };
    let prompt_file = folder.join("migrate.md");
    let line = launch_line(agent, command, &prompt_file).ok_or(
        "Couldn't start the agent from this folder. Copy the prompt and paste it into the agent.",
    )?;
    paneflow_home::create_private_dir_all(&folder)
        .and_then(|_| paneflow_home::write_atomically(&prompt_file, prompt.as_bytes()))
        .map_err(|error| format!("Couldn't write the prompt: {error}"))?;
    let backup = Backup::take(config, folder).map_err(|error| {
        format!("Couldn't back up init.lua, so the agent didn't start: {error}")
    })?;
    Ok((backup, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_configs_that_exist_become_sources() {
        let home = tempfile::tempdir().unwrap();
        let folders = Folders {
            home: Some(home.path().to_path_buf()),
            config: Some(home.path().join(".config")),
            ..Default::default()
        };
        assert_eq!(folders.sources(), []);
        std::fs::write(home.path().join(".tmux.conf"), "").unwrap();
        std::fs::create_dir_all(home.path().join(".config/kitty")).unwrap();
        std::fs::write(home.path().join(".config/kitty/kitty.conf"), "").unwrap();
        let sources = folders.sources();
        assert_eq!(
            sources.iter().map(|source| source.name).collect::<Vec<_>>(),
            ["kitty", "tmux"]
        );
        let text = prompt(&sources, Path::new("init.lua"), false);
        assert!(text.contains(&home.path().join(".tmux.conf").display().to_string()));
        assert!(text.contains("does not exist yet"));
    }

    #[test]
    fn canceling_puts_init_lua_back_and_keeps_what_the_agent_wrote() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("init.lua");
        let folder = home.path().join("onboarding");
        std::fs::create_dir_all(&folder).unwrap();

        let absent = Backup::take(config.clone(), folder.clone()).unwrap();
        std::fs::write(&config, "agent").unwrap();
        absent.restore().unwrap();
        assert!(!config.exists());
        assert_eq!(
            std::fs::read(folder.join("init.lua.canceled")).unwrap(),
            b"agent"
        );

        std::fs::write(&config, "mine").unwrap();
        let mine = Backup::take(config.clone(), folder.clone()).unwrap();
        std::fs::write(&config, "agent").unwrap();
        mine.restore().unwrap();
        assert_eq!(std::fs::read(&config).unwrap(), b"mine");
        assert_eq!(
            std::fs::read(folder.join("init.lua.before-migration")).unwrap(),
            b"mine"
        );
    }

    #[test]
    fn a_clean_reload_ends_the_migration_and_a_faulty_one_asks_for_a_fix() {
        let working = Some(AgentState::Thinking);
        assert_eq!(stage(None, false, None, Stage::Starting), Stage::Starting);
        assert_eq!(stage(None, true, None, Stage::Starting), Stage::Working);
        assert_eq!(stage(None, true, working, Stage::Starting), Stage::Working);
        assert_eq!(
            stage(None, true, Some(AgentState::Finished), Stage::Working),
            Stage::Waiting
        );
        assert_eq!(
            stage(Some(false), true, working, Stage::Working),
            Stage::Problems
        );
        assert_eq!(
            stage(Some(true), true, working, Stage::Problems),
            Stage::Migrated
        );
    }

    #[test]
    fn the_agent_starts_on_the_prompt_file_and_a_folder_the_shell_would_expand_is_refused() {
        let line = |binary: &str, path: &str| {
            let agent = TerminalAgent::from_binary(binary).unwrap();
            launch_line(agent, binary, Path::new(path))
        };
        assert_eq!(
            line("claude", r"C:\Users\me\migrate.md").as_deref(),
            Some(r#"claude "Read C:/Users/me/migrate.md and do what it says.""#)
        );
        assert_eq!(
            line("opencode", "/home/me/migrate.md").as_deref(),
            Some(r#"opencode --prompt "Read /home/me/migrate.md and do what it says.""#)
        );
        assert_eq!(line("claude", "/home/$me/migrate.md"), None);
    }
}
