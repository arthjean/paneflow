use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::host::ServerPluginStatus;
use paneflow_api::methods::hosts::{Host, HostList, PAIRED_PREFIX, labels_match};
use paneflow_api::methods::server::SERVER_STOP;
use paneflow_api::surface_numbers::{
    TerminalPlace, first_number_of_the_host, layout_surface_as_the_host_names_it,
};
use paneflow_host::protocol::{ClientHello, HostIdentity};
use paneflow_host::ssh::Questions;
use paneflow_ipc_client::{IpcCallError, IpcTransport};
use paneflow_serve::protocol::END_WORKER_STOPPING;
use paneflow_wire::Endpoint;
use paneflow_wire::link::{
    DISCONNECTED, Link, LinkError, LinkEvent, LinkHello, TIMED_OUT, UNREACHABLE,
};
use serde_json::{Value, json};

use super::{
    CLIENT_NAME, CliError, EXIT_OK, EXIT_RUNTIME, EXIT_TARGET, EXIT_TIMEOUT, ServerCommand,
    StopArgs, headless, server_logs, service_cmd, worker_state,
};

pub(super) fn confirm(
    action: &str,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<bool> {
    write!(
        output,
        "{action} the server ends everything running in your workspaces. Only programs that report Program Resume come back when the server restarts. Continue? [y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(accepts(&answer))
}

pub(super) fn ask_first(question: impl FnOnce() -> io::Result<bool>) -> Result<(), CliError> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(CliError::runtime(
            "confirmation requires a terminal or --yes",
        ));
    }
    if question().map_err(|error| CliError::runtime(format!("cannot confirm: {error}")))? {
        Ok(())
    } else {
        Err(CliError::runtime("canceled"))
    }
}

fn confirm_discard(mut input: impl BufRead, mut output: impl Write) -> io::Result<bool> {
    write!(
        output,
        "Discarding deletes the saved workspaces, terminal text and resume records. This cannot be undone. Continue? [y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(accepts(&answer))
}

pub(super) fn accepts(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

pub(super) fn home_named(state_dir: Option<PathBuf>) -> Result<PathBuf, CliError> {
    match state_dir {
        Some(folder) => std::path::absolute(&folder)
            .map_err(|error| CliError::runtime(format!("{}: {error}", folder.display()))),
        None => paneflow_home::state_home().map_err(CliError::runtime),
    }
}

pub(super) fn stop_idle(home: &Path, endpoint: &Path) -> Result<(), CliError> {
    let server = open(endpoint).map_err(|error| cli_error(&error))?;
    let hello = serde_json::to_value(ClientHello::control(CLIENT_NAME))
        .map_err(|error| CliError::runtime(error.to_string()))?;
    let running: HostIdentity = serde_json::from_value(server.call("host.hello", hello)?)
        .map_err(|error| CliError::runtime(format!("invalid server identity: {error}")))?;
    paneflow_host::bootstrap::refuse_another_home(&running, home).map_err(CliError::runtime)?;
    let without_its_lock = paneflow_host::bootstrap::runs_without_its_lock(home, running.pid);
    if let Err(error) = server.raw(SERVER_STOP, json!({"if_idle": true})) {
        return Err(match error.code.as_str() {
            "method_not_found" => CliError::runtime(
                "this server is too old to stop only when idle; it was left running",
            ),
            "conflict" => CliError::runtime(error.message),
            _ => cli_error(&error),
        });
    }
    drop(server);
    paneflow_host::bootstrap::await_stopped(
        home,
        endpoint,
        running.pid,
        &running.host_instance,
        without_its_lock,
    )
    .map_err(CliError::runtime)
}

fn stop(asked: StopArgs) -> Result<i32, CliError> {
    if asked.state_dir.is_none() {
        only_the_local_server()?;
    }
    let home = home_named(asked.state_dir)?;
    let endpoint = paneflow_home::host_endpoint_path(&home);
    if !asked.confirmation.yes {
        if asked.discard {
            ask_first(|| confirm_discard(io::stdin().lock(), io::stderr().lock()))?;
        }
        if !asked.if_idle {
            ask_first(|| confirm("Stopping", io::stdin().lock(), io::stderr().lock()))?;
        }
    }
    let nothing_runs = paneflow_host::bootstrap::no_server_runs(&home);
    let service = nothing_runs
        .then(|| paneflow_host::service::of(&home))
        .flatten();
    if let Some(service) = &service {
        service
            .stop(&home)
            .map_err(|error| CliError::runtime(error.to_string()))?;
    }
    if service.is_some() || (asked.discard || asked.if_idle) && nothing_runs {
        eprintln!("paneflow: no server was running.");
    } else if asked.if_idle {
        announcing_a_wait(&home, || stop_idle(&home, &endpoint))?;
    } else {
        announcing_a_wait(&home, || {
            paneflow_host::bootstrap::stop_incompatible_host(&home, &endpoint, |step| {
                eprintln!("paneflow: the server is still {step}.");
            })
        })
        .map_err(CliError::runtime)?;
    }
    if asked.discard {
        paneflow_host::bootstrap::discard_saved_sessions(&home).map_err(CliError::runtime)?;
    }
    Ok(EXIT_OK)
}

fn summary(status: &Value) -> String {
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut lines = vec![
        format!(
            "Paneflow server {} (pid {}), started {}",
            text(&status["version"]),
            text(&status["pid"]),
            text(&status["started_at"])
        ),
        match status["asleep_count"].as_u64() {
            Some(asleep) if asleep > 0 => format!(
                "running programs: {} ({asleep} asleep)",
                text(&status["session_count"])
            ),
            _ => format!("running programs: {}", text(&status["session_count"])),
        },
    ];
    for listener in status["listeners"].as_array().into_iter().flatten() {
        let addresses: Vec<String> = listener["addresses"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect();
        lines.push(format!(
            "listening: {} ({}, {})",
            addresses.join(", "),
            text(&listener["transport"]),
            text(&listener["admission"])
        ));
    }
    lines.extend(
        status["plugins"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|plugin| serde_json::from_value(plugin.clone()).ok())
            .flat_map(|plugin| plugin_lines(&plugin)),
    );
    if let Some(service) = status["service"]["summary"].as_str() {
        lines.push(format!("service: {service}"));
    }
    let layout = &status["layout"];
    for notice in layout["notices"].as_array().into_iter().flatten() {
        lines.push(format!("layout: {}", text(&notice["message"])));
    }
    if let Some(cause) = layout["write_error"].as_str() {
        lines.push(format!("layout: the last change was not saved: {cause}"));
    }
    lines.join("\n")
}

fn plugin_lines(plugin: &ServerPluginStatus) -> Vec<String> {
    let mut state = match &plugin.availability {
        None => "running".to_owned(),
        Some(availability) => availability.explanation().to_owned(),
    };
    if let Some(at) = plugin
        .availability
        .as_ref()
        .and_then(|availability| availability.retry_at.as_ref())
    {
        state = format!("{state} It starts again at {at}.");
    }
    let details: Vec<_> = [
        plugin.pid.map(|pid| format!("pid {pid}")),
        plugin
            .version
            .as_ref()
            .map(|version| format!("version {version}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !details.is_empty() {
        state = format!("{state} ({})", details.join(", "));
    }
    let mut lines = vec![format!("plugin: {}: {state}", plugin.name)];
    if !plugin.creators.is_empty() {
        lines.push(format!("  creators: {}", plugin.creators.join(", ")));
    }
    if plugin.restarts > 0 {
        lines.push(format!("  restarts: {}", plugin.restarts));
    }
    if plugin.update_pending {
        lines.push("  update: a new version runs after the next restart".into());
    }
    if let Some(error) = &plugin.last_error {
        let said = error
            .plugin_message
            .as_ref()
            .map(|said| format!(" (the plugin said: \"{said}\")"))
            .unwrap_or_default();
        lines.push(format!("  last error: {}{said}", error.message));
    }
    lines
}

pub(super) fn only_the_local_server() -> Result<(PathBuf, PathBuf), CliError> {
    let home = home_named(None)?;
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let inherited_target = std::env::var_os(paneflow_home::SERVER_ENV);
    if local_endpoint()? != endpoint
        || inherited_target.is_some_and(|target| {
            target
                .to_str()
                .and_then(paneflow_home::server_endpoint_from_url)
                .is_none_or(|path| !paneflow_home::same_endpoint(&path, &endpoint))
        })
    {
        return Err(CliError::runtime(
            "this command only controls the local server for PANEFLOW_HOME",
        ));
    }
    Ok((home, endpoint))
}

fn status_told_by(client: &Server) -> Result<Value, CliError> {
    let mut status = client.call("server.status", json!({}))?;
    let layout = &client.call("host.status", json!({}))?["layout"];
    let kept_aside = layout["notices"]
        .as_array()
        .is_some_and(|all| !all.is_empty());
    if kept_aside || layout["write_error"].is_string() {
        status["layout"] = layout.clone();
    }
    if is_local(client)
        && let Some(service) = service_cmd::status_of_this_home()
    {
        status["service"] = service;
    }
    Ok(status)
}

fn sign_ins_that_wait(status: &Value) -> String {
    let listens_on = |network: &Value| {
        let addresses = network["addresses"].as_array().into_iter().flatten();
        let addresses: Vec<_> = addresses.filter_map(Value::as_str).collect();
        if addresses.is_empty() {
            "  listen: none, started to connect out\n".to_owned()
        } else {
            format!("  listen: {}\n", addresses.join(", "))
        }
    };
    let sign_in = |name: &str, network: &Value, listens: String| {
        let text = |field: &str| network[field].as_str().filter(|text| !text.is_empty());
        let link = text("auth_url").filter(|_| network["state"] == "needs_login")?;
        let error = text("error").map(|error| format!("  error: {error}\n"));
        Some(format!(
            "network plugin: {name}: needs login\n{listens}  authenticate: {link}\n{}",
            error.unwrap_or_default()
        ))
    };
    let plugins = status["network_plugins"].as_array().into_iter().flatten();
    plugins
        .filter_map(|plugin| sign_in(plugin["network"].as_str()?, plugin, listens_on(plugin)))
        .chain(sign_in("tailscale", &status["tailscale"], String::new()))
        .collect()
}

fn start(asked: &super::host_cmd::StartArgs) -> Result<i32, CliError> {
    let (home, endpoint) = only_the_local_server()?;
    let adoption = super::host_cmd::started(&home, asked)?;
    let client = open(endpoint.as_path()).map_err(|error| cli_error(&error))?;
    if asked.json {
        let mut status = status_told_by(&client)?;
        status["started"] = json!(adoption.started);
        super::print_json(&status)?;
    } else {
        println!(
            "Paneflow server running at {} (pid {})",
            paneflow_home::server_url(&endpoint),
            adoption.identity.pid
        );
        print!(
            "{}",
            sign_ins_that_wait(&client.call("server.status", json!({}))?)
        );
    }
    Ok(EXIT_OK)
}

pub(super) fn run(command: ServerCommand) -> Result<i32, CliError> {
    match command {
        ServerCommand::Status { human, .. } => {
            let client = match running_server_or("no running Paneflow server is reachable") {
                Ok(client) => client,
                Err(error) => return service_cmd::status_without_a_server(error, human),
            };
            let status = status_told_by(client)?;
            if human {
                println!("{}", summary(&status));
            } else {
                super::print_json(&status)?;
            }
            Ok(EXIT_OK)
        }
        ServerCommand::Start(asked) => start(&asked),
        ServerCommand::Stop(asked) => stop(asked),
        ServerCommand::Logs(asked) => server_logs::run(asked),
        ServerCommand::Tailscale { action, json } => tailscale(action, json),
        ServerCommand::Install(asked) => service_cmd::install(asked),
        ServerCommand::Uninstall(asked) => service_cmd::uninstall(asked),
        ServerCommand::Run(asked) => service_cmd::run_server(asked),
        #[cfg(target_os = "linux")]
        ServerCommand::Exchange { one, other } => super::exchange_cmd::run(&one, &other),
        ServerCommand::Restart(confirmation) => {
            let (home, _) = only_the_local_server()?;
            if !confirmation.yes {
                ask_first(|| confirm("Restarting", io::stdin().lock(), io::stderr().lock()))?;
            }
            let controller = std::env::current_exe()
                .map_err(|error| CliError::runtime(format!("cannot locate paneflow: {error}")))?;
            announcing_a_wait(&home, || {
                paneflow_host::bootstrap::restart_host_with(&home, CLIENT_NAME, || {
                    paneflow_bootstrap::host::prepare(&controller, &home)
                })
            })
            .map_err(|error| CliError::runtime(error.to_string()))?;
            service_cmd::name_another_program(&home);
            Ok(EXIT_OK)
        }
    }
}

fn tailscale(action: super::TailscaleCommand, json: bool) -> Result<i32, CliError> {
    use super::TailscaleCommand;
    let (_, endpoint) = only_the_local_server()?;
    let client = open(endpoint.as_path()).map_err(|error| cli_error(&error))?;
    let pairing = matches!(action, TailscaleCommand::Pair);
    let (method, params) = match action {
        TailscaleCommand::On {
            hostname,
            control_url,
            allow_tailnet_members,
            outbound,
            advertise_tag,
            auth_key_file,
        } => {
            let auth_key = if let Some(path) = auth_key_file
                && client.call("server.status", json!({}))?["tailscale"]["state"] == "disabled"
            {
                Some(read_tailnet_key(&path)?)
            } else {
                None
            };
            (
                "server.tailscale.enable",
                json!({ "hostname": hostname, "control_url": control_url, "allow_tailnet_members": allow_tailnet_members,
                        "outbound": outbound, "advertise_tags": advertise_tag, "auth_key": auth_key }),
            )
        }
        TailscaleCommand::Off => ("server.tailscale.disable", json!({})),
        TailscaleCommand::Login => ("server.tailscale.login", json!({})),
        TailscaleCommand::Logout => ("server.tailscale.logout", json!({})),
        TailscaleCommand::Rename { hostname } => {
            ("server.tailscale.rename", json!({ "hostname": hostname }))
        }
        TailscaleCommand::Status | TailscaleCommand::Pair => ("server.status", json!({})),
    };
    let result = client.call(method, params)?;
    let status: paneflow_api::methods::tailscale::Status =
        serde_json::from_value(result["tailscale"].clone()).map_err(|_| {
            CliError::runtime("This server did not report built-in Tailscale status.")
        })?;
    if pairing {
        let address = tailnet_pair_address(&status)?;
        if json {
            super::print_json(&json!({"url": address}))?;
        } else {
            if io::stdout().is_terminal()
                && let Some(qr) = super::pair_cmd::qr(&address)
            {
                println!("{qr}");
            }
            println!("{address}");
        }
    } else if json {
        super::print_json(&result["tailscale"])?;
    } else {
        println!("Tailscale: {}", status.state);
        if let Some(message) = status.error {
            println!("{message}");
        }
        if let Some(url) = status
            .auth_url
            .or_else(|| status.https.and_then(|https| https.url))
        {
            println!("{url}");
        }
    }
    Ok(EXIT_OK)
}

fn tailnet_pair_address(
    status: &paneflow_api::methods::tailscale::Status,
) -> Result<String, CliError> {
    if status.state == "running"
        && let Some(https) = &status.https
        && https.state == "available"
        && let Some(url) = https
            .url
            .as_deref()
            .and_then(|value| url::Url::parse(value).ok())
        && url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
    {
        return Ok(url.into());
    }
    Err(CliError::runtime(match status.state.as_str() {
        "disabled" => "Turn on Tailscale with `paneflow server tailscale on` first.",
        "needs_login" => "Sign in with `paneflow server tailscale login` first.",
        "needs_machine_approval" => "Approve this device in your Tailscale admin console first.",
        _ => "Tailscale HTTPS is not ready yet.",
    }))
}

fn read_tailnet_key(path: &Path) -> Result<String, CliError> {
    paneflow_host::server::read_tailscale_key(path)
        .map_err(|error| CliError::runtime(format!("Cannot read the Tailscale key: {error}")))
}

const QUIET_WAIT: Duration = Duration::from_secs(1);

pub(super) fn announcing_a_wait<T>(home: &Path, replace: impl FnOnce() -> T) -> T {
    let (running, finished) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if finished.recv_timeout(QUIET_WAIT) == Err(RecvTimeoutError::Timeout) {
                eprintln!(
                    "paneflow: waiting for the Paneflow server of {}. This can take a few minutes.",
                    home.display()
                );
            }
        });
        let outcome = replace();
        drop(running);
        outcome
    })
}

const CLIENT_KIND: &str = "cli";
const CALL_DEADLINE: Duration = Duration::from_secs(30);
const FOLLOW_SLICE: Duration = Duration::from_millis(500);

pub(super) struct Server {
    link: Link,
    events: Mutex<Receiver<LinkEvent>>,
}

#[derive(Debug)]
pub(super) enum Frame {
    Data(Value),
    Restarted,
    Quiet,
    Ended(String),
}

fn followed_frame(payload: Value) -> Option<Frame> {
    if payload["type"] != "end" {
        return Some(Frame::Data(payload));
    }
    let reason = payload["reason"]
        .as_str()
        .unwrap_or("the server ended the stream");
    (reason != END_WORKER_STOPPING).then(|| Frame::Ended(reason.to_string()))
}

fn hello() -> LinkHello {
    LinkHello::new(CLIENT_KIND, CLIENT_NAME, env!("CARGO_PKG_VERSION"))
}

fn open(endpoint: impl Into<Endpoint>) -> Result<Server, LinkError> {
    let endpoint = endpoint.into();
    if verbose(1) {
        eprintln!(
            "paneflow: connecting to {}",
            paneflow_api::methods::hosts::without_controls(&endpoint.to_string())
        );
    }
    let (link, events) = match CONTROL_TIMEOUT.get() {
        Some(timeout) => Link::open_with_channel_timeout(endpoint, hello(), *timeout),
        None => Link::open_with_channel(endpoint, hello()),
    }?;
    Ok(Server {
        link,
        events: Mutex::new(events),
    })
}

fn honored_server(url: Option<&str>, reserved: Option<&Path>) -> Option<PathBuf> {
    paneflow_home::honored_endpoint_override(
        url.and_then(paneflow_home::server_endpoint_from_url),
        reserved,
    )
}

const AUTOSTART_ENV: &str = "PANEFLOW_AUTOSTART";
static AUTOSTART: OnceLock<bool> = OnceLock::new();
static CONTROL_TIMEOUT: OnceLock<Duration> = OnceLock::new();

pub(super) fn set_connection_options(autostart: Option<bool>, timeout: Option<Duration>) {
    if let Some(autostart) = autostart {
        let _ = AUTOSTART.set(autostart);
    }
    if let Some(timeout) = timeout {
        let _ = CONTROL_TIMEOUT.set(timeout);
    }
}

pub(super) fn control_deadline(default: Duration) -> Duration {
    CONTROL_TIMEOUT.get().copied().unwrap_or(default)
}

static COLOR: OnceLock<super::ColorMode> = OnceLock::new();
static VERBOSE: OnceLock<u8> = OnceLock::new();

pub(super) fn set_output_options(color: super::ColorMode, verbosity: u8) {
    let _ = COLOR.set(color);
    let _ = VERBOSE.set(verbosity);
}

pub(super) fn color_stdout() -> bool {
    match COLOR.get().copied().unwrap_or_default() {
        super::ColorMode::Auto => io::stdout().is_terminal(),
        super::ColorMode::Always => true,
        super::ColorMode::Never => false,
    }
}

pub(super) fn verbose(level: u8) -> bool {
    VERBOSE.get().copied().unwrap_or_default() >= level
}

fn autostarts() -> bool {
    if let Some(value) = AUTOSTART.get() {
        return *value;
    }
    match std::env::var(AUTOSTART_ENV).as_deref() {
        Err(std::env::VarError::NotPresent)
        | Ok("" | "1" | "t" | "T" | "true" | "TRUE" | "True") => true,
        Ok("0" | "f" | "F" | "false" | "FALSE" | "False") => false,
        _ => {
            eprintln!("paneflow: {AUTOSTART_ENV} is not true or false, so no server is started.");
            false
        }
    }
}

fn left_stopped(endpoint: &Path) -> String {
    let disabled_by = if AUTOSTART.get() == Some(&false) {
        "--autostart=false"
    } else {
        AUTOSTART_ENV
    };
    format!(
        "no server is running at {}, and {disabled_by} disables autostart",
        endpoint.display()
    )
}

fn start_local(endpoint: &Path) -> Result<Server, CliError> {
    let unreachable = |reason: String| {
        CliError::runtime(format!(
            "the Paneflow server on {} is not reachable: {reason}",
            endpoint.display()
        ))
    };
    let home = paneflow_home::state_home().map_err(CliError::runtime)?;
    let controller = std::env::current_exe()
        .map_err(|error| unreachable(format!("cannot locate the paneflow executable: {error}")))?;
    if !autostarts() {
        return Err(CliError::runtime(left_stopped(endpoint)));
    }
    announcing_a_wait(&home, || {
        paneflow_bootstrap::host::ensure(&home, &controller, CLIENT_NAME)
    })
    .map_err(|error| unreachable(error.to_string()))?;
    open(endpoint).map_err(|error| unreachable(error.message))
}

pub(super) fn dial_stdio() -> io::Result<()> {
    let home = paneflow_home::state_home().map_err(io::Error::other)?;
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let reach = move || {
        let connect = || paneflow_wire::Duplex::connect(&endpoint, CALL_DEADLINE);
        connect().or_else(|error| {
            if !autostarts() {
                return Err(match error.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                        io::Error::new(error.kind(), left_stopped(&endpoint))
                    }
                    _ => error,
                });
            }
            paneflow_bootstrap::host::ensure(&home, &std::env::current_exe()?, CLIENT_NAME)
                .map_err(|error| io::Error::other(error.to_string()))?;
            connect()
        })
    };
    let first = reach()?;
    let first = Mutex::new(Some(first));
    paneflow_wire::mux::serve(io::stdin().lock(), io::stdout(), move || {
        let ready = first.lock().unwrap_or_else(PoisonError::into_inner).take();
        ready.map_or_else(&reach, Ok)
    })
}

fn local_endpoint() -> Result<PathBuf, CliError> {
    paneflow_home::state_home()
        .map(|home| paneflow_home::host_endpoint_path(&home))
        .map_err(CliError::runtime)
}

fn local(start: bool) -> Result<Server, CliError> {
    let path = local_endpoint()?;
    match open(path.as_path()) {
        Err(error) if start && error.code != TIMED_OUT => start_local(&path),
        result => result.map_err(|error| cli_error(&error)),
    }
}

pub(super) fn find_host(list: HostList, label: &str) -> Result<Host, CliError> {
    named_host(&list, label).cloned()
}

pub(super) fn named_host<'a>(list: &'a HostList, label: &str) -> Result<&'a Host, CliError> {
    list.hosts
        .iter()
        .find(|host| labels_match(&host.label, label))
        .ok_or_else(|| CliError::target(format!("unknown host {label:?}")))
}

static NO_PROMPT: AtomicBool = AtomicBool::new(false);

pub(super) fn set_no_prompt(no_prompt: bool) {
    NO_PROMPT.store(no_prompt, Ordering::Relaxed);
}

pub(super) fn asking_here() -> Questions {
    Questions::to(super::terminal_questions::AtTheTerminal {
        no_prompt: NO_PROMPT.load(Ordering::Relaxed),
    })
}

fn dial(address: &str, questions: &Questions) -> Result<Server, String> {
    if paneflow_api::methods::hosts::network_plugin(address).is_some() && autostarts() {
        local(true).map_err(|error| error.message)?;
    }
    let endpoint = paneflow_host::remote::address_endpoint(address, questions)?;
    let opened = open(endpoint).map_err(|error| error_text(&error));
    questions.settle();
    opened
}

pub(super) fn saved(host: &Host) -> Result<(Server, String, Vec<String>), CliError> {
    saved_using(host, &asking_here())
}

fn saved_using(
    host: &Host,
    questions: &Questions,
) -> Result<(Server, String, Vec<String>), CliError> {
    saved_observing(host, questions, |_, _| {})
}

fn saved_observing(
    host: &Host,
    questions: &Questions,
    observe: impl FnMut(&str, Option<&str>),
) -> Result<(Server, String, Vec<String>), CliError> {
    let home = paneflow_home::state_home().map_err(CliError::runtime)?;
    paneflow_host::remote::connect_observing(
        host,
        &home,
        questions,
        |endpoint| {
            if endpoint.destination().is_some_and(|address| {
                paneflow_api::methods::hosts::network_plugin(address).is_some()
            }) && autostarts()
            {
                local(true).map_err(|error| error.message)?;
            }
            open(endpoint).map_err(|error| error_text(&error))
        },
        observe,
    )
    .map_err(CliError::target)
}

pub(super) fn is_local(server: &Server) -> bool {
    matches!((server.endpoint().local_path(), local_endpoint()), (Some(path), Ok(local)) if paneflow_home::same_endpoint(path, &local))
}

#[derive(serde::Serialize)]
pub(super) struct HostCheck<'a> {
    label: &'a str,
    id: &'a str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    attempts: Vec<HostAttempt>,
}

#[derive(serde::Serialize)]
struct HostAttempt {
    endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl std::fmt::Display for HostCheck<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(endpoint) = &self.endpoint {
            write!(out, "{} up: {endpoint}", self.label)?;
            for attempt in &self.attempts {
                if let Some(error) = &attempt.error {
                    write!(out, "; {}: {error}", attempt.endpoint)?;
                }
            }
            Ok(())
        } else {
            out.write_str(self.detail.as_deref().unwrap_or_default())
        }
    }
}

pub(super) fn check<'a>(client: &Server, host: &'a Host) -> HostCheck<'a> {
    let mut attempts = Vec::new();
    let result = if host.id.starts_with(PAIRED_PREFIX) && !is_local(client) {
        Err(format!(
            "{} down: pairing credentials belong to another home",
            host.label
        ))
    } else {
        saved_observing(host, &asking_here(), |endpoint, error| {
            attempts.push(HostAttempt {
                endpoint: endpoint.to_owned(),
                error: error.map(str::to_owned),
            });
        })
        .map(|(_, address, _)| address)
        .map_err(|error| error.message)
    };
    let (status, endpoint, detail) = match result {
        Ok(endpoint) => ("reachable", Some(endpoint), None),
        Err(detail) => ("unreachable_from_here", None, Some(detail)),
    };
    HostCheck {
        label: &host.label,
        id: &host.id,
        status,
        endpoint,
        detail,
        attempts,
    }
}

fn resolve_address(
    target: &str,
    connection_code: i32,
    questions: &Questions,
) -> Result<Server, CliError> {
    if let Some(path) = honored_server(
        Some(target),
        paneflow_home::reserved_host_endpoint().as_deref(),
    ) {
        return open(path.as_path()).map_err(|error| CliError {
            code: connection_code,
            message: format!("{target}: {}", error_text(&error)),
        });
    }
    dial(target, questions).map_err(|error| CliError {
        code: connection_code,
        message: format!("{target}: {error}"),
    })
}

fn resolve(
    target: &str,
    start: bool,
    inherited: bool,
    connection_code: i32,
) -> Result<Server, CliError> {
    let questions = asking_here();
    let can_fall_back =
        || inherited && !(NO_PROMPT.load(Ordering::Relaxed) && questions.went_unanswered());
    if target.contains("://") {
        return match resolve_address(target, connection_code, &questions) {
            Err(_) if can_fall_back() => local(start),
            result => result,
        };
    }
    if target.is_empty() && !inherited {
        return Err(CliError::target("missing server address or label"));
    }
    let client = local(start)?;
    let host = match find_host(client.hosts()?, target) {
        Ok(host) => host,
        Err(_) if inherited => return Ok(client),
        Err(error) => return Err(error),
    };
    match saved_using(&host, &questions) {
        Ok((server, _, _)) => Ok(server),
        Err(_) if can_fall_back() && !host.id.starts_with(PAIRED_PREFIX) => Ok(client),
        Err(error) => Err(CliError {
            code: connection_code,
            message: error.message,
        }),
    }
}

pub(super) fn select(target: &str, connection_code: i32) -> Result<(), CliError> {
    SERVER
        .set(Ok(resolve(target, true, false, connection_code)?))
        .map_err(|_| CliError::runtime("server already selected"))
}

fn connect(start: bool) -> Result<Server, CliError> {
    match std::env::var(paneflow_home::SERVER_ENV) {
        Ok(target) => resolve(&target, start, true, EXIT_TARGET),
        Err(_) => local(start),
    }
}

static SERVER: OnceLock<Result<Server, (i32, String)>> = OnceLock::new();

pub(super) fn server() -> Result<&'static Server, CliError> {
    selected_server(|| connect(true))
}

pub(super) fn server_for_command() -> Result<&'static Server, CliError> {
    selected_server(|| match std::env::var(paneflow_home::SERVER_ENV) {
        Ok(target) if !target.is_empty() => resolve(&target, true, false, super::EXIT_UNREACHABLE),
        _ => local(true),
    })
}

fn selected_server(
    connect: impl FnOnce() -> Result<Server, CliError>,
) -> Result<&'static Server, CliError> {
    SERVER
        .get_or_init(|| connect().map_err(|error| (error.code, error.message)))
        .as_ref()
        .map_err(|(code, message)| CliError {
            code: *code,
            message: message.clone(),
        })
}

pub(super) fn running_server() -> Option<&'static Server> {
    running_server_or("").ok()
}

pub(super) fn running_server_or(missing: &str) -> Result<&'static Server, CliError> {
    if let Some(Ok(server)) = SERVER.get() {
        return Ok(server);
    }
    let server = connect(AUTOSTART.get() == Some(&true)).map_err(|error| {
        if error.code == EXIT_TIMEOUT
            || error
                .message
                .contains(paneflow_ipc_client::HELD_BY_ADMINISTRATOR)
        {
            error
        } else {
            CliError::runtime(missing)
        }
    })?;
    let _ = SERVER.set(Ok(server));
    SERVER
        .get()
        .and_then(|server| server.as_ref().ok())
        .ok_or_else(|| CliError::runtime(missing))
}

pub(super) fn call(method: &str, params: Value) -> Result<Value, CliError> {
    server()?.call(method, params)
}

pub(super) fn error_text(error: &LinkError) -> String {
    format!("{} ({})", error.message, error.code)
}

pub(super) fn cli_error(error: &LinkError) -> CliError {
    let code = match error.code.as_str() {
        "not_found" | "session_not_found" => EXIT_TARGET,
        TIMED_OUT => EXIT_TIMEOUT,
        _ => EXIT_RUNTIME,
    };
    CliError {
        code,
        message: error_text(error),
    }
}

fn not_yet_confirmed(method: &str, mut error: LinkError) -> LinkError {
    if error.code == TIMED_OUT && paneflow_api::methods::config::INPUT_METHODS.contains(&method) {
        error.message.push_str(
            ". What you sent may have arrived or may still arrive: check the terminal before you send it again",
        );
    }
    error
}

fn deadline_of(method: &str, params: &Value) -> Duration {
    if let Some(timeout) = CONTROL_TIMEOUT.get() {
        return *timeout;
    }
    paneflow_api::methods::config::reply_deadline(method, params, CALL_DEADLINE).max(CALL_DEADLINE)
}

impl Server {
    pub(super) fn hosts(&self) -> Result<HostList, CliError> {
        serde_json::from_value(self.call("hosts.list", json!({}))?)
            .map_err(|error| CliError::runtime(format!("invalid hosts.list response: {error}")))
    }

    pub(super) fn link(&self) -> &Link {
        &self.link
    }

    pub(super) fn endpoint(&self) -> &paneflow_wire::Endpoint {
        self.link.endpoint()
    }

    pub(super) fn raw(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        if verbose(2) {
            eprintln!(
                "paneflow: control request {}",
                paneflow_api::methods::hosts::without_controls(method)
            );
        }
        let deadline = deadline_of(method, &params);
        self.link
            .call_once_placed(method, params, deadline)
            .map_err(|error| not_yet_confirmed(method, error))
    }

    pub(super) fn call(&self, method: &str, params: Value) -> Result<Value, CliError> {
        self.raw(method, params).map_err(|error| cli_error(&error))
    }

    pub(super) fn follow(&self, method: &str, params: Value) -> Result<Value, CliError> {
        self.link
            .follow_once_placed(method, params, CALL_DEADLINE)
            .map_err(|error| cli_error(&error))
    }

    pub(super) fn next_frame(&self, stream: &str, wait: Duration) -> Frame {
        self.next_frame_including(stream, wait, |_| false)
    }

    pub(super) fn next_frame_including(
        &self,
        stream: &str,
        wait: Duration,
        includes: impl Fn(&str) -> bool,
    ) -> Frame {
        let deadline = Instant::now() + wait;
        let events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left.min(FOLLOW_SLICE)) {
                Ok(LinkEvent::Event {
                    event_type,
                    payload,
                }) if event_type == stream => {
                    if let Some(frame) = followed_frame(payload) {
                        return frame;
                    }
                }
                Ok(LinkEvent::Event {
                    event_type,
                    payload,
                }) if includes(&event_type) => {
                    return Frame::Data(json!({"type": event_type, "data": payload}));
                }
                Ok(LinkEvent::Followed { method, .. }) if method == stream => {
                    return Frame::Restarted;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Frame::Ended("the connection to the Paneflow server closed".into());
                }
            }
            if Instant::now() >= deadline {
                return Frame::Quiet;
            }
        }
    }

    fn layout(&self) -> Result<Result<headless::WorkerLayout, String>, LinkError> {
        match self.raw("layout.view", json!({})) {
            Ok(view) => Ok(view
                .get("view")
                .filter(|view| view.get("state").is_some())
                .map(headless::worker_layout_of)
                .ok_or_else(|| "it holds no state".to_string())),
            Err(error) if error.is_transport() => Err(error),
            Err(error) => Ok(Err(error_text(&error))),
        }
    }

    pub(super) fn projections(&self) -> Vec<Value> {
        self.raw("agent.snapshot", json!({}))
            .ok()
            .and_then(|snapshot| snapshot["sessions"].as_array().cloned())
            .unwrap_or_default()
    }

    fn decorated(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        let layout = match self.layout()? {
            Ok(layout) => layout,
            Err(reason) => {
                if let Some(surface) = first_number_of_the_host(method, &params) {
                    return Err(LinkError::of_response(&json!({
                        "code": "unavailable",
                        "message": format!(
                            "surface {surface} cannot be looked up, because the server gave no layout: {reason}. Where the call takes a session, name that instead"
                        ),
                    })));
                }
                return self.raw(method, params).map(|result| {
                    worker_state::with_projections(method, result, &self.projections())
                });
            }
        };
        let requested = headless::requested_layout_surface(&params, &layout);
        let params = if paneflow_host::control::CONTROL_METHODS.contains(&method) {
            headless::name_sessions(params, &layout).map_err(|surface| {
                LinkError::of_response(&json!({
                    "code": "not_found",
                    "message": format!("surface {surface} not found, or it runs no terminal"),
                }))
            })?
        } else {
            layout_surface_as_the_host_names_it(method, params, |surface| {
                let held = layout
                    .surfaces
                    .iter()
                    .find(|held| held.surface_id == surface)?;
                Some(TerminalPlace {
                    workspace: held.workspace_id,
                    session: held.session.clone()?,
                })
            })
            .map_err(|refused| {
                LinkError::of_response(&json!({
                    "code": "not_found",
                    "message": refused.to_string(),
                }))
            })?
        };
        match method {
            "surface.list" => self.raw(method, params).map(|listed| {
                headless::with_layout_ids(listed, &layout, &paneflow_config::loader::load_config())
            }),
            "fleet.list" => {
                let listed = self.raw("surface.list", json!({}))?;
                let listed = headless::with_layout_ids(
                    listed,
                    &layout,
                    &paneflow_config::schema::PaneFlowConfig::default(),
                );
                Ok(headless::fleet(
                    &layout,
                    &headless::surface_names(&listed),
                    &self.projections(),
                ))
            }
            "surface.status" => self.raw(method, params).map(|status| {
                let projections = self.projections();
                headless::with_requested_surface(
                    worker_state::with_projections(
                        method,
                        headless::agent_status(status, &projections),
                        &projections,
                    ),
                    requested,
                )
            }),
            _ if paneflow_host::control::CONTROL_METHODS.contains(&method) => self
                .raw(method, params)
                .map(|result| headless::with_requested_surface(result, requested)),
            _ => self.raw(method, params),
        }
    }
}

fn call_error(error: LinkError) -> IpcCallError {
    let text = error_text(&error);
    match error.code.as_str() {
        UNREACHABLE | DISCONNECTED => IpcCallError::Unreachable(text),
        TIMED_OUT => IpcCallError::TimedOut(text),
        "conflict" if error.reason() == Some("busy") => IpcCallError::Busy(text),
        _ => IpcCallError::Failed(text),
    }
}

impl IpcTransport for Server {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.decorated(method, params)
            .map_err(|error| error_text(&error))
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, IpcCallError> {
        self.decorated(method, params).map_err(call_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_confirmation_accepts_the_warning() {
        for answer in ["", "\n", "n\n", "no\nyes\n", "maybe\n", "Y\n", "yes\r\n"] {
            let mut output = Vec::new();
            let accepted = confirm("Stopping", answer.as_bytes(), &mut output).unwrap();
            assert_eq!(accepted, matches!(answer, "Y\n" | "yes\r\n"));
            let prompt = String::from_utf8_lossy(&output);
            assert!(prompt.contains("ends everything"));
            assert!(prompt.contains("Only programs that report Program Resume"));
        }
    }

    #[test]
    fn the_status_shows_each_plugin_and_what_it_said_when_it_failed() {
        let shown = summary(&json!({
            "version": "1.0.0", "pid": 7, "started_at": "now", "session_count": 0,
            "plugins": [
                {"name": "shop", "pid": 12, "version": "2", "restarts": 1, "creators": ["cart", "till"],
                 "update_pending": true},
                {"name": "list",
                 "availability": {"state": "unavailable", "reason": "plugin_failed",
                                  "message": "The plugin could not start."},
                 "last_error": {"message": "The plugin refused to start.",
                                "plugin_message": "list.lua:2: a missing name", "at": "now"}},
            ],
        }));
        assert!(
            shown.ends_with(
                "\nplugin: shop: running (pid 12, version 2)\n  creators: cart, till\n  \
                 restarts: 1\n  update: a new version runs after the next restart\n\
                 plugin: list: The plugin could not start.\n  last error: The plugin refused to start. \
                 (the plugin said: \"list.lua:2: a missing name\")"
            ),
            "{shown}"
        );
    }

    #[test]
    fn a_start_names_only_the_networks_that_wait_for_a_sign_in() {
        let status = json!({
            "network_plugins": [
                {"network": "shop", "state": "needs_login", "addresses": ["shop://one", "shop://two"],
                 "auth_url": "https://login.example.test/shop", "error": "expired"},
                {"network": "away", "state": "needs_login", "auth_url": "https://login.example.test/away"},
                {"network": "no-link", "state": "needs_login"},
                {"network": "approval", "state": "needs_approval", "auth_url": "https://login.example.test/a"},
                {"network": "up", "state": "running"},
            ],
            "tailscale": {"state": "needs_login", "auth_url": "https://login.example.test/t"},
        });
        assert_eq!(
            sign_ins_that_wait(&status),
            "network plugin: shop: needs login\n  listen: shop://one, shop://two\n  \
             authenticate: https://login.example.test/shop\n  error: expired\n\
             network plugin: away: needs login\n  listen: none, started to connect out\n  \
             authenticate: https://login.example.test/away\n\
             network plugin: tailscale: needs login\n  \
             authenticate: https://login.example.test/t\n"
        );
        assert_eq!(sign_ins_that_wait(&json!({"pid": 7})), "");
    }

    #[test]
    fn input_without_an_answer_in_time_is_never_said_lost() {
        let late = |method| {
            not_yet_confirmed(
                method,
                LinkError::of_response(&json!({"code": TIMED_OUT, "message": "no answer"})),
            )
        };
        let error = cli_error(&late("terminal.input"));
        assert_eq!(error.code, EXIT_TIMEOUT);
        assert!(
            error.message.contains("may still arrive"),
            "{}",
            error.message
        );
        assert!(!late("surface.status").message.contains("may still arrive"));
        let long = json!({"text": "x".repeat(1 << 20)});
        let bound_of_the_server = Duration::from_secs(20 + 20 + 32);
        assert!(deadline_of("surface.send_text", &long) > bound_of_the_server);
    }

    #[test]
    fn only_a_call_that_creates_a_worktree_waits_past_the_usual_limit() {
        let worktree = json!({"branch": "feat/slow", "setup": "bun install"});
        for (method, params) in [
            ("surface.split", json!({"worktree": worktree})),
            (
                "workspace.up",
                json!({"panes": [{}, {"worktree": worktree}]}),
            ),
        ] {
            assert_eq!(
                deadline_of(method, &params),
                paneflow_api::methods::config::WORKTREE_REPLY_DEADLINE,
                "{method} {params}"
            );
        }
        for (method, params) in [
            ("surface.split", json!({"direction": "vertical"})),
            ("surface.split", json!({"worktree": null})),
            ("workspace.up", json!({"panes": [{}, {"worktree": null}]})),
            ("workspace.up", json!({"panes": [{"managed_worktree": {}}]})),
        ] {
            assert_eq!(
                deadline_of(method, &params),
                CALL_DEADLINE,
                "{method} {params}"
            );
        }
    }

    #[test]
    fn paneflow_server_naming_the_installed_app_is_ignored() {
        let reserved = paneflow_home::host_endpoint_path(Path::new(if cfg!(windows) {
            r"C:\Users\someone\.paneflow"
        } else {
            "/home/someone/.paneflow"
        }));
        let installed = paneflow_home::server_url(&reserved);
        let other = paneflow_home::host_endpoint_path(Path::new(if cfg!(windows) {
            r"C:\Users\someone\.paneflow-dev-review"
        } else {
            "/home/someone/.paneflow-dev-review"
        }));
        let named = paneflow_home::server_url(&other);

        assert_eq!(honored_server(Some(&installed), Some(&reserved)), None);
        assert_eq!(honored_server(Some(&named), Some(&reserved)), Some(other));
        assert_eq!(honored_server(None, Some(&reserved)), None);
    }
}
