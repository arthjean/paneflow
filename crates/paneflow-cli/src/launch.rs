use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use paneflow_agent_integrations::IntegrationBinaries;
use paneflow_home::RefusedHome;

use crate::{CliError, Edition, open_cmd, tmux_shim};

const USAGE: i32 = 2;

pub const REFUSED_HOME: i32 = USAGE;

pub fn enter() {
    let argv: Vec<_> = std::env::args_os().collect();
    if let Some(code) = paneflow_host::ssh::askpass(&argv) {
        std::process::exit(code);
    }
    #[cfg(windows)]
    if let [_, server, start, login, home, rest @ ..] = argv.as_slice()
        && server == "server"
        && start == "start"
        && login == "--login-home"
        && rest.first().is_none_or(|arg| arg == "--")
    {
        match crate::service_cmd::start_at_login(Path::new(home)) {
            Ok(()) => std::process::exit(crate::EXIT_OK),
            Err(error) => {
                eprintln!("paneflow: {error}");
                std::process::exit(crate::EXIT_RUNTIME);
            }
        }
    }
    let program = argv.first().map(std::ffi::OsString::as_os_str);
    if open_cmd::is_program(program) {
        std::process::exit(open_cmd::run_program());
    }
    let is_shim = tmux_shim::is_shim_invocation(program);
    if !is_shim
        && matches!(
            argv.iter()
                .skip(1)
                .find(|arg| arg.as_os_str() != "--no-prompt")
                .and_then(|verb| verb.to_str()),
            Some("completion" | "__complete")
        )
    {
        std::process::exit(crate::run());
    }
    if let Some(notice) = paneflow_home::retired_socket_notice_from_process() {
        eprintln!("{notice}");
    }
    if is_shim {
        let argv: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        std::process::exit(tmux_shim::run_shim(&argv));
    }
}

fn verb_after_server_options(args: &[String]) -> Option<&str> {
    let mut args = args.iter().skip(1).map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--no-prompt" | "--autostart" | "--verbose" => {}
            arg if arg.starts_with("--autostart=")
                || arg.starts_with("--timeout=")
                || arg.starts_with("--color=")
                || arg.starts_with("--client=") => {}
            "-S" | "--timeout" | "--color" | "--client" => {
                args.next()?;
            }
            arg if arg.starts_with("-S") => {}
            verb => return Some(verb),
        }
    }
    None
}

fn asks_for_help(args: &[String]) -> bool {
    args.iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
}

fn integration_is_read_only(args: &[String]) -> bool {
    asks_for_help(args)
        || matches!(args, [action, ..] if action == "list")
        || matches!(args, [action, rest @ ..] if matches!(action.as_str(), "install" | "remove")
            && rest.iter().any(|arg| arg == "--dry-run"))
}

fn make_home(home: &Path, args: &[String]) -> std::io::Result<()> {
    let make = || paneflow_home::secure_home_dir(home, paneflow_home::is_default_home(home));
    #[cfg(windows)]
    if !home.exists()
        && !args
            .iter()
            .any(|arg| arg == paneflow_host::bootstrap::ELEVATED_FLAG)
    {
        return paneflow_process::rights::as_an_ordinary_program_first(make);
    }
    #[cfg(not(windows))]
    let _ = args;
    make()
}

pub fn open_home(args: &[String]) -> Result<(), RefusedHome> {
    let integration = match args {
        [_, verb, rest @ ..] if verb == "integrations" => Some(rest),
        _ => None,
    };
    if integration.is_some_and(asks_for_help)
        || matches!(
            verb_after_server_options(args),
            Some("terminfo" | "version" | "--version" | "-v")
        )
    {
        return Ok(());
    }
    if let Some(refused) = paneflow_home::refused_home() {
        return if Invocation::of(args).is_some_and(Invocation::is_about) {
            Ok(())
        } else {
            Err(refused)
        };
    }
    if integration.is_some_and(integration_is_read_only) {
        return Ok(());
    }
    #[cfg(windows)]
    if verb_after_server_options(args) == Some("server")
        && args
            .iter()
            .any(|arg| matches!(arg.as_str(), "install" | "uninstall"))
    {
        use crate::{Cli, Commands, ServerCommand};
        use clap::Parser as _;
        match Cli::try_parse_from(args).ok().and_then(|cli| cli.command) {
            Some(Commands::Server(ServerCommand::Install(install)))
                if install.address.is_none() =>
            {
                return Ok(());
            }
            Some(Commands::Server(ServerCommand::Uninstall(_))) => return Ok(()),
            _ => {}
        }
    }
    prepare_home(args)
}

pub(super) fn prepare_home(args: &[String]) -> Result<(), RefusedHome> {
    if let Some(home) = paneflow_home::paneflow_home()
        && let Err(error) = make_home(&home, args)
    {
        if let Some(refused) = paneflow_home::refused_after(&home, &error) {
            return Err(refused);
        }
        eprintln!("paneflow: cannot secure {}: {error}", home.display());
    }
    for migrated in paneflow_home::migrate_legacy_home() {
        eprintln!(
            "paneflow: copied legacy user state to {}",
            migrated.display()
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invocation {
    Help,
    Version,
    DialStdio,
    Mcp,
    Hooks,
    Integrations,
    Verb,
    Unknown,
}

impl Invocation {
    pub fn of(args: &[String]) -> Option<Self> {
        let verb = args.get(1).map(String::as_str);
        let given = |flags: [&str; 2]| args.iter().any(|arg| flags.contains(&arg.as_str()));
        let dial = ["__internal", "dial-stdio"].map(String::from);
        match verb {
            Some("mcp") => Some(Self::Mcp),
            Some("hooks") => Some(Self::Hooks),
            Some("integrations") => Some(Self::Integrations),
            _ if crate::is_cli_verb(verb) => Some(Self::Verb),
            _ if given(["--help", "-h"]) || crate::is_help_verb(verb) => Some(Self::Help),
            _ if given(["--version", "-v"]) => Some(Self::Version),
            _ if args.get(1..).is_some_and(|rest| {
                rest.starts_with(&dial) && rest.get(2).is_none_or(|next| next == ";")
            }) =>
            {
                Some(Self::DialStdio)
            }
            _ if crate::looks_like_unknown_verb(verb) => Some(Self::Unknown),
            _ => None,
        }
    }

    pub fn is_about(self) -> bool {
        matches!(self, Self::Help | Self::Version)
    }

    pub fn run(self, args: &[String], edition: Edition) -> i32 {
        if !self.is_about() && self != Self::DialStdio {
            paneflow_bootstrap::paths::augment_path_for_gui_launch();
        }
        let rest = args.get(2..).unwrap_or_default();
        let first = rest.first().map(String::as_str);
        match self {
            Self::Help => {
                println!(
                    "{}",
                    crate::global_help(
                        env!("CARGO_PKG_VERSION"),
                        cfg!(target_os = "macos"),
                        edition
                    )
                );
                crate::EXIT_OK
            }
            Self::Version => {
                println!("paneflow {}", env!("CARGO_PKG_VERSION"));
                crate::EXIT_OK
            }
            Self::DialStdio => crate::dial_stdio(),
            Self::Mcp => paneflow_agent_integrations::run_cli(rest),
            Self::Hooks => {
                let binaries = (first == Some("setup"))
                    .then(|| extract_integration_binaries("paneflow hooks"))
                    .flatten();
                paneflow_agent_integrations::run_hooks_cli(rest, binaries)
            }
            Self::Integrations => {
                let binaries = (first == Some("install")
                    && !integration_is_read_only(rest)
                    && !rest.iter().any(|arg| arg == "--project")
                    && rest
                        .get(1)
                        .is_none_or(|slug| paneflow_agent_integrations::needs_hook_helpers(slug)))
                .then(|| extract_integration_binaries("paneflow integrations"))
                .flatten();
                paneflow_agent_integrations::run_integrations_cli(rest, binaries)
            }
            Self::Verb => crate::run_edition(edition),
            Self::Unknown => {
                eprintln!(
                    "{}",
                    crate::unknown_verb_message(args.get(1).map_or("", String::as_str))
                );
                USAGE
            }
        }
    }
}

pub fn headless() -> i32 {
    enter();
    let args: Vec<String> = std::env::args().collect();
    if let Err(refused) = open_home(&args) {
        eprintln!("paneflow: {refused}");
        return REFUSED_HOME;
    }
    let Some(invocation) = Invocation::of(&args) else {
        eprintln!(
            "{}",
            crate::global_help(
                env!("CARGO_PKG_VERSION"),
                cfg!(target_os = "macos"),
                Edition::Headless
            )
        );
        return USAGE;
    };
    if !invocation.is_about() {
        unsafe { paneflow_bootstrap::process::scrub_claudecode_env_before_threads() };
        let logger =
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
                .build();
        let most = logger.filter();
        paneflow_host::pairing::log_through(logger, most);
        paneflow_bootstrap::process::guard_process_tree();
    }
    invocation.run(&args, Edition::Headless)
}

const APP_ENV: &str = "PANEFLOW_APP";

pub(super) fn open_desktop(edition: Edition, directory: Option<&Path>) -> Result<(), CliError> {
    let program = desktop_program(edition)?;
    let mut launch = Command::new(&program);
    launch
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(directory) = directory {
        let directory = directory
            .canonicalize()
            .map_err(|error| CliError::target(format!("{}: {error}", directory.display())))?;
        if !directory.is_dir() {
            return Err(CliError::target(format!(
                "{} is not a directory",
                directory.display()
            )));
        }
        launch.current_dir(directory);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
        };
        launch.creation_flags(
            CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
        );
    }
    launch.spawn().map(|_| ()).map_err(|error| {
        CliError::runtime(format!("could not open {}: {error}", program.display()))
    })
}

fn desktop_program(edition: Edition) -> Result<PathBuf, CliError> {
    if let Some(override_path) = std::env::var_os(APP_ENV) {
        let path = PathBuf::from(override_path);
        let executable = path
            .canonicalize()
            .map_err(|error| CliError::target(format!("{APP_ENV} {}: {error}", path.display())))?;
        if !executable.is_file() {
            return Err(CliError::target(
                "PANEFLOW_APP must name an executable file",
            ));
        }
        return Ok(executable);
    }
    let current = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| {
            CliError::runtime(format!("cannot locate the current executable: {error}"))
        })?;
    if edition == Edition::Desktop {
        return Ok(current);
    }

    desktop_candidates(&current)
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .find(|path| *path != current && path.is_file())
        .ok_or_else(|| {
            CliError::runtime(format!(
                "cannot find the Paneflow desktop app. Set {APP_ENV} to its executable path."
            ))
        })
}

#[cfg(windows)]
fn desktop_candidates(current: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![current.with_file_name("paneflow.exe")];
    candidates.extend(
        ["ProgramW6432", "ProgramFiles"]
            .into_iter()
            .filter_map(|name| {
                Some(PathBuf::from(std::env::var_os(name)?).join("PaneFlow/paneflow.exe"))
            }),
    );
    candidates
}

#[cfg(target_os = "macos")]
fn desktop_candidates(_: &Path) -> Vec<PathBuf> {
    let binary = "Applications/PaneFlow.app/Contents/MacOS/paneflow";
    let mut candidates = vec![Path::new("/").join(binary)];
    candidates.extend(dirs::home_dir().map(|home| home.join(binary)));
    candidates
}

#[cfg(not(any(windows, target_os = "macos")))]
fn desktop_candidates(_: &Path) -> Vec<PathBuf> {
    let mut candidates: Vec<_> = dirs::home_dir()
        .map(|home| home.join(".local/paneflow.app/bin/paneflow"))
        .into_iter()
        .collect();
    if Path::new("/usr/share/applications/paneflow.desktop").is_file() {
        candidates.push(PathBuf::from("/usr/bin/paneflow"));
    }
    candidates
}

fn extract_integration_binaries(command: &str) -> Option<IntegrationBinaries> {
    match paneflow_bootstrap::extract::ensure_home_helpers_extracted() {
        Ok(hook_binary) => Some(IntegrationBinaries { hook_binary }),
        Err(error) => {
            eprintln!("{command}: hook extraction failed: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invocation(args: &[&str]) -> Option<Invocation> {
        let argv: Vec<String> = std::iter::once("paneflow")
            .chain(args.iter().copied())
            .map(str::to_string)
            .collect();
        Invocation::of(&argv)
    }

    #[test]
    fn a_command_line_names_one_invocation_and_a_verb_keeps_its_own_help_flag() {
        for (args, expected) in [
            (&[][..], None),
            (&["--update-and-exit"], None),
            (&["--help"], Some(Invocation::Help)),
            (&["help"], Some(Invocation::Help)),
            (&["nope", "-h"], Some(Invocation::Help)),
            (&["-v"], Some(Invocation::Version)),
            (&["ls", "--help"], Some(Invocation::Verb)),
            (&["-Slab", "ls"], Some(Invocation::Verb)),
            (&["mcp", "--help"], Some(Invocation::Mcp)),
            (&["hooks", "setup"], Some(Invocation::Hooks)),
            (&["integrations", "list"], Some(Invocation::Integrations)),
            (&["__internal", "dial-stdio"], Some(Invocation::DialStdio)),
            (
                &["__internal", "dial-stdio", "x"],
                Some(Invocation::Unknown),
            ),
            (&["__internal"], Some(Invocation::Unknown)),
            (&["sned"], Some(Invocation::Unknown)),
        ] {
            assert_eq!(invocation(args), expected, "{args:?}");
        }
    }

    #[test]
    fn only_the_desktop_help_offers_the_window_shortcuts_and_the_updater() {
        let desktop = crate::global_help("0.0.0", false, Edition::Desktop);
        let headless = crate::global_help("0.0.0", false, Edition::Headless);
        for window_only in ["Keybindings:", "--update-and-exit"] {
            assert!(desktop.contains(window_only), "{desktop}");
            assert!(!headless.contains(window_only), "{headless}");
        }
        assert!(headless.contains("\nVerbs:\n"), "{headless}");
    }

    #[test]
    fn root_help_lists_the_global_connection_and_output_options() {
        let help = crate::global_help("0.0.0", false, Edition::Headless);
        for option in [
            "-S <SERVER>",
            "--no-prompt",
            "--autostart",
            "--timeout <DURATION>",
            "--color",
            "--verbose",
            "--client <CLIENT>",
        ] {
            assert!(
                help.lines()
                    .any(|line| line.trim_start().starts_with(option)),
                "{help}"
            );
        }
    }

    #[test]
    fn the_resolved_dependencies_draw_no_window() {
        let lock: toml::Table = toml::from_str(include_str!("../../../Cargo.lock")).unwrap();
        let packages = lock["package"].as_array().unwrap();
        let mut reached = std::collections::BTreeSet::new();
        let mut waiting = vec![env!("CARGO_PKG_NAME")];
        while let Some(name) = waiting.pop() {
            if !reached.insert(name) {
                continue;
            }
            waiting.extend(
                packages
                    .iter()
                    .filter(|package| package["name"].as_str() == Some(name))
                    .filter_map(|package| package.get("dependencies")?.as_array())
                    .flatten()
                    .filter_map(|dependency| dependency.as_str()?.split(' ').next()),
            );
        }
        assert!(reached.contains("paneflow-host"), "{reached:?}");
        let drawing: Vec<_> = reached
            .iter()
            .filter(|name| {
                **name == "paneflow-app"
                    || ["gpui", "wgpu", "wayland", "x11", "winit", "metal", "font"]
                        .iter()
                        .any(|library| name.starts_with(library))
            })
            .collect();
        assert!(
            drawing.is_empty(),
            "the headless command line links {drawing:?}"
        );
    }
}
