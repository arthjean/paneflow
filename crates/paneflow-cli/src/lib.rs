#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;

pub(crate) mod api_cmd;
mod ask_cmd;
mod client_cmd;
mod completion_cmd;
mod config_cmd;
mod control_cmds;
mod copy_cmd;
mod discovery_cmd;
mod do_cmd;
mod events_cmd;
#[cfg(target_os = "linux")]
mod exchange_cmd;
#[allow(
    clippy::expect_used,
    reason = "each step state and the parser establish the value first"
)]
mod flow_cmd;
#[allow(
    clippy::expect_used,
    reason = "each step state and the parser establish the value first"
)]
mod flow_spec;
mod forward_cmd;
mod headless;
mod host_cmd;
mod hosts_cmd;
pub mod launch;
mod layout_cmd;
mod open_cmd;
mod pair_cmd;
mod poll_profile;
mod read_cmds;
mod remote_install;
mod resolve_cmd;
mod resume_cmd;
pub(crate) mod router;
mod run_cmd;
mod selector;
mod send_cmd;
mod serve_cmd;
mod server;
mod server_logs;
mod service_cmd;
mod session_cmd;
mod sessions_cmd;
mod sliced_wait;
mod surface_cmd;
mod surface_read;
mod terminal_questions;
mod terminfo_cmd;
pub mod tmux_shim;
mod up_cmd;
mod wait_cmd;
mod wait_end_cmd;
mod watch_cmd;
mod worker_state;
mod workspace_spec;

pub const EXIT_OK: i32 = 0;
pub const EXIT_RUNTIME: i32 = 1;
pub const EXIT_TARGET: i32 = 3;
pub const EXIT_TIMEOUT: i32 = 4;
pub const EXIT_UNREACHABLE: i32 = 69;

const TARGET_HELP: &str = "Target: surface id, name, `position:<n>` in its tab, `cmdline:<substr>`, `cwd:<path>`, `surface:<id>`, or `session:<id>` for a session outside the layout";

const VERBS: &[&str] = &[
    "api",
    "app",
    "do",
    "actions",
    "keymap",
    "config",
    "completion",
    "cp",
    "capture",
    "ls",
    "open",
    "read",
    "run",
    "search",
    "ps",
    "ports",
    "status",
    "new",
    "select",
    "split",
    "surface",
    "block",
    "send",
    "ask",
    "up",
    "wait",
    "watch",
    "focus",
    "move",
    "swap",
    "zoom",
    "key",
    "send-key",
    "flow",
    "forward",
    "host",
    "client",
    "hosts",
    "whoami",
    "version",
    "terminfo",
    "resolve",
    "pair",
    "resume",
    "serve",
    "server",
    "session",
    "sessions",
    "window",
    "events",
    "agent",
    "list_panes",
    "read_pane",
    "search_pane",
];

pub fn is_cli_verb(arg: Option<&str>) -> bool {
    matches!(arg, Some(v) if v.starts_with("-S")
        || matches!(v, "--no-prompt" | "--autostart" | "--timeout" | "--color" | "--verbose" | "--client" | "__complete")
        || v.starts_with("--autostart=")
        || v.starts_with("--timeout=")
        || v.starts_with("--color=")
        || v.starts_with("--client=")
        || VERBS.contains(&v))
}

const HELP_VERB: &str = "help";

const EXTERNAL_VERBS: &[(&str, &str)] = &[
    (
        "integrations",
        "List, install or remove agent integrations (list | install | remove)",
    ),
    (
        "hooks",
        "Set up, inspect or remove agent status hooks (setup | status | uninstall)",
    ),
];

pub fn is_help_verb(arg: Option<&str>) -> bool {
    arg == Some(HELP_VERB)
}

pub fn looks_like_unknown_verb(arg: Option<&str>) -> bool {
    matches!(arg, Some(v) if !v.is_empty() && !v.starts_with('-') && !VERBS.contains(&v) && v != HELP_VERB)
}

pub fn unknown_verb_message(verb: &str) -> String {
    format!("paneflow: unknown verb '{verb}'; see `paneflow --help` for the verb list")
}

pub fn call_server(method: &str, params: Value) -> Result<Value, String> {
    server::call(method, params).map_err(|error| error.message)
}

fn verb_rows() -> Vec<(String, String)> {
    use clap::CommandFactory;

    let mut rows: Vec<(String, String)> = Cli::command()
        .get_subcommands()
        .filter(|command| command.get_name() != HELP_VERB && !command.is_hide_set())
        .map(|command| {
            let names = std::iter::once(command.get_name())
                .chain(command.get_all_aliases())
                .collect::<Vec<_>>()
                .join(", ");
            let about = command
                .get_about()
                .map(|about| about.to_string())
                .unwrap_or_default();
            (names, about)
        })
        .collect();
    rows.extend(
        EXTERNAL_VERBS
            .iter()
            .map(|(name, about)| ((*name).to_string(), (*about).to_string())),
    );
    rows
}

fn aligned_rows(rows: &[(String, String)]) -> String {
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0);
    rows.iter()
        .map(|(label, about)| format!("  {label:<width$}  {about}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Desktop,
    Headless,
}

pub fn global_help(version: &str, macos: bool, edition: Edition) -> String {
    let (secondary, alt) = if macos {
        ("Cmd", "Option")
    } else {
        ("Ctrl", "Alt")
    };
    let verbs = aligned_rows(&verb_rows());
    use clap::CommandFactory as _;

    let mut option_rows: Vec<_> = Cli::command()
        .get_arguments()
        .filter(|argument| !argument.is_hide_set())
        .filter_map(|argument| {
            let about = argument.get_help()?.to_string();
            let short = argument.get_short().map(|short| format!("-{short}"));
            let long = argument.get_long().map(|long| format!("--{long}"));
            let mut label = short.into_iter().chain(long).collect::<Vec<_>>().join(", ");
            if label.is_empty() {
                return None;
            }
            if let Some(names) = argument.get_value_names() {
                for name in names {
                    label.push_str(&format!(" <{name}>"));
                }
            }
            Some((label, about))
        })
        .collect();
    option_rows.extend([
        ("-h, --help".into(), "Print this help message".into()),
        ("-v, --version".into(), "Print version".into()),
    ]);
    let options = aligned_rows(&option_rows);
    let keybindings = aligned_rows(&[
        (
            format!("{secondary}+Shift+D/E"),
            "Split horizontal/vertical".to_string(),
        ),
        (format!("{secondary}+Shift+W"), "Close pane".to_string()),
        (format!("{alt}+Arrow"), "Focus adjacent pane".to_string()),
        (format!("{secondary}+Shift+N"), "New workspace".to_string()),
        ("Ctrl+Tab".to_string(), "Next workspace".to_string()),
        (
            format!("{secondary}+1-9"),
            "Switch to workspace N".to_string(),
        ),
    ]);
    let (update_option, keybindings) = match edition {
        Edition::Desktop => (
            "\x20 --update-and-exit  Check for an update and exit (CI harness)\n",
            format!("Keybindings:\n{keybindings}\n\n"),
        ),
        Edition::Headless => ("", String::new()),
    };
    format!(
        "Paneflow {version} - native terminal workspace for coding agents\n\
         \n\
         Usage: paneflow [OPTIONS]\n\
         \x20      paneflow <VERB> [ARGS]\n\
         \x20      paneflow help\n\
         \n\
         Verbs:\n\
         {verbs}\n\
         \n\
         Run `paneflow <VERB> --help` for a verb's options.\n\
         \n\
         Options:\n\
         {options}\n\
         {update_option}\n\
         Agent workflow:\n\
         \x20 Launch Claude Code, Codex, opencode, Pi, or any CLI agent in panes\n\
         \x20 Run `paneflow integrations install <agent>` for status hooks and the conductor skill\n\
         \n\
         {keybindings}Config paths and IPC endpoints are documented in the README.\n\
         https://github.com/arthjean/paneflow"
    )
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, Default)]
enum ColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Parser, Debug)]
#[command(
    name = "paneflow",
    version,
    about = "Drive a running Paneflow instance from the shell",
    subcommand_required = false,
    arg_required_else_help = false
)]
struct Cli {
    #[arg(
        short = 'S',
        value_name = "SERVER",
        help = "Use a server URL or saved host label instead of PANEFLOW_SERVER"
    )]
    server: Option<String>,
    #[arg(
        long,
        global = true,
        help = "Fail if an SSH connection needs an answer"
    )]
    no_prompt: bool,
    #[arg(long, global = true, num_args = 0..=1, require_equals = true, default_missing_value = "true", help = "Start a missing local server, or use --autostart=false to leave it stopped")]
    autostart: Option<bool>,
    #[arg(long, value_name = "DURATION", value_parser = control_timeout, help = "Before the command, limit each control connection and non-streaming request")]
    timeout: Option<std::time::Duration>,
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        help = "Choose when to color human-readable output"
    )]
    color: ColorMode,
    #[arg(long, global = true, action = clap::ArgAction::Count, help = "Print connection diagnostics, or repeat to include method names")]
    verbose: u8,
    #[arg(
        long,
        value_name = "CLIENT",
        help = "Before the command, select the client to inspect or ask to perform an action"
    )]
    client: Option<String>,
    #[command(subcommand)]
    command: Option<Commands>,
}

fn control_timeout(value: &str) -> Result<std::time::Duration, String> {
    let duration = do_cmd::parse_duration(value).map_err(|error| error.message)?;
    if duration.is_zero() || std::time::Instant::now().checked_add(duration).is_none() {
        return Err("the timeout must be a positive, representable duration".into());
    }
    Ok(duration)
}

#[derive(Subcommand, Debug)]
enum ServerCommand {
    #[command(about = "Print the running server's identity, addresses, configuration and uptime")]
    Status {
        #[arg(
            long,
            conflicts_with = "human",
            help = "Print the server.status result as JSON, the default"
        )]
        json: bool,
        #[arg(long, help = "Print a short summary for a person")]
        human: bool,
    },
    #[command(
        about = "Start the local server, or leave the one already running as it is",
        mut_arg("json", |json| json.help("Print the status of the server as JSON")),
        long_about = "Start the server of this PANEFLOW_HOME in the background. If it already runs, this command succeeds and leaves it as it is. It starts the server even where PANEFLOW_AUTOSTART is off.\n\nThe options apply only to a new server. A running server keeps its own until it restarts, and the command names the ones it did not apply.",
        after_help = "Example:\n  paneflow server start --env RUST_BACKTRACE=1 -- --exit-empty --log-level debug"
    )]
    Start(host_cmd::StartArgs),
    #[command(about = "Stop the local server and end all running programs")]
    Stop(StopArgs),
    #[command(about = "Print the log of the server started in the background")]
    Logs(server_logs::LogsArgs),
    #[command(about = "Manage the server's built-in Tailscale node")]
    Tailscale {
        #[command(subcommand)]
        action: TailscaleCommand,
        #[arg(long, global = true, help = "Print the resulting state as JSON")]
        json: bool,
    },
    #[command(about = "Restart the local server and resume programs that report Program Resume")]
    Restart(Confirmation),
    #[command(
        about = "Start the local server automatically and restart it after a failure",
        long_about = "Set up the local server under your account. On Windows it starts when you log in, without administrator rights. To start it before login, run paneflow server install --boot as an administrator. Windows must allow your account to log on as a service. On Linux it starts with the machine by default and restarts after a failure up to 5 times in 5 minutes. The app and every paneflow command then use this server. Running the command again changes nothing.\n\nWith the address of a Linux machine you reach over ssh, install the Paneflow server there, set it up as a service of that account, and save it in your list of servers. Every step asks first, unless you pass --yes. Run the same command again to finish an installation that was cut off, or to update the server. Passwords go to ssh and sudo, and are never kept.\n\nOn Linux with systemd, starting with the machine needs lingering, a systemd setting of your account. Some systems let only an administrator turn it on: the command then prints what to run.\n\nExamples:\n  paneflow server install\n  paneflow server install --user\n  paneflow server install -- --log-level debug\n  paneflow server install ssh://dev@studio\n  paneflow server install ssh://dev@studio --label Studio --yes"
    )]
    Install(service_cmd::InstallArgs),
    #[command(
        about = "Undo `paneflow server install`, stop the server and keep your data",
        long_about = "Remove the service that `paneflow server install` set up. This stops the server and ends everything running in your workspaces. Your workspaces, settings and saved text stay."
    )]
    Uninstall(service_cmd::UninstallArgs),
    #[command(hide = true, about = "Run the server for the service manager")]
    Run(service_cmd::RunArgs),
    #[cfg(target_os = "linux")]
    #[command(hide = true, about = "Exchange two folders in one step")]
    Exchange {
        one: std::path::PathBuf,
        other: std::path::PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum TailscaleCommand {
    #[command(about = "Serve the API over the tailnet")]
    On {
        #[arg(
            long,
            value_name = "NAME",
            help = "Name of the tailnet device when this call starts the node"
        )]
        hostname: Option<String>,
        #[arg(
            long,
            value_name = "URL",
            help = "Register a node this call starts with this control server, such as Headscale"
        )]
        control_url: Option<String>,
        #[arg(
            long,
            help = "Allow any caller the tailnet admits, instead of only this node's owner"
        )]
        allow_tailnet_members: bool,
        #[arg(
            long,
            help = "Also let commands and apps on this computer reach tailnet hosts through the node"
        )]
        outbound: bool,
        #[arg(
            long,
            value_name = "TAG",
            help = "Advertise this ACL tag, written tag:name, when this call enrolls a new node (repeatable)"
        )]
        advertise_tag: Vec<String>,
        #[arg(
            long,
            value_name = "FILE",
            help = "Enroll a new node with the one-time auth key read from this file, or from '-' for standard input"
        )]
        auth_key_file: Option<std::path::PathBuf>,
    },
    #[command(about = "Stop serving the API over the tailnet")]
    Off,
    #[command(about = "Request a Tailscale sign-in link")]
    Login,
    #[command(about = "Sign out of Tailscale and stop serving the tailnet")]
    Logout,
    #[command(about = "Rename the enabled Tailscale node")]
    Rename {
        #[arg(value_name = "NAME", help = "The new name of the tailnet device")]
        hostname: String,
    },
    #[command(about = "Show the state of the built-in Tailscale node")]
    Status,
    #[command(about = "Show a QR code and the address that connect another tailnet device")]
    Pair,
}

#[derive(clap::Args, Debug)]
struct Confirmation {
    #[arg(long, help = "End all running programs without prompting")]
    yes: bool,
}

#[derive(clap::Args, Debug)]
struct StopArgs {
    #[command(flatten)]
    confirmation: Confirmation,
    #[arg(
        long,
        help = "Stop only when no program runs and no other client is connected; asks nothing, and exits 1 when the server is in use"
    )]
    if_idle: bool,
    #[arg(
        long,
        help = "Also delete the saved layout, terminal text and resume records, so the next server starts empty"
    )]
    discard: bool,
    #[arg(
        long,
        value_name = "DIR",
        help = "Stop the server of this state home (defaults to PANEFLOW_HOME or ~/.paneflow)"
    )]
    state_dir: Option<std::path::PathBuf>,
}

#[derive(Subcommand, Debug)]
enum ReadCommand {
    #[command(about = "Show what each shortcut does")]
    Keymap(config_cmd::KeymapArgs),
    #[command(alias = "list_panes", about = "List the panes of the active workspace")]
    Ls {
        #[arg(long, help = "Human-readable table instead of the default JSON")]
        human: bool,
        #[arg(
            long,
            conflicts_with_all = ["human", "quiet", "short"],
            help = "Print the listing as JSON, the default"
        )]
        json: bool,
        #[arg(
            long,
            short,
            conflicts_with = "human",
            help = "Print only pane IDs, one per line"
        )]
        quiet: bool,
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", help = "Print the table with short IDs")]
        short: Option<bool>,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            default_value = "workspace",
            help = "From inside a Paneflow pane, the listing covers that pane's workspace. `all` lists every workspace. A session outside the layout has no surface id: name it with `session:<id>`"
        )]
        scope: String,
    },
    #[command(alias = "read_pane", about = "Print a pane's scrollback")]
    Read {
        #[arg(
            help = TARGET_HELP
        )]
        target: String,
        #[arg(long, help = "Number of trailing lines (server clamps to 1..4000)")]
        lines: Option<u64>,
        #[arg(long, help = "Offset from the end of the buffer")]
        offset: Option<u64>,
        #[arg(
            long,
            help = "Emit the `{text, lines, total_lines, eof}` envelope as JSON"
        )]
        json: bool,
        #[arg(
            long,
            value_name = "FORMAT",
            conflicts_with_all = ["lines", "offset", "json"],
            help = "Print every line kept and the screen in this format. `vt` keeps colors and links as escape sequences, `html` is a fragment safe to put in a page, `replay` is the escape sequences that show the same screen in a new terminal of the same size"
        )]
        format: Option<read_cmds::WholeFormat>,
        #[arg(long, hide = true)]
        raw: bool,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            help = "Where the target is looked up. By default the calling pane's workspace, then every other one. `workspace` stops at the calling pane's workspace; `all` weighs every workspace equally"
        )]
        scope: Option<String>,
    },
    #[command(
        alias = "search_pane",
        about = "Search a pane's scrollback for a substring/pattern"
    )]
    Search {
        #[arg(
            help = TARGET_HELP
        )]
        target: String,
        #[arg(help = "Pattern to search for")]
        pattern: String,
        #[arg(long, help = "Cap the number of matches (server clamps to 1..1000)")]
        max: Option<u64>,
        #[arg(
            long,
            alias = "raw",
            help = "Print `<line>: <text>` lines instead of the default JSON"
        )]
        human: bool,
        #[arg(
            long,
            conflicts_with = "human",
            help = "Print the `{matches, truncated}` reply as JSON, the default"
        )]
        json: bool,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            help = "Where the target is looked up. By default the calling pane's workspace, then every other one. `workspace` stops at the calling pane's workspace; `all` weighs every workspace equally"
        )]
        scope: Option<String>,
    },
    #[command(about = "List running agents across the fleet (pid, tool, state, pane)")]
    Ps {
        #[arg(
            long,
            help = "Emit the `{agents:[…]}` envelope as JSON instead of a table"
        )]
        json: bool,
    },
    #[command(
        about = "List the TCP ports a pane's programs listen on, on the machine the pane runs on",
        after_help = "Examples:\n  paneflow ports backend\n  paneflow -S studio ports 7 --json"
    )]
    Ports {
        #[arg(help = TARGET_HELP)]
        target: String,
        #[arg(
            long,
            help = "Emit the `{status, ports, processes}` reply as JSON instead of a table"
        )]
        json: bool,
    },
    #[command(about = "Read one surface's agent state (thinking / waiting / idle / errored / …)")]
    Status {
        #[arg(
            help = TARGET_HELP
        )]
        target: String,
        #[arg(
            long,
            help = "Emit the status envelope as JSON instead of a one-line summary"
        )]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
enum Commands {
    #[command(
        about = "Print shell completion code",
        after_help = "Example:\n  paneflow completion bash > paneflow.bash"
    )]
    Completion {
        #[command(subcommand)]
        shell: Option<completion_cmd::Shell>,
    },
    #[command(name = "__complete", hide = true)]
    Complete {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    #[command(about = "Open the Paneflow desktop app on this machine")]
    App {
        #[arg(
            value_name = "DIRECTORY",
            help = "Start the application in this directory"
        )]
        directory: Option<std::path::PathBuf>,
    },
    #[command(flatten)]
    Layout(layout_cmd::LayoutCommand),
    #[command(
        about = "Copy files between this machine and a saved server",
        after_help = "  paneflow cp -r ./site studio:/srv/\n  paneflow cp -r studio:/srv/site ./backup"
    )]
    Cp(copy_cmd::CopyArgs),
    #[command(
        about = "Run a program in a terminal",
        after_help = "  paneflow run -- cargo check\n  paneflow run --wait --json -- cargo test\n  paneflow run --split below --ratio 30 -- sleep 30"
    )]
    Run(run_cmd::RunArgs),
    #[command(subcommand, about = "Manage server-owned port and socket forwards")]
    Forward(forward_cmd::ForwardCommand),
    #[command(about = "List, add, remove, or check saved servers")]
    Hosts(hosts_cmd::HostsArgs),
    #[command(about = "Show how the selected server identified this process")]
    Whoami {
        #[arg(long, help = "Print the identity and server information as JSON")]
        json: bool,
    },
    #[command(about = "Print the CLI version and supported API revisions")]
    Version {
        #[arg(long, help = "Print version information as JSON")]
        json: bool,
    },
    #[command(
        about = "Pair a device with this server, or this computer with another server",
        long_about = pair_cmd::ABOUT,
        after_help = pair_cmd::EXAMPLES,
        args_conflicts_with_subcommands = true
    )]
    Pair(pair_cmd::PairArgs),
    #[command(
        subcommand,
        about = "List, describe and call every Paneflow method on the process that owns it"
    )]
    Api(api_cmd::ApiCommand),
    #[command(
        about = "Run a Lua script against Paneflow: a file, -e '<chunk>' or - for stdin",
        long_about = "Run a Lua 5.4 script in this process against Paneflow. The script reaches every method as paneflow.<namespace>.<method>{...}, reacts to events with paneflow.on and paneflow.wait, sets timers with paneflow.after and paneflow.every, and runs programs with paneflow.exec.\n\nkey=value pairs after the script fill paneflow.args, typed by spelling (n=2 is a number, on=true a boolean). A returned value is printed as one line of JSON. An error prints `Error: <message>` and exits 1; paneflow.stop(n) exits n; Ctrl-C exits 130.\n\nExamples:\n  paneflow do ./split.lua\n  paneflow do -e 'return paneflow.surface.list()'\n  echo 'return paneflow.args.n * 2' | paneflow do - n=21\n\nA name instead of a script runs that action of init.lua on the worker. With --wait it waits at most that long: an action still running prints `running <run_id>` and exits 4, and `paneflow do --resume <run_id>` keeps waiting.\n\n  paneflow do deploy env=prod --wait 20s\n  paneflow do --resume 3f2a --wait 20s"
    )]
    Do(do_cmd::DoArgs),
    #[command(
        about = "List the actions init.lua declares, as the worker loaded them",
        long_about = "List the actions init.lua declares, as the worker loaded them: name, title, category and where each is declared. Run one with `paneflow do <name> key=value`.\n\nExamples:\n  paneflow actions\n  paneflow actions --json"
    )]
    Actions {
        #[arg(long, help = "Print the action.list result as JSON")]
        json: bool,
    },
    #[command(
        subcommand,
        about = "Reload or check init.lua, the Lua configuration the worker runs"
    )]
    Config(config_cmd::ConfigCommand),
    #[command(
        subcommand,
        about = "Install and check Paneflow's terminal description"
    )]
    Terminfo(terminfo_cmd::TerminfoCommand),
    #[command(
        about = "Open files in a new pane, and addresses in the browser of the window",
        long_about = "Open files in a new pane using the server's file opener, and http, https, mailto and paneflow:// addresses on the computer of the Paneflow window.\n\nThe window that shows this pane opens the addresses. Name another one with --client before the command. When a sign-in page comes back to a port of this machine, a window on another computer listens on the same port until the sign-in is over."
    )]
    Open {
        #[arg(
            required = true,
            value_name = "PATH|URL",
            help = "Files and addresses to open"
        )]
        paths: Vec<std::path::PathBuf>,
        #[arg(long = "from", value_name = "PANE", help = TARGET_HELP)]
        opener: Option<String>,
        #[arg(
            long = "with",
            value_name = "VARIANT",
            help = "Open with this surface type variant instead of the default for the file"
        )]
        variant: Option<String>,
        #[arg(
            long,
            default_value_t = 0,
            help = "Which of the files to show first, counted from 0 in the order given"
        )]
        index: usize,
        #[arg(
            long,
            value_parser = ["horizontal", "vertical"],
            help = "How to split the pane the file opens beside"
        )]
        direction: Option<String>,
    },
    #[command(flatten)]
    Readout(ReadCommand),
    #[command(about = "Create a new workspace")]
    New(session_cmd::NewWorkspace),
    #[command(about = "Select a workspace")]
    Select {
        #[arg(
            value_name = "WORKSPACE",
            help = "Zero-based workspace index, name, `position:<n>` counted from 1, or `workspace:<id>`"
        )]
        workspace: String,
    },
    #[command(
        about = "Find workspaces, tabs, surfaces or clients by id, name or position and print their ids",
        after_help = "An id wins over a name, and a name over the end of a long id. A number is an id or a whole name, never the start of a name. Exits with 3 when a target names nothing, or several things, which it then lists.\n\nExamples:\n  paneflow resolve api\n  paneflow resolve --kind tab --workspace api position:2\n  paneflow -S studio resolve --kind surface 'cmdline:claude' --json"
    )]
    Resolve(resolve_cmd::ResolveArgs),
    #[command(about = "Split the active pane horizontally or vertically")]
    Split(Box<run_cmd::SplitArgs>),
    #[command(
        about = "Inject text into a pane WITHOUT submitting it (human-in-loop)",
        long_about = "Inject text into a pane WITHOUT submitting it (human-in-loop).\n\nThe text is written verbatim with no trailing newline so the user/agent reviews and presses Enter themselves - unless `--submit` is passed explicitly.\n\nA pane that shows a document takes no input: the command writes nothing and exits with 3. With `--broadcast`, that pane is listed in `failed`."
    )]
    Send {
        #[command(flatten)]
        input: send_cmd::InputArgs,
        #[arg(
            long,
            help = "Send to EVERY pane matching the target (a multi-match selector is an error without this flag). Prints a `{sent, failed}` report"
        )]
        broadcast: bool,
        #[arg(
            long,
            help = "Submit the text (append a carriage return). Explicit opt-in: this is the ONLY way the CLI ever submits on the user's behalf"
        )]
        submit: bool,
        #[arg(
            long,
            help = "Force bracketed-paste delivery: the text is wrapped in `ESC[200~`/`ESC[201~` and, with `--submit`, the carriage return is sent separately after a calibrated delay so a TUI agent does not swallow it (EP-001). `--submit` toward an agent pane enables this automatically; pass `--paste` to force it (e.g. toward a shell) or `--paste` alone to wrap a non-submitted inject"
        )]
        paste: bool,
        #[arg(
            long,
            value_name = "PATH",
            help = "Ask the agent to write its complete result to this file and print `REPORT_DONE <path>` after the file is fully written. The path is resolved relative to the caller's current directory"
        )]
        report_file: Option<String>,
        #[arg(
            long,
            help = "Write even when the target agent waits for a decision (permission, menu, question) or no longer runs in the foreground. The forced write is logged by the instance"
        )]
        force: bool,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            conflicts_with_all = ["session", "window"],
            help = "Where the target is looked up. By default the calling pane's workspace, then every other one. `workspace` stops at the calling pane's workspace; `all` weighs every workspace equally"
        )]
        scope: Option<String>,
    },
    #[command(
        about = "Ask the user a question in the Paneflow window and print the answer",
        long_about = "Ask the user a question in the Paneflow window and print the answer.\n\nWithout --option the user types a line; with options the user picks one, or several with --multiple, each printed on its own line. It waits 20s by default; past --timeout it prints `pending <id>` and exits 4, and `paneflow ask --resume <id>` keeps waiting. A pane can resume only a question it asked itself.\n\nExamples:\n  paneflow ask \"Deploy now?\" --option yes --option no\n  paneflow ask \"Branch name?\" --timeout 2m\n  paneflow ask --resume 7"
    )]
    Ask(ask_cmd::AskArgs),
    #[command(
        visible_alias = "send-key",
        about = "Send a named keystroke (e.g. `escape`, `ctrl-c`, `tab`) to a pane",
        long_about = "Send a named keystroke (e.g. `escape`, `ctrl-c`, `tab`) to a pane.\n\nKeystrokes that would submit a line (`enter`, `ctrl-m`, `ctrl-j`) are refused - submission is exclusive to `send --submit`.\n\nA pane that shows a document takes no key: the command writes nothing and exits with 3."
    )]
    Key {
        #[command(flatten)]
        input: send_cmd::InputArgs,
        #[arg(long, help = "Key event, press when omitted")]
        action: Option<send_cmd::Action>,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            conflicts_with_all = ["session", "window"],
            help = "Where the target is looked up. By default the calling pane's workspace, then every other one. `workspace` stops at the calling pane's workspace; `all` weighs every workspace equally"
        )]
        scope: Option<String>,
    },
    #[command(
        subcommand,
        about = "Run a declarative agent DAG from a `flow.toml` (orchestration engine)"
    )]
    Flow(FlowCommand),
    #[command(
        about = "Spawn a declarative agent workspace from a TOML file (\"compose for agents\")"
    )]
    Up {
        #[arg(help = "Path to a `paneflow.workspace.toml` spec")]
        file: String,
        #[arg(
            long,
            help = "Validate + print the resolved plan without touching the instance"
        )]
        dry_run: bool,
    },
    #[command(about = "Wait for a target to end, or for terminal output with --match")]
    Wait(Box<wait_cmd::WaitArgs>),
    #[command(
        subcommand,
        about = "Start, inspect or stop the detached local host that owns terminal sessions for this PANEFLOW_HOME (no running GUI needed)"
    )]
    Host(host_cmd::HostCommand),
    #[command(
        subcommand,
        about = "List the clients of the server, inspect one, or ask one to run an action"
    )]
    Client(client_cmd::ClientCommand),
    #[command(subcommand, about = "List and manage workspaces")]
    Session(session_cmd::SessionCommand),
    #[command(subcommand, about = "List and manage workspace tabs")]
    Window(session_cmd::WindowCommand),
    #[command(
        subcommand,
        about = "Show why each program did or did not come back after a lost session, and check your resume rules"
    )]
    Resume(resume_cmd::ResumeCommand),
    #[command(
        subcommand,
        about = "Start, inspect or stop the per-home worker that owns agent activity and serves Controllers"
    )]
    Serve(serve_cmd::ServeCommand),
    #[command(
        subcommand,
        about = "Inspect, start, stop, restart, or install the Paneflow server"
    )]
    Server(ServerCommand),
    #[command(
        about = "Read the worker's session projection as a Controller: a bootstrap carrying its advertised capabilities, then one frame per reduced transition"
    )]
    Sessions {
        #[command(subcommand)]
        command: Option<sessions_cmd::SessionsCommand>,
        #[arg(
            long,
            help = "Stay connected and print one frame per transition, reconnecting to a worker that restarts"
        )]
        follow: bool,
        #[arg(long, help = "Emit JSON lines instead of a human table")]
        json: bool,
    },
    #[command(
        about = "Follow the worker's numbered event log: one line per event with its seq, type and ids, reconnecting across a worker restart"
    )]
    Events {
        #[arg(long, help = "Print one JSON object per event instead of a line")]
        json: bool,
        #[arg(
            long,
            value_name = "TYPES",
            help = "Only these event types, comma-separated: exact names or a family such as terminal.*"
        )]
        types: Vec<String>,
        #[arg(
            long,
            value_name = "SEQ",
            help = "Replay the events after this seq first"
        )]
        since: Option<u64>,
        #[arg(
            long,
            value_name = "ID",
            help = "Only events about this layout workspace id"
        )]
        workspace_id: Option<u64>,
        #[arg(
            long,
            conflicts_with = "workspace_id",
            help = "Also follow live client events from the server"
        )]
        all: bool,
    },
    #[command(about = "Stream lifecycle events from the running instance as JSONL (EP-002)")]
    Watch {
        #[arg(
            long,
            help = "Only stream events for this pane (selector). Omit for all panes"
        )]
        surface: Option<String>,
        #[arg(
            long = "type",
            value_name = "TYPE",
            help = "Only stream these event types (repeatable). Omit for all types"
        )]
        types: Vec<String>,
        #[arg(
            long,
            help = "Hide subscription protocol frames and print user events only"
        )]
        events_only: bool,
    },
}

#[derive(Subcommand, Debug)]
enum FlowCommand {
    #[command(
        about = "Execute (or validate with --dry-run) a flow file against the running instance. Spawns panes, waits on `ready` barriers, feeds steps - submission only with explicit `submit = true`"
    )]
    Run {
        #[arg(help = "Path to a `flow.toml`")]
        file: String,
        #[arg(
            long,
            help = "Validate + print the resolved plan without touching the instance"
        )]
        dry_run: bool,
        #[arg(
            long,
            help = "Final machine-readable report on stdout (live transitions move to stderr)"
        )]
        json: bool,
        #[arg(
            long,
            value_parser = ["workspace", "all"],
            help = "Where a `send` step looks up a pane the flow did not spawn. By default the calling pane's workspace, then every other one. `workspace` stops at the calling pane's workspace; `all` weighs every workspace equally"
        )]
        scope: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum SplitDir {
    #[value(name = "horizontal", alias = "h")]
    Horizontal,
    #[value(name = "vertical", alias = "v")]
    Vertical,
}

impl SplitDir {
    fn as_ipc(self) -> &'static str {
        match self {
            SplitDir::Horizontal => "horizontal",
            SplitDir::Vertical => "vertical",
        }
    }
}

#[derive(Debug)]
pub struct CliError {
    pub code: i32,
    pub message: String,
}

impl CliError {
    pub fn runtime(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_RUNTIME,
            message: message.into(),
        }
    }

    pub fn target(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_TARGET,
            message: message.into(),
        }
    }
}

pub fn dial_stdio() -> i32 {
    match server::dial_stdio() {
        Ok(()) => EXIT_OK,
        Err(error) => {
            eprintln!("paneflow: {error}");
            EXIT_RUNTIME
        }
    }
}

pub fn run() -> i32 {
    run_edition(Edition::Headless)
}

fn run_edition(edition: Edition) -> i32 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return e.exit_code();
        }
    };

    let Some(mut command) = cli.command else {
        if cli.server.is_some() {
            eprintln!("paneflow: -S requires a command");
            return EXIT_TARGET;
        }
        return EXIT_OK;
    };

    match &command {
        Commands::Completion { shell } => return completion_cmd::emit(*shell),
        Commands::Complete { words } => return completion_cmd::complete(words),
        Commands::Version { json } => {
            return match discovery_cmd::version(*json) {
                Ok(code) => code,
                Err(error) => {
                    eprintln!("paneflow: {}", error.message);
                    error.code
                }
            };
        }
        _ => {}
    }
    if cli.client.is_some()
        && !matches!(
            &command,
            Commands::Client(
                client_cmd::ClientCommand::Inspect { .. }
                    | client_cmd::ClientCommand::Perform { .. }
            ) | Commands::Api(api_cmd::ApiCommand::Call { .. })
        )
    {
        eprintln!("paneflow: --client requires client inspect, client perform, or api call");
        return EXIT_TARGET;
    }
    if let Commands::App { directory } = command {
        if cli.server.is_some() {
            eprintln!("paneflow: -S cannot target a local-only command");
            return EXIT_TARGET;
        }
        return match launch::open_desktop(edition, directory.as_deref()) {
            Ok(()) => EXIT_OK,
            Err(error) => {
                eprintln!("paneflow: {}", error.message);
                error.code
            }
        };
    }
    server::set_no_prompt(cli.no_prompt);
    server::set_connection_options(cli.autostart, cli.timeout);
    server::set_output_options(cli.color, cli.verbose);

    let distinct_connection_error = matches!(
        &command,
        Commands::Run(_)
            | Commands::Cp(_)
            | Commands::Layout(
                layout_cmd::LayoutCommand::Capture(_)
                    | layout_cmd::LayoutCommand::Move(_)
                    | layout_cmd::LayoutCommand::Swap(_)
                    | layout_cmd::LayoutCommand::Zoom(_)
                    | layout_cmd::LayoutCommand::Block(_)
            )
            | Commands::Session(_)
            | Commands::Window(_)
    );
    let connection_error = |mut error: CliError| {
        if distinct_connection_error && error.code == EXIT_RUNTIME {
            error.code = EXIT_UNREACHABLE;
        }
        error
    };
    if let Some(target) = cli.server {
        if matches!(
            command,
            Commands::Host(_)
                | Commands::Terminfo(_)
                | Commands::Server(
                    ServerCommand::Start(_)
                        | ServerCommand::Stop(_)
                        | ServerCommand::Restart(_)
                        | ServerCommand::Logs(_)
                        | ServerCommand::Install(_)
                        | ServerCommand::Uninstall(_)
                        | ServerCommand::Run(_)
                )
                | Commands::Serve(_)
                | Commands::Pair(pair_cmd::PairArgs { link: Some(_), .. })
                | Commands::Resume(resume_cmd::ResumeCommand::Rules { .. })
                | Commands::Config(config_cmd::ConfigCommand::Check { .. })
        ) {
            eprintln!("paneflow: -S cannot target a local-only command");
            return EXIT_TARGET;
        }
        let connection_code = if distinct_connection_error {
            EXIT_UNREACHABLE
        } else {
            EXIT_TARGET
        };
        if let Err(error) = server::select(&target, connection_code) {
            eprintln!("paneflow: {}", error.message);
            return connection_error(error).code;
        }
    }

    if let Commands::Api(command) = command {
        return match api_cmd::run(command, cli.client.as_deref()) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Do(args) = command {
        return do_cmd::run(args);
    }

    if let Commands::Ask(args) = command {
        return match ask_cmd::run(&args, &poll_profile::PollProfile::for_this_build()) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Actions { json } = command {
        return match config_cmd::actions(json) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Config(command) = command {
        return match config_cmd::run(command) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Host(command) = command {
        return match host_cmd::run(command) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Terminfo(command) = command {
        return match terminfo_cmd::run(command) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("paneflow: {}", error.message);
                error.code
            }
        };
    }

    if let Commands::Client(command) = command {
        return match client_cmd::run(command, cli.client) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Resume(command) = command {
        return match resume_cmd::run(command) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Serve(command) = command {
        return match serve_cmd::run(command) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Events {
        json,
        types,
        since,
        workspace_id,
        all,
    } = command
    {
        return match events_cmd::run(&types, since, workspace_id, all, json) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Sessions {
        command,
        follow,
        json,
    } = command
    {
        return match sessions_cmd::run(command, follow, json) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                e.code
            }
        };
    }

    if let Commands::Open { paths, .. } = &mut command {
        let opened = open_cmd::take_addresses(paths).and_then(|pages| {
            if pages.is_empty() {
                Ok(())
            } else {
                open_cmd::open(&pages, cli.client, server::verbose(1))
            }
        });
        match opened {
            Ok(()) if paths.is_empty() => return EXIT_OK,
            Ok(()) => {}
            Err(e) => {
                eprintln!("paneflow: {}", e.message);
                return e.code;
            }
        }
    }

    let result = match command {
        Commands::Server(command) => server::run(command),
        command => (if distinct_connection_error {
            server::server_for_command()
        } else {
            server::server()
        })
        .map_err(connection_error)
        .and_then(|client| dispatch(command, client)),
    };

    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("paneflow: {}", e.message);
            e.code
        }
    }
}

const CLIENT_NAME: &str = "paneflow-cli";

fn dispatch(command: Commands, client: &server::Server) -> Result<i32, CliError> {
    match command {
        Commands::Layout(command) => layout_cmd::run(client, command),
        Commands::Cp(args) => copy_cmd::run(client, args),
        Commands::Run(args) => run_cmd::run(client, args),
        Commands::Forward(command) => forward_cmd::run(client, command),
        Commands::Open {
            paths,
            opener,
            variant,
            index,
            direction,
        } => {
            let surface_id = match opener {
                Some(opener) => Some(serde_json::json!(selector::resolve_in_layout(
                    client, &opener
                )?)),
                None => std::env::var("PANEFLOW_SURFACE_ID")
                    .ok()
                    .and_then(|id| id.parse::<u64>().ok())
                    .map(|id| serde_json::json!(id)),
            };
            let items = paths
                .into_iter()
                .map(|path| {
                    let path = std::path::absolute(path)
                        .map_err(|error| CliError::runtime(error.to_string()))?;
                    let path = path
                        .to_str()
                        .ok_or_else(|| CliError::runtime("the file path is not UTF-8"))?;
                Ok(serde_json::json!({"path":path, "host_id":paneflow_host::machine::host_id()}))
                })
                .collect::<Result<Vec<_>, CliError>>()?;
            let opened = client.call("surface.open", serde_json::json!({
                "surface_id":surface_id, "with":variant, "items":items, "index":index, "direction":direction,
            }))?;
            print_json(&opened)?;
            Ok(EXIT_OK)
        }
        Commands::Readout(ReadCommand::Keymap(args)) => config_cmd::keymap(client, args),
        Commands::Readout(ReadCommand::Ls {
            human,
            json: _,
            quiet,
            short,
            scope,
        }) => read_cmds::ls(
            client,
            read_cmds::ListOptions {
                format: if quiet {
                    read_cmds::ListFormat::Ids(short.unwrap_or(false))
                } else if human || short.is_some() {
                    read_cmds::ListFormat::Table(short.unwrap_or(true))
                } else {
                    read_cmds::ListFormat::Json
                },
                reach: selector::Reach::from_scope(Some(&scope)),
            },
        ),
        Commands::Readout(ReadCommand::Read {
            target,
            lines,
            offset,
            json,
            format,
            raw: _,
            scope,
        }) => {
            let reach = selector::Reach::from_scope(scope.as_deref());
            match format {
                Some(format) => read_cmds::read_whole(client, &target, format, reach),
                None => read_cmds::read(
                    client,
                    &target,
                    &read_cmds::ReadOptions {
                        lines,
                        offset,
                        json,
                        reach,
                    },
                ),
            }
        }
        Commands::Readout(ReadCommand::Search {
            target,
            pattern,
            max,
            human,
            json: _,
            scope,
        }) => read_cmds::search(
            client,
            &target,
            &pattern,
            &read_cmds::SearchOptions {
                max,
                format: if human {
                    read_cmds::SearchFormat::Lines
                } else {
                    read_cmds::SearchFormat::Json
                },
                reach: selector::Reach::from_scope(scope.as_deref()),
            },
        ),
        Commands::Readout(ReadCommand::Ps { json }) => read_cmds::ps(client, json),
        Commands::Readout(ReadCommand::Ports { target, json }) => {
            read_cmds::ports(client, &target, json)
        }
        Commands::Readout(ReadCommand::Status { target, json }) => {
            read_cmds::status(client, &target, json)
        }
        Commands::New(args) => session_cmd::create_workspace(client, args, true),
        Commands::Select { workspace } => control_cmds::select(client, &workspace),
        Commands::Resolve(args) => resolve_cmd::run(client, args),
        Commands::Split(args) => run_cmd::split(client, *args),
        Commands::Send {
            input,
            broadcast,
            submit,
            paste,
            report_file,
            force,
            scope,
        } => {
            let (target, text, target_scope) = input.split();
            send_cmd::send(
                client,
                &target,
                &text,
                send_cmd::SendOptions {
                    broadcast,
                    submit,
                    paste,
                    force,
                    reach: selector::Reach::from_scope(scope.as_deref()),
                    target_scope: target_scope.as_ref(),
                    ..send_cmd::SendOptions::polled_by(&poll_profile::PollProfile::for_this_build())
                },
                report_file.as_deref(),
            )
        }
        Commands::Key {
            input,
            scope,
            action,
        } => {
            let (target, keystroke, target_scope) = input.split();
            send_cmd::key(
                client,
                &target,
                &keystroke,
                selector::Reach::from_scope(scope.as_deref()),
                target_scope.as_ref(),
                action.map(Into::into),
            )
        }
        Commands::Flow(FlowCommand::Run {
            file,
            dry_run,
            json,
            scope,
        }) => flow_cmd::run(
            client,
            &file,
            dry_run,
            json,
            selector::Reach::from_scope(scope.as_deref()),
            poll_profile::PollProfile::for_this_build(),
        ),
        Commands::Up { file, dry_run } => up_cmd::up(client, &file, dry_run),
        Commands::Wait(args) => wait_cmd::command(client, *args),
        Commands::Watch {
            surface,
            types,
            events_only,
        } => watch_cmd::watch(client, surface.as_deref(), &types, events_only),
        Commands::App { .. } => Err(CliError::runtime("the desktop launcher was not dispatched")),
        Commands::Api(command) => api_cmd::run(command, None),
        Commands::Ask(args) => ask_cmd::run(&args, &poll_profile::PollProfile::for_this_build()),
        Commands::Do(args) => Ok(do_cmd::run(args)),
        Commands::Actions { json } => config_cmd::actions(json),
        Commands::Config(command) => config_cmd::run(command),
        Commands::Host(command) => host_cmd::run(command),
        Commands::Terminfo(command) => terminfo_cmd::run(command),
        Commands::Hosts(command) => hosts_cmd::run(command, client),
        Commands::Whoami { json } => discovery_cmd::whoami(client, json),
        Commands::Version { json } => discovery_cmd::version(json),
        Commands::Pair(args) => pair_cmd::run(args, client),
        Commands::Client(command) => client_cmd::run(command, None),
        Commands::Session(command) => session_cmd::session(client, command),
        Commands::Window(command) => session_cmd::window(client, command),
        Commands::Resume(command) => resume_cmd::run(command),
        Commands::Completion { shell } => Ok(completion_cmd::emit(shell)),
        Commands::Complete { words } => Ok(completion_cmd::complete(&words)),
        Commands::Serve(command) => serve_cmd::run(command),
        Commands::Server(command) => server::run(command),
        Commands::Sessions {
            command,
            follow,
            json,
        } => sessions_cmd::run(command, follow, json),
        Commands::Events {
            json,
            types,
            since,
            workspace_id,
            all,
        } => events_cmd::run(&types, since, workspace_id, all, json),
    }
}

pub(crate) fn print_json(value: &Value) -> Result<(), CliError> {
    let rendered = serde_json::to_string_pretty(value)
        .map_err(|e| CliError::runtime(format!("failed to render JSON: {e}")))?;
    println!("{rendered}");
    Ok(())
}

pub(crate) fn reject_legacy_error(result: Value) -> Result<Value, CliError> {
    if let Some(message) = result.get("error").and_then(Value::as_str) {
        return Err(CliError::runtime(message.to_string()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_reach_other_machines_and_files_say_what_every_option_does() {
        use clap::CommandFactory;
        fn silent(command: &clap::Command, path: &str, found: &mut Vec<String>) {
            for inner in command
                .get_subcommands()
                .filter(|inner| !inner.is_hide_set() && inner.get_name() != "help")
            {
                let path = format!("{path} {}", inner.get_name());
                if inner.get_about().is_none() {
                    found.push(path.clone());
                }
                found.extend(
                    inner
                        .get_arguments()
                        .filter(|arg| !arg.is_hide_set() && arg.get_help().is_none())
                        .map(|arg| format!("{path} {arg}")),
                );
                silent(inner, &path, found);
            }
        }
        let mut found = Vec::new();
        let mut cli = Cli::command();
        cli.build();
        silent(&cli, "paneflow", &mut found);
        found.retain(|option| {
            ["server", "forward", "hosts", "open"]
                .iter()
                .any(|command| option.starts_with(&format!("paneflow {command}")))
        });
        assert!(found.is_empty(), "without help:\n{}", found.join("\n"));
    }

    #[cfg(unix)]
    #[test]
    fn global_help_lists_every_verb() {
        for macos in [false, true] {
            let help = global_help("0.0.0", macos, Edition::Desktop);
            for verb in VERBS
                .iter()
                .copied()
                .chain(EXTERNAL_VERBS.iter().map(|(verb, _)| *verb))
            {
                assert!(
                    help.lines().any(|line| line.starts_with("  ")
                        && line.split([',', ' ']).any(|word| word == verb)),
                    "`{verb}` missing from --help:\n{help}"
                );
            }
            assert!(help.contains("paneflow help"));
            assert!(
                !help
                    .lines()
                    .any(|line| line.split([',', ' ']).any(|word| word == "mcp")),
                "the removed bridge verb is not listed:\n{help}"
            );
        }
    }

    #[test]
    fn every_clap_verb_is_dispatched_as_a_cli_verb() {
        use clap::CommandFactory;

        for command in Cli::command().get_subcommands() {
            for name in std::iter::once(command.get_name()).chain(command.get_all_aliases()) {
                assert!(is_cli_verb(Some(name)), "`{name}` is not routed to the CLI");
            }
        }
        assert!(!is_cli_verb(Some("mcp")));
        assert!(!is_cli_verb(Some("--version")));
        assert!(!is_cli_verb(None));
    }

    #[test]
    fn help_names_no_permission_setting_and_points_at_the_framed_read() {
        use clap::CommandFactory;

        let mut cli = Cli::command();
        let mut rendered = String::new();
        for name in ["send", "key", "flow", "read"] {
            let mut found = cli.find_subcommand_mut(name).expect(name).clone();
            for sub in found.get_subcommands_mut() {
                rendered.push_str(&sub.render_long_help().to_string());
            }
            rendered.push_str(&found.render_long_help().to_string());
        }
        rendered.push_str(&global_help(
            "0.0.0",
            cfg!(target_os = "macos"),
            Edition::Desktop,
        ));
        assert!(!rendered.contains("PANEFLOW_IPC_"), "{rendered}");
        assert!(!rendered.contains("ipc."), "{rendered}");
        assert!(!rendered.contains("raw text by default"), "{rendered}");
    }

    #[test]
    fn global_help_uses_the_platform_secondary_key() {
        let linux = global_help("0.0.0", false, Edition::Desktop);
        assert!(linux.contains("Ctrl+Shift+D/E"));
        assert!(linux.contains("Ctrl+1-9"));
        assert!(linux.contains("Alt+Arrow"));
        assert!(!linux.contains("Cmd+"));

        let macos = global_help("0.0.0", true, Edition::Desktop);
        assert!(macos.contains("Cmd+Shift+D/E"));
        assert!(macos.contains("Cmd+Shift+W"));
        assert!(macos.contains("Cmd+1-9"));
        assert!(macos.contains("Option+Arrow"));
        assert!(macos.contains("Ctrl+Tab"));
        assert!(!macos.contains("Ctrl+Shift"));
    }

    #[test]
    fn an_unknown_verb_points_to_a_help_that_lists_the_verbs() {
        assert!(looks_like_unknown_verb(Some("sned")));
        let message = unknown_verb_message("sned");
        assert!(message.contains("`paneflow --help`"), "{message}");
        let help = global_help("0.0.0", cfg!(target_os = "macos"), Edition::Desktop);
        assert!(help.contains("\nVerbs:\n"));
        assert!(
            help.lines()
                .any(|line| line.trim_start().starts_with("send "))
        );
        assert!(!looks_like_unknown_verb(Some("help")));
        assert!(is_help_verb(Some("help")));
    }

    #[test]
    fn mcp_tool_names_alias_to_their_verbs() {
        let cli = Cli::try_parse_from(["paneflow", "search_pane", "backend", "needle"])
            .expect("parse search_pane");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Search { .. }))
        ));
        let cli =
            Cli::try_parse_from(["paneflow", "read_pane", "backend"]).expect("parse read_pane");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Read { .. }))
        ));
        let cli = Cli::try_parse_from(["paneflow", "list_panes"]).expect("parse list_panes");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Ls { .. }))
        ));
    }

    #[test]
    fn unknown_verb_detected_but_bare_and_flags_are_not() {
        assert!(looks_like_unknown_verb(Some("blah")));
        assert!(looks_like_unknown_verb(Some("searh")));
        assert!(!looks_like_unknown_verb(Some("search")));
        assert!(!looks_like_unknown_verb(Some("search_pane")));
        assert!(!looks_like_unknown_verb(Some("ls")));
        assert!(!looks_like_unknown_verb(None));
        assert!(!looks_like_unknown_verb(Some("")));
        assert!(!looks_like_unknown_verb(Some("--help")));
        assert!(!looks_like_unknown_verb(Some("-v")));
        assert!(!looks_like_unknown_verb(Some("--update-and-exit")));
    }

    #[test]
    fn ps_parses_with_optional_json_flag() {
        let cli = Cli::try_parse_from(["paneflow", "ps", "--json"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Ps { json: true }))
        ));
        let cli = Cli::try_parse_from(["paneflow", "ps"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Ps { json: false }))
        ));
    }

    #[test]
    fn status_requires_a_target() {
        let err = Cli::try_parse_from(["paneflow", "status"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
        let cli = Cli::try_parse_from(["paneflow", "status", "backend"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Status { .. }))
        ));
    }

    #[test]
    fn send_flags_default_off() {
        let cli = Cli::try_parse_from(["paneflow", "send", "backend", "hi"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Send {
                broadcast: false,
                submit: false,
                paste: false,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["paneflow", "send", "--broadcast", "--submit", "sh", "go"])
            .expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Send {
                broadcast: true,
                submit: true,
                paste: false,
                ..
            })
        ));
        let cli =
            Cli::try_parse_from(["paneflow", "send", "--paste", "agent", "hi"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Send { paste: true, .. })
        ));
        let cli = Cli::try_parse_from([
            "paneflow",
            "send",
            "--report-file",
            "reports/out.md",
            "agent",
            "hi",
        ])
        .expect("parse");
        assert!(
            matches!(cli.command, Some(Commands::Send { report_file: Some(p), .. }) if p == "reports/out.md")
        );
    }

    #[test]
    fn split_target_is_optional() {
        let cli = Cli::try_parse_from(["paneflow", "split", "v"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Split(args)) if args.launch.block.is_none()
        ));
        let cli =
            Cli::try_parse_from(["paneflow", "split", "v", "--target", "backend"]).expect("parse");
        assert!(
            matches!(cli.command, Some(Commands::Split(args)) if args.launch.block.as_deref() == Some("backend"))
        );
    }

    #[test]
    fn key_requires_target_and_keystroke() {
        let err = Cli::try_parse_from(["paneflow", "key", "backend"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
        let cli = Cli::try_parse_from(["paneflow", "key", "backend", "escape"]).expect("parse");
        assert!(matches!(cli.command, Some(Commands::Key { .. })));
    }

    #[test]
    fn wait_idle_and_pattern_parsing() {
        let cli = Cli::try_parse_from([
            "paneflow", "wait", "--match", "agent", "--idle", "--for", "500",
        ])
        .expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Wait(args)) if args.idle && args.pattern.is_none()
                && args.for_time.as_deref() == Some("500")
        ));
        let cli = Cli::try_parse_from([
            "paneflow",
            "wait",
            "--match",
            "a",
            "--idle",
            "--pattern",
            "DONE",
        ])
        .expect("parse");
        assert!(
            matches!(cli.command, Some(Commands::Wait(args)) if args.idle && args.pattern.as_deref() == Some("DONE"))
        );
        let cli = Cli::try_parse_from(["paneflow", "wait", "--match", "a", "--pattern", "DONE"])
            .expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Wait(args)) if !args.idle && args.pattern.is_some()
        ));
        let err = Cli::try_parse_from(["paneflow", "wait", "--match", "a"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn watch_parses_optional_surface_and_repeatable_types() {
        let cli = Cli::try_parse_from(["paneflow", "watch"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Watch { surface: None, .. })
        ));
        let cli = Cli::try_parse_from([
            "paneflow",
            "watch",
            "--surface",
            "backend",
            "--type",
            "ai.stop",
            "--type",
            "ai.notification",
        ])
        .expect("parse");
        match cli.command {
            Some(Commands::Watch {
                surface,
                types,
                events_only,
            }) => {
                assert_eq!(surface.as_deref(), Some("backend"));
                assert_eq!(types, vec!["ai.stop", "ai.notification"]);
                assert!(!events_only);
            }
            other => panic!("expected Watch, got {other:?}"),
        }
    }

    #[test]
    fn watch_parses_events_only() {
        let cli = Cli::try_parse_from(["paneflow", "watch", "--events-only"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Watch {
                events_only: true,
                ..
            })
        ));
    }

    #[test]
    fn host_verbs_parse_and_route_before_the_gui_socket() {
        assert!(is_cli_verb(Some("host")));
        for args in [
            &["paneflow", "host", "start"][..],
            &["paneflow", "host", "status"],
            &["paneflow", "host", "stop"],
            &["paneflow", "host", "stop", "--force"],
        ] {
            let cli = Cli::try_parse_from(args).expect("parse");
            assert!(matches!(cli.command, Some(Commands::Host(_))), "{args:?}");
        }
        let err = Cli::try_parse_from(["paneflow", "host"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn resume_verbs_parse_and_route_before_the_gui_socket() {
        assert!(is_cli_verb(Some("resume")));
        for args in [
            vec!["paneflow", "resume", "records"],
            vec!["paneflow", "resume", "records", "--json"],
            vec!["paneflow", "resume", "rules", "--json"],
        ] {
            let cli = Cli::try_parse_from(&args).expect("parse");
            assert!(matches!(cli.command, Some(Commands::Resume(_))), "{args:?}");
        }
    }

    #[test]
    fn serve_verbs_parse_and_route_before_the_gui_socket() {
        assert!(is_cli_verb(Some("serve")));
        for args in [
            &["paneflow", "serve", "start"][..],
            &["paneflow", "serve", "status"],
            &["paneflow", "serve", "stop"],
            &["paneflow", "serve", "stop", "--drain-ms", "5"],
            &["paneflow", "serve", "run"],
            &["paneflow", "serve", "run", "--home", "elsewhere"],
        ] {
            let cli = Cli::try_parse_from(args).expect("parse");
            assert!(matches!(cli.command, Some(Commands::Serve(_))), "{args:?}");
        }
        let err = Cli::try_parse_from(["paneflow", "serve"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn the_sessions_verb_routes_to_the_worker_before_the_gui_socket() {
        assert!(is_cli_verb(Some("sessions")));
        let cli = Cli::try_parse_from(["paneflow", "sessions", "--follow", "--json"])
            .expect("parse the Controller stream");
        assert!(matches!(
            cli.command,
            Some(Commands::Sessions {
                command: None,
                follow: true,
                json: true,
            })
        ));
        let bare = Cli::try_parse_from(["paneflow", "sessions"]).expect("parse the snapshot");
        assert!(matches!(
            bare.command,
            Some(Commands::Sessions {
                command: None,
                follow: false,
                json: false,
            })
        ));
        let resume = Cli::try_parse_from(["paneflow", "sessions", "resume", "01JABC"])
            .expect("parse the resume");
        assert!(matches!(
            resume.command,
            Some(Commands::Sessions {
                command: Some(sessions_cmd::SessionsCommand::Resume { .. }),
                ..
            })
        ));
        let retired = Cli::try_parse_from(["paneflow", "sessions", "ack", "01JABC"])
            .expect_err("the unread acknowledgement left with the worker's unread flag");
        assert_eq!(retired.exit_code(), 2);
    }

    #[test]
    fn cli_parses_a_verb_with_flags() {
        let cli = Cli::try_parse_from(["paneflow", "ls", "--human"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Readout(ReadCommand::Ls { human: true, .. }))
        ));
    }

    #[test]
    fn split_accepts_short_aliases() {
        let cli = Cli::try_parse_from(["paneflow", "split", "h"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Split(args)) if matches!(args.direction, Some(SplitDir::Horizontal))
        ));
    }

    #[test]
    fn read_requires_a_target() {
        let err = Cli::try_parse_from(["paneflow", "read"]).expect_err("usage");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn no_subcommand_parses_to_none() {
        let cli = Cli::try_parse_from(["paneflow"]).expect("parse");
        assert!(cli.command.is_none());
    }
}
