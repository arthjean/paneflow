use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clap::{Parser, Subcommand};
use logging::{LogFormat, LogLevel, LogSize};
use paneflow_home::NoStateHome;
use paneflow_host::protocol::ClientHello;
use paneflow_host::server::{BuildInfo, OriginPattern, ServeOptions};
use paneflow_host::{HostClient, HostClientError, HostError};
use paneflow_serve::surface_types::Restored;
use paneflow_serve::{Limits, client_scripts};
use serde_json::{Value, json};

mod logging;
mod memory;
mod server;
mod service;

const EXIT_OK: i32 = 0;
const EXIT_RUNTIME: i32 = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_UNREACHABLE: i32 = 3;
const CLIENT_NAME: &str = "paneflow-server-cli";
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const HOST_MALLOC_ARENAS: i32 = 2;

#[derive(Parser)]
#[command(
    name = "paneflow-server",
    version,
    about = "The Paneflow server: owns terminal sessions, workspaces, layouts and agent state"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        help = "Paneflow state home to serve (defaults to PANEFLOW_HOME or ~/.paneflow)"
    )]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(
        about = "Serve the host and worker endpoints in the foreground until `paneflow server stop`"
    )]
    Serve(Box<ServeArgs>),
    #[command(about = "Print the protocol and terminal engine identity this executable offers")]
    Identity,
    #[command(
        subcommand,
        about = "Manage hosted sessions over the running host's endpoint (JSON output)"
    )]
    Session(SessionCommand),
}

fn socket_mode(text: &str) -> Result<u32, String> {
    let mode = u32::from_str_radix(text, 8).map_err(|_| "write an octal mode such as 0600")?;
    if mode & !0o770 != 0 {
        return Err("only the owner and group bits may be set, up to 0770".into());
    }
    if mode & 0o600 != 0o600 {
        return Err("the owner must keep read and write access, as in 0600".into());
    }
    Ok(mode)
}

#[derive(clap::Args)]
struct LimitArgs {
    #[arg(
        long,
        value_name = "N",
        default_value_t = Limits::default().workspaces,
        overrides_with = "max_workspaces",
        help = "Refuse a new workspace once the server holds N (0 for no limit). Lowering a limit closes nothing"
    )]
    max_workspaces: usize,
    #[arg(
        long,
        value_name = "N",
        default_value_t = Limits::default().surfaces,
        overrides_with = "max_surfaces",
        help = "Refuse a new surface once all workspaces together hold N, detached surfaces included (0 for no limit)"
    )]
    max_surfaces: usize,
    #[arg(
        long,
        value_name = "N",
        default_value_t = Limits::default().tabs_per_workspace,
        overrides_with = "max_tabs",
        help = "Refuse a new tab once its workspace holds N (0 for no limit)"
    )]
    max_tabs: usize,
    #[arg(
        long,
        value_name = "N",
        default_value_t = Limits::default().panes_per_tab,
        overrides_with = "max_panes",
        help = "Refuse a new pane once its tab shows N, where a group counts for one (0 for no limit)"
    )]
    max_panes: usize,
    #[arg(
        long,
        value_name = "N",
        overrides_with = "max_group_panes",
        help = "Refuse a new pane in a group that holds N, and a group opened with more (0 for no limit). By default, 8 and 64"
    )]
    max_group_panes: Option<usize>,
}

impl LimitArgs {
    fn into_limits(self) -> Limits {
        let unset = Limits::default();
        Limits {
            workspaces: self.max_workspaces,
            surfaces: self.max_surfaces,
            tabs_per_workspace: self.max_tabs,
            panes_per_tab: self.max_panes,
            panes_per_group: self.max_group_panes.unwrap_or(unset.panes_per_group),
            panes_per_new_group: self.max_group_panes.unwrap_or(unset.panes_per_new_group),
        }
    }
}

#[derive(clap::Args)]
struct ServeArgs {
    #[arg(
        long,
        value_name = "ENDPOINT",
        help = "Override the local endpoint derived from the state home"
    )]
    endpoint: Option<PathBuf>,
    #[arg(
        long,
        value_name = "URL",
        help = "Also listen on a loopback TCP address (needs --allow-anonymous) or a configured network such as lab://studio (needs paneflow-net-lab in the state home's network-plugins folder). Repeatable."
    )]
    extra_listen: Vec<String>,
    #[arg(long, help = "Start the built-in Tailscale node for this server")]
    tailscale: bool,

    #[arg(
        long,
        help = "Allow any caller identified by the system Tailscale service on server.tailnet"
    )]
    tailnet_allow_identified: bool,

    #[arg(
        long,
        value_name = "PATH",
        help = "Use this local socket for the system Tailscale service"
    )]
    tailscaled_socket: Option<PathBuf>,
    #[arg(
        long,
        requires = "tailscale",
        help = "Set the built-in Tailscale device name"
    )]
    tailscale_hostname: Option<String>,
    #[arg(
        long,
        requires = "tailscale",
        help = "Use this Tailscale control server"
    )]
    tailscale_control_url: Option<String>,
    #[arg(
        long,
        requires = "tailscale",
        help = "Allow other devices admitted by your tailnet policy"
    )]
    tailscale_allow_tailnet_members: bool,
    #[arg(
        long,
        requires = "tailscale",
        help = "Allow local clients to open saved Tailscale hosts"
    )]
    tailscale_outbound: bool,
    #[arg(
        long,
        requires = "tailscale_allow_tailnet_members",
        help = "Advertise a Tailscale ACL tag"
    )]
    tailscale_advertise_tag: Vec<String>,
    #[arg(
        long,
        requires = "tailscale",
        help = "Read the enrollment key from a file, or from '-' for standard input"
    )]
    tailscale_auth_key_file: Option<PathBuf>,
    #[arg(
        long,
        help = "Let any program of this computer use the loopback addresses, as server.allow_anonymous does"
    )]
    allow_anonymous: bool,
    #[arg(
        long,
        value_name = "PATTERN",
        help = "Let web pages of this origin use the loopback addresses, such as https://*.example.com (repeatable)"
    )]
    allow_origin: Vec<OriginPattern>,
    #[arg(
        long,
        help = "Stop once no program runs and no client has been connected for a few seconds"
    )]
    exit_empty: bool,
    #[arg(
        long,
        value_name = "SECONDS",
        overrides_with = "sleep_after",
        help = "Move the contents of a terminal idle for SECONDS to an encrypted file until its next use, which frees its memory while its program goes on; a terminal that keeps waking waits up to 32 times longer (defaults to 60, 0 for never)"
    )]
    sleep_after: Option<u32>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Load this Lua file instead of init.lua (defaults to PANEFLOW_CONFIG)"
    )]
    config: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        default_value_t,
        overrides_with = "log_format",
        help = "How to write the log"
    )]
    log_format: LogFormat,
    #[arg(
        long,
        value_enum,
        overrides_with = "log_level",
        help = "The least severe messages to log (defaults to RUST_LOG, or info)"
    )]
    log_level: Option<LogLevel>,
    #[arg(
        long,
        value_name = "SIZE",
        default_value = "0",
        overrides_with = "log_max_size",
        help = "Empty the log file on stderr before it grows past SIZE, such as 50MiB (0 for no limit)"
    )]
    log_max_size: LogSize,
    #[arg(
            long,
            value_name = "MODE",
            value_parser = socket_mode,
            help = "Permissions of the Unix socket, owner and group bits only (defaults to 0600, not available on Windows). With 0660, every member of the group can read your panes and run programs as you"
        )]
    socket_mode: Option<u32>,
    #[command(flatten)]
    limits: LimitArgs,
    #[arg(
        long,
        help = "Do not offer the files surface type, which lets a client list, copy, rename, create and trash files of this machine"
    )]
    no_files: bool,
    #[arg(
        long,
        help = "Keep the administrator rights of a terminal opened with Run as administrator, and admit only programs that have them (Windows only)"
    )]
    elevated: bool,
    #[arg(long, hide = true, conflicts_with = "elevated")]
    reduced_rights: bool,
    #[arg(
        long,
        value_name = "PID",
        help = "End every session and stop once the process with this id exits"
    )]
    exit_with: Option<u32>,
    #[arg(
        long,
        help = "Refresh the installed agent integrations and import usage history once serving, as a server the app starts does"
    )]
    maintain_integrations: bool,
    #[arg(long, hide = true)]
    ready_stdout: bool,
    #[arg(long, hide = true, value_name = "PANEFLOW")]
    as_service: Option<PathBuf>,
    #[cfg(windows)]
    #[arg(
        long,
        hide = true,
        requires = "as_service",
        conflicts_with_all = ["check_options", "ready_stdout", "reduced_rights", "elevated", "endpoint", "exit_with"]
    )]
    windows_service: Option<String>,
    #[cfg(windows)]
    #[arg(
        long,
        hide = true,
        requires = "as_service",
        conflicts_with_all = ["windows_service", "check_options", "ready_stdout", "reduced_rights", "elevated", "endpoint", "exit_with"]
    )]
    windows_login: Option<String>,
    #[arg(long, hide = true)]
    check_options: bool,
    #[arg(
            long,
            value_name = "BOOL",
            num_args = 0..=1,
            require_equals = true,
            default_missing_value = "true",
            overrides_with = "restore",
            help = "--restore starts the saved programs again; --restore=false starts without the saved sessions and saves nothing"
        )]
    restore: Option<bool>,
}

#[derive(Subcommand)]
enum SessionCommand {
    #[command(about = "List sessions known to the host, live or not")]
    List {
        #[arg(long, help = "Only sessions bound to this workspace id")]
        workspace: Option<String>,
    },
    #[command(about = "Create a hosted shell session and print its manifest")]
    Create {
        #[arg(
            long,
            help = "Working directory (defaults to the user's home directory)"
        )]
        cwd: Option<String>,
        #[arg(
            long,
            help = "Shell executable (defaults to default_shell in paneflow.json)"
        )]
        shell: Option<String>,
        #[arg(long, help = "Human title recorded on the manifest")]
        title: Option<String>,
        #[arg(long, help = "Workspace id to bind the session to")]
        workspace: Option<String>,
        #[arg(long, default_value_t = 80, help = "Initial columns")]
        cols: u16,
        #[arg(long, default_value_t = 24, help = "Initial rows")]
        rows: u16,
        #[arg(
            last = true,
            help = "Arguments passed to the shell, after `--`; never replayed on restart"
        )]
        args: Vec<String>,
    },
    #[command(about = "Print one session's manifest, liveness and reconnection state")]
    Inspect {
        #[arg(help = "Durable session id")]
        session: String,
    },
    #[command(about = "Terminate one session's owned process tree and record its exit")]
    Stop {
        #[arg(help = "Durable session id")]
        session: String,
        #[arg(
            long,
            help = "Only stop this generation; refuse if the session moved on"
        )]
        generation: Option<u64>,
    },
    #[command(
        about = "Start a new generation of an exited or lost session as an ordinary shell (no command replay)"
    )]
    Restart {
        #[arg(help = "Durable session id")]
        session: String,
        #[arg(long, help = "Only restart from this generation")]
        generation: Option<u64>,
    },
    #[command(
        about = "Delete a non-live session's manifest; refused while the session is still running"
    )]
    Remove {
        #[arg(help = "Durable session id")]
        session: String,
    },
}

fn main() {
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(code) = paneflow_host::ssh::askpass(&argv) {
        std::process::exit(code);
    }
    let mut raw = argv.into_iter().skip(1);
    let first = raw.next();
    if first.as_deref().is_some_and(|first| first == "__internal")
        && raw
            .next()
            .as_deref()
            .is_some_and(|second| second == paneflow_script::lua_plugin::COMMAND)
    {
        if let Err(error) = paneflow_script::lua_plugin::run(raw) {
            eprintln!("{error}");
            std::process::exit(EXIT_USAGE);
        }
        return;
    }
    if first
        .as_ref()
        .is_some_and(|first| first == client_scripts::SCRIPT_SUBCOMMAND)
    {
        memory::limit(client_scripts::MEMORY_LIMIT, client_scripts::OUT_OF_MEMORY);
        client_scripts::run_scripts(&build_name());
    }
    #[cfg(windows)]
    if first
        .as_ref()
        .is_some_and(|first| first == paneflow_host::console_guard::CONSOLE_GUARD_SUBCOMMAND)
    {
        let arguments: Vec<_> = raw.collect();
        let _copy = paneflow_serve::server_copy::hold_running_copy();
        std::process::exit(paneflow_host::console_guard::guard_main(&arguments));
    }
    #[cfg(windows)]
    if let Some(code) = console_probe() {
        std::process::exit(code);
    }
    let cli = Cli::parse();
    #[cfg(windows)]
    if let Command::Serve(asked) = &cli.command {
        if let Some(name) = &asked.windows_service {
            std::process::exit(service::windows::dispatch(name));
        }
        if asked.as_service.is_some()
            && !asked.check_options
            && let Some(home) = &cli.home
        {
            unsafe { std::env::set_var(paneflow_home::HOME_ENV, home) };
        }
    }
    if !matches!(cli.command, Command::Serve(_)) {
        logging::start(None, LogFormat::Text, LogSize::default());
    }
    let home = match (paneflow_home::refused_home(), cli.home) {
        (Some(refused), _) => Err(NoStateHome::Refused(refused)),
        (None, Some(home)) => Ok(home),
        (None, None) => paneflow_home::state_home(),
    };
    let home = home.unwrap_or_else(|error| {
        eprintln!("paneflow-server: {error}");
        std::process::exit(EXIT_USAGE);
    });
    let home = std::path::absolute(&home).unwrap_or(home);
    paneflow_home::serve_from(&home);
    let code = match cli.command {
        Command::Identity => identity(&home),
        Command::Serve(asked) => serve(&home, *asked),
        Command::Session(command) => session(&home, command),
    };
    std::process::exit(code);
}

#[cfg(windows)]
fn console_probe() -> Option<i32> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next()? != paneflow_host::input_mode::PROBE_COMMAND {
        return None;
    }
    let pid = arguments.next()?.to_str()?.parse().ok()?;
    Some(paneflow_host::input_mode::answer_probe(pid))
}

fn identity(home: &Path) -> i32 {
    let identity = json!({
        "name": "paneflow-host",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": paneflow_host::HOST_PROTOCOL_VERSION,
        "engine": paneflow_host::protocol::local_engine_identity(),
        "home": home.display().to_string(),
        "endpoint": paneflow_host::endpoint::host_endpoint_path(home).display().to_string(),
    });
    print_json(&identity)
}

const EMPTY_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

fn build_name() -> String {
    [
        env!("CARGO_PKG_VERSION"),
        env!("PANEFLOW_BUILD_COMMIT"),
        env!("PANEFLOW_BUILD_TIME"),
    ]
    .join(" ")
}

fn build_info() -> BuildInfo {
    BuildInfo {
        commit: Some(env!("PANEFLOW_BUILD_COMMIT")).filter(|commit| !commit.is_empty()),
        dirty: env!("PANEFLOW_BUILD_DIRTY").parse().ok(),
        built_at: env!("PANEFLOW_BUILD_TIME").parse().ok(),
    }
}

fn unusable(asked: &ServeArgs) -> Option<String> {
    if asked.socket_mode.is_some() && cfg!(windows) {
        return Some("--socket-mode is not available on Windows".into());
    }
    #[cfg(windows)]
    if asked.as_service.is_some()
        && (asked.elevated || (asked.check_options && (asked.ready_stdout || asked.reduced_rights)))
    {
        return Some(
            "a Windows service runs with reduced rights and manages its own startup".into(),
        );
    }
    #[cfg(windows)]
    if asked.as_service.is_some()
        && asked
            .tailscale_auth_key_file
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
    {
        return Some("--tailscale-auth-key-file: a Windows service needs the full path of a key file and cannot read standard input".into());
    }
    if asked.elevated
        && let Some(reason) = paneflow_host::bootstrap::refuse_elevation()
    {
        return Some(reason);
    }
    #[cfg(windows)]
    if asked.reduced_rights || (asked.as_service.is_some() && !asked.check_options) {
        match paneflow_process::rights::kept_by_this_process() {
            Ok(None) => {}
            Ok(Some(kept)) => {
                return Some(format!(
                    "refusing to serve: the server must run with reduced rights, but {kept}"
                ));
            }
            Err(error) => {
                return Some(format!(
                    "refusing to serve: cannot check the rights of the server: {error}"
                ));
            }
        }
    }
    if asked.as_service.is_some() && (asked.endpoint.is_some() || asked.exit_with.is_some()) {
        return Some("a service serves the usual endpoint of its state home and follows no other process, so --endpoint and --exit-with are not available".into());
    }
    match &asked.config {
        Some(config) if asked.as_service.is_some() && !config.is_absolute() => Some(format!(
            "--config: a service starts in no particular folder, so give the full path of {}",
            config.display()
        )),
        Some(config) if !config.is_file() => {
            Some(format!("--config: no file at {}", config.display()))
        }
        _ => None,
    }
}

struct UnsavedSessions(Option<PathBuf>);

impl Drop for UnsavedSessions {
    fn drop(&mut self) {
        if let Some(folder) = &self.0 {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

fn serve(home: &Path, asked: ServeArgs) -> i32 {
    if let Some(reason) = unusable(&asked) {
        eprintln!("paneflow-server: {reason}");
        return EXIT_USAGE;
    }
    if asked.check_options {
        return EXIT_OK;
    }
    #[cfg(windows)]
    if asked.as_service.is_some() {
        if !asked.ready_stdout {
            unsafe { windows_sys::Win32::System::Console::FreeConsole() };
        }
        if let Some(name) = &asked.windows_login {
            return match service::windows::login::run(home, name) {
                Ok(()) => EXIT_OK,
                Err(error) => {
                    eprintln!("paneflow-server: cannot supervise the login server: {error}");
                    EXIT_RUNTIME
                }
            };
        }
        if let Err(error) = service::windows::open_log(home) {
            eprintln!("paneflow-server: cannot open the service log: {error}");
        }
    }
    logging::start(asked.log_level, asked.log_format, asked.log_max_size);
    let supervisor = asked
        .as_service
        .as_ref()
        .map(|_| service::Supervisor::take());
    let config = match asked.config {
        Some(config) => Ok(Some(config)),
        None => paneflow_home::requested_config(),
    };
    let config = match config {
        Ok(config) => config,
        Err(reason) => {
            eprintln!("paneflow-server: {reason}");
            return EXIT_USAGE;
        }
    };
    if let Some(config) = config {
        let config = std::path::absolute(&config).unwrap_or(config);
        if let Err(reason) = paneflow_home::readable_config(&config) {
            eprintln!("paneflow-server: {reason}");
            return EXIT_USAGE;
        }
        paneflow_home::serve_config(home, &config);
    }
    let _unsaved = UnsavedSessions(
        (asked.restore == Some(false)).then(|| paneflow_home::serve_without_saved_sessions(home)),
    );
    if cfg!(windows) && !asked.elevated && paneflow_host::program_resume::host_is_elevated() {
        log::warn!(
            "paneflow-server: this server and its programs have administrator rights because it was run directly from an administrator terminal; `paneflow host start` starts one without them"
        );
    }
    let auth_key = match asked
        .tailscale_auth_key_file
        .as_deref()
        .map(paneflow_host::server::read_tailscale_key)
        .transpose()
    {
        Ok(key) => key,
        Err(error) => {
            eprintln!("paneflow-server: cannot read the Tailscale key: {error}");
            return EXIT_USAGE;
        }
    };
    let options = ServeOptions {
        listen: asked.extra_listen,
        allow_anonymous: asked.allow_anonymous,
        allowed_origins: asked.allow_origin,
        exit_when_empty_for: asked.exit_empty.then_some(EMPTY_GRACE),
        socket_mode: asked.socket_mode,
        elevated: asked.elevated,
        tailnet_allow_identified: asked.tailnet_allow_identified,
        tailscaled_socket: asked.tailscaled_socket,
        tailscale: asked
            .tailscale
            .then_some(paneflow_api::methods::tailscale::EnableParams {
                hostname: asked.tailscale_hostname,
                control_url: asked.tailscale_control_url,
                allow_tailnet_members: asked.tailscale_allow_tailnet_members,
                outbound: asked.tailscale_outbound,
                advertise_tags: asked.tailscale_advertise_tag,
                auth_key,
            }),
        build: build_info(),
    };
    let ServeArgs {
        endpoint,
        exit_with,
        maintain_integrations,
        ready_stdout,
        restore,
        limits,
        sleep_after,
        no_files,
        as_service: controller,
        ..
    } = asked;
    let limits = limits.into_limits();
    cap_malloc_arenas();
    let owner = exit_with.map(paneflow_host::owner_watch::OwnerWatch::arm);
    let endpoint = endpoint.unwrap_or_else(|| paneflow_host::endpoint::host_endpoint_path(home));
    let mut timings = paneflow_host::HostTimings::from_debug_environment();
    if let Some(seconds) = sleep_after {
        timings.sleep_after = std::time::Duration::from_secs(seconds.into());
    }
    let host = match paneflow_host::SessionHost::open(home, &endpoint, timings) {
        Ok(host) => host,
        Err(HostError::OwnerBusy(message)) => {
            eprintln!("paneflow-server: {}", server::busy_home(home, &message));
            return EXIT_UNREACHABLE;
        }
        Err(error) => {
            if let Some(refused) = paneflow_home::refused_after(home, &error) {
                eprintln!("paneflow-server: {refused}");
                return EXIT_USAGE;
            }
            eprintln!("paneflow-server: cannot open {}: {error}", home.display());
            return EXIT_RUNTIME;
        }
    };
    host.own_home_until_this_process_ends();
    client_scripts::run_scripts_in_this_program(build_name());
    #[cfg(windows)]
    paneflow_host::console_guard::guard_with_this_program();
    if let Some(controller) = &controller {
        if host
            .genuine_callers()
            .vouch_for_installed_controller(controller)
        {
            #[cfg(windows)]
            {
                paneflow_bootstrap::home::refresh(home, controller);
                paneflow_bootstrap::home::link_tmux_shim(home, controller);
            }
        } else {
            log::warn!(
                "paneflow-server: {} does not belong to this server, so its commands have no more rights than any program",
                controller.display()
            );
        }
    }
    let _copy = paneflow_serve::server_copy::retain_running_copy(home);
    paneflow_home::delete_unfinished_writes(home);
    paneflow_home::delete_unsaved_sessions(home);
    let shutdown = Arc::new(AtomicBool::new(false));
    if let Some(owner) = owner
        && let Err(error) =
            paneflow_host::end_with_owner(Arc::clone(&host), Arc::clone(&shutdown), owner)
    {
        eprintln!("paneflow-server: cannot watch the owner process: {error}");
        host.retire();
        return EXIT_RUNTIME;
    }
    if supervisor.is_some()
        && (!cfg!(windows) || ready_stdout)
        && let Err(error) = service::stop_when_asked(&host, &shutdown)
    {
        eprintln!("paneflow-server: cannot watch for a request to stop: {error}");
        host.retire();
        return EXIT_RUNTIME;
    }
    let restore = restore.or_else(|| supervisor.as_ref().map(|_| service::begin_restoring(home)));
    let worker = match server::open_worker(home, &host, limits, !no_files) {
        Ok(worker) => worker,
        Err(message) => {
            eprintln!("paneflow-server: {message}");
            host.retire();
            return EXIT_UNREACHABLE;
        }
    };
    let served =
        paneflow_host::server::serve_with(Arc::clone(&host), &endpoint, shutdown, options, || {
            if ready_stdout {
                use std::io::Write;
                let mut output = std::io::stdout().lock();
                output.write_all(host.identity().host_instance.as_str().as_bytes())?;
                output.flush()?;
            }
            let restored = match restore {
                Some(true) => Restored::Everything,
                None => Restored::DrawnByTheServer,
                Some(false) => Restored::Nothing,
            };
            let mark = supervisor.is_some().then(|| home.to_path_buf());
            worker.worker().restore_sessions(restored, move || {
                if let Some(home) = mark {
                    service::end_restoring(&home);
                }
            });
            if maintain_integrations {
                worker.start_maintenance();
            }
            if let Some(supervisor) = &supervisor {
                supervisor.tell_ready();
            }
            Ok(())
        });
    worker.stop();
    host.retire();
    #[cfg(windows)]
    if host.is_shutting_down() {
        paneflow_host::console_guard::end_an_unanswering_guard_with_nothing_left();
    }
    if service::was_asked_to_stop() {
        service::end_restoring(home);
        log::info!("paneflow-server: stopped on request");
        return service::STOPPED_ON_REQUEST;
    }
    match served {
        Ok(()) => {
            log::info!("paneflow-server: stopped serving {}", endpoint.display());
            EXIT_OK
        }
        Err(error) => {
            eprintln!("paneflow-server: serve failed: {error}");
            EXIT_RUNTIME
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn cap_malloc_arenas() {
    if std::env::var_os("MALLOC_ARENA_MAX").is_none()
        && unsafe { libc::mallopt(libc::M_ARENA_MAX, HOST_MALLOC_ARENAS) } != 1
    {
        log::warn!("paneflow-server: the malloc arena count could not be capped");
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn cap_malloc_arenas() {}

fn session(home: &Path, command: SessionCommand) -> i32 {
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home);
    let mut client = match HostClient::connect(&endpoint, &ClientHello::local(CLIENT_NAME)) {
        Ok(client) => client,
        Err(HostClientError::Unreachable { endpoint, .. }) => {
            eprintln!(
                "paneflow-server: no server is serving {} at {endpoint}; run `paneflow host start`",
                home.display()
            );
            return EXIT_UNREACHABLE;
        }
        Err(error) => {
            eprintln!("paneflow-server: {error}");
            return EXIT_RUNTIME;
        }
    };
    let owner = client.identity().host_instance.clone();
    let stopping = matches!(command, SessionCommand::Stop { .. });
    let outcome = match command {
        SessionCommand::List { workspace } => {
            let mut params = json!({});
            if let Some(workspace) = workspace {
                params["workspace"] = json!(workspace);
            }
            client.call("session.list", params)
        }
        SessionCommand::Create {
            cwd,
            shell,
            title,
            workspace,
            cols,
            rows,
            args,
        } => {
            let mut params = json!({"cols": cols, "rows": rows, "args": args});
            for (key, value) in [
                ("cwd", cwd),
                ("shell", shell),
                ("title", title),
                ("workspace", workspace),
            ] {
                if let Some(value) = value {
                    params[key] = json!(value);
                }
            }
            client.call("session.create", params)
        }
        SessionCommand::Inspect { session } => client
            .call("session.inspect", json!({"session": session}))
            .map(|mut summary| {
                annotate_reconnection(&mut summary, &owner);
                summary
            }),
        SessionCommand::Stop {
            session,
            generation,
        } => client.call(
            "session.stop",
            json!({"session": session, "generation": generation}),
        ),
        SessionCommand::Restart {
            session,
            generation,
        } => client.call(
            "session.restart",
            json!({"session": session, "generation": generation}),
        ),
        SessionCommand::Remove { session } => {
            client.call("session.remove", json!({"session": session}))
        }
    };
    match outcome {
        Ok(mut value) => {
            escape_resume_records(&mut value);
            let printed = print_json(&value);
            match value["durability_error"].as_str().filter(|_| stopping) {
                Some(unsaved) => {
                    eprintln!("paneflow-server: the session stopped, but {unsaved}");
                    EXIT_RUNTIME
                }
                None => printed,
            }
        }
        Err(error) => {
            eprintln!("paneflow-server: {error}");
            EXIT_RUNTIME
        }
    }
}

fn escape_resume_records(value: &mut Value) {
    escape_session(value);
    if let Some(removed) = value.get_mut("removed") {
        escape_session(removed);
    }
    if let Some(sessions) = value.get_mut("sessions").and_then(Value::as_array_mut) {
        for session in sessions {
            escape_session(session);
        }
    }
}

fn escape_session(session: &mut Value) {
    escape_store(session.pointer_mut("/program_resume"));
    if let Some(candidate) = session.get_mut("resume_candidate") {
        escape_record(candidate);
    }
    if let Some(program) = session.pointer_mut("/resume_attempt/program") {
        escape_text(program);
    }
}

fn escape_record(record: &mut Value) {
    if let Some(argv) = record.get_mut("argv").and_then(Value::as_array_mut) {
        for element in argv {
            escape_text(element);
        }
    }
    if let Some(cwd) = record.get_mut("cwd") {
        escape_text(cwd);
    }
    for owner_field in ["facts", "user"] {
        if let Some(value) = record.get_mut(owner_field) {
            escape_every_text(value);
        }
    }
}

fn escape_every_text(value: &mut Value) {
    match value {
        Value::String(_) => escape_text(value),
        Value::Array(items) => items.iter_mut().for_each(escape_every_text),
        Value::Object(fields) => fields.values_mut().for_each(escape_every_text),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn escape_store(store: Option<&mut Value>) {
    let Some(records) = store
        .and_then(|store| store.get_mut("records"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for record in records {
        escape_record(record);
    }
}

fn escape_text(value: &mut Value) {
    if let Some(text) = value.as_str() {
        *value = Value::String(paneflow_program_resume::escape_for_display(text));
    }
}

fn annotate_reconnection(summary: &mut Value, owner: &paneflow_host::HostInstanceToken) {
    let parsed: Result<paneflow_host::SessionSummary, _> = serde_json::from_value(summary.clone());
    if let Ok(parsed) = parsed
        && let Some(object) = summary.as_object_mut()
    {
        object.insert(
            "reconnection".to_string(),
            serde_json::to_value(parsed.reconnection(owner)).unwrap_or(Value::Null),
        );
    }
}

fn print_json(value: &Value) -> i32 {
    match serde_json::to_string_pretty(value) {
        Ok(rendered) => {
            println!("{rendered}");
            EXIT_OK
        }
        Err(error) => {
            eprintln!("paneflow-server: cannot render JSON: {error}");
            EXIT_RUNTIME
        }
    }
}
