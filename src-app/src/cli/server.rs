use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::methods::hosts::{Host, HostList, labels_match, remote_endpoint};
use paneflow_ipc_client::{IpcCallError, IpcTransport};
use paneflow_serve::protocol::END_WORKER_STOPPING;
use paneflow_wire::Endpoint;
use paneflow_wire::link::{
    DISCONNECTED, Link, LinkError, LinkEvent, LinkHello, TIMED_OUT, UNREACHABLE,
};
use serde_json::{Value, json};

use super::{
    CLIENT_NAME, CliError, EXIT_OK, EXIT_RUNTIME, EXIT_TARGET, EXIT_TIMEOUT, ServerCommand,
    headless, worker_state,
};

fn confirm(action: &str, mut input: impl BufRead, mut output: impl Write) -> io::Result<bool> {
    write!(
        output,
        "{action} the server ends everything running in your workspaces. Only programs that report Program Resume come back when the server restarts. Continue? [y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub(super) fn run(command: ServerCommand) -> Result<i32, CliError> {
    let (action, confirmation) = match command {
        ServerCommand::Status => {
            let client = running_server()
                .ok_or_else(|| CliError::runtime("no running Paneflow server is reachable"))?;
            super::print_json(&client.call("server.status", json!({}))?)?;
            return Ok(EXIT_OK);
        }
        ServerCommand::Stop(ref confirmation) => ("Stopping", confirmation),
        ServerCommand::Restart(ref confirmation) => ("Restarting", confirmation),
    };
    let home = paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })?;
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
    if !confirmation.yes {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CliError::runtime(
                "confirmation requires a terminal or --yes",
            ));
        }
        if !confirm(action, io::stdin().lock(), io::stderr().lock())
            .map_err(|error| CliError::runtime(format!("cannot confirm: {error}")))?
        {
            return Err(CliError::runtime("canceled"));
        }
    }
    if matches!(command, ServerCommand::Restart(_)) {
        let controller = std::env::current_exe()
            .map_err(|error| CliError::runtime(format!("cannot locate paneflow: {error}")))?;
        paneflow_host::bootstrap::restart_host_with(&home, CLIENT_NAME, || {
            crate::host_bootstrap::prepare(&controller, &home)
        })
        .map_err(|error| CliError::runtime(error.to_string()))?;
    } else {
        paneflow_host::bootstrap::stop_incompatible_host(&home, &endpoint)
            .map_err(CliError::runtime)?;
    }
    Ok(EXIT_OK)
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
    let (link, events) = Link::open_with_channel(endpoint, hello())?;
    Ok(Server {
        link,
        events: Mutex::new(events),
    })
}

fn honored_server(url: Option<&str>, reserved: Option<&Path>, allow: bool) -> Option<PathBuf> {
    paneflow_home::honored_endpoint_override(
        url.and_then(paneflow_home::server_endpoint_from_url),
        None,
        reserved,
        allow,
    )
}

fn start_local(endpoint: &Path) -> Result<Server, CliError> {
    let pane_endpoint =
        paneflow_home::pane_endpoint_for_current_home(paneflow_home::PaneServer::Host);
    let unreachable = |reason: String| {
        CliError::runtime(format!(
            "the Paneflow server on {} is not reachable: {reason}",
            endpoint.display()
        ))
    };
    if pane_endpoint.as_deref() == Some(endpoint) {
        return Err(unreachable(
            "this pane's own endpoint did not answer".to_string(),
        ));
    }
    let home = paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })?;
    let controller = std::env::current_exe()
        .map_err(|error| unreachable(format!("cannot locate the paneflow executable: {error}")))?;
    crate::host_bootstrap::ensure(&home, &controller, CLIENT_NAME)
        .map_err(|error| unreachable(error.to_string()))?;
    open(endpoint).map_err(|error| unreachable(error.message))
}

pub(super) fn dial_stdio() -> std::io::Result<()> {
    use std::io::{self, Read, Write};
    let home = paneflow_home::paneflow_home()
        .ok_or_else(|| io::Error::other("cannot resolve the Paneflow state home"))?;
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let connect = || paneflow_wire::Duplex::connect(&endpoint, CALL_DEADLINE);
    let stream = match connect() {
        Ok(stream) => stream,
        Err(_) => {
            crate::host_bootstrap::ensure(&home, &std::env::current_exe()?, CLIENT_NAME)
                .map_err(|error| io::Error::other(error.to_string()))?;
            connect()?
        }
    };
    let (mut recv, mut send) = stream.split();
    std::thread::Builder::new().spawn(move || {
        let mut input = io::stdin().lock();
        let mut bytes = vec![0; 65536];
        while let Ok(count) = input.read(&mut bytes) {
            if count == 0 || send.send_all(&bytes[..count], CALL_DEADLINE).is_err() {
                break;
            }
        }
        send.peer().break_off();
    })?;
    let mut output = io::stdout().lock();
    let mut bytes = vec![0; 65536];
    loop {
        match recv.recv(&mut bytes, Instant::now() + CALL_DEADLINE) {
            Ok(0) => return Ok(()),
            Ok(count) => {
                output.write_all(&bytes[..count])?;
                output.flush()?;
            }
            Err(error) if paneflow_wire::transport::is_timeout(&error) => continue,
            Err(error) => return Err(error),
        }
    }
}

fn local_endpoint() -> Result<PathBuf, CliError> {
    paneflow_home::host_endpoint_path_for_current_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })
}

fn local(start: bool) -> Result<Server, CliError> {
    let path = local_endpoint()?;
    match open(path.as_path()) {
        Err(_) if start => start_local(&path),
        result => result.map_err(|error| cli_error(&error)),
    }
}

pub(super) fn find_host(server: &Server, label: &str) -> Result<Host, CliError> {
    server
        .hosts()?
        .hosts
        .into_iter()
        .find(|host| labels_match(&host.label, label))
        .ok_or_else(|| CliError::target(format!("unknown host {label:?}")))
}

fn remote(address: &str) -> Result<Endpoint, String> {
    if address.starts_with("ssh://") {
        return Endpoint::ssh(address).map_err(|error| error.to_string());
    }
    if !remote_endpoint(address) {
        return Err("invalid remote server address".into());
    }
    if let Some(authority) = address.strip_prefix("ws://")
        && let Ok(socket) = authority.parse::<std::net::SocketAddr>()
        && socket.ip().is_loopback()
    {
        return Endpoint::websocket(&socket.to_string(), socket).map_err(|error| error.to_string());
    }
    if let Some(authority) = address.strip_prefix("ws://") {
        return paneflow_wire::tailnet::endpoint(authority).map_err(|error| error.to_string());
    }
    Err("remote transport unavailable in this build".into())
}

fn dial(address: &str) -> Result<Server, String> {
    open(remote(address)?).map_err(|error| error_text(&error))
}

fn first_available<T>(
    host: &Host,
    mut try_address: impl FnMut(&str) -> Result<T, String>,
) -> Result<(T, &str, Vec<String>), CliError> {
    let mut failures = Vec::new();
    for address in &host.endpoints {
        match try_address(address) {
            Ok(value) => return Ok((value, address, failures)),
            Err(error) => failures.push(format!("{address}: {error}")),
        }
    }
    Err(CliError::target(format!(
        "{} down: {}",
        host.label,
        failures.join("; ")
    )))
}

pub(super) fn check(host: &Host) -> String {
    match first_available(host, dial) {
        Ok((_, address, failures)) => {
            let mut report = format!("{} up: {address}", host.label);
            for failure in failures {
                report.push_str(&format!("; {failure}"));
            }
            report
        }
        Err(error) => error.message,
    }
}

fn resolve(target: &str, start: bool) -> Result<Server, CliError> {
    if target.is_empty() {
        return Err(CliError::target("missing server address or label"));
    }
    if !target.contains("://") {
        let host = find_host(&local(start)?, target)?;
        return first_available(&host, dial).map(|(server, _, _)| server);
    }
    if let Some(path) = honored_server(
        Some(target),
        paneflow_home::reserved_host_endpoint().as_deref(),
        paneflow_home::endpoint_override_allowed(),
    ) {
        return open(path.as_path())
            .map_err(|error| CliError::target(format!("{target}: {}", error_text(&error))));
    }
    dial(target).map_err(|error| CliError::target(format!("{target}: {error}")))
}

pub(super) fn select(target: &str) -> Result<(), CliError> {
    SERVER
        .set(Ok(resolve(target, true)?))
        .map_err(|_| CliError::runtime("server already selected"))
}

pub(super) fn selected_elsewhere() -> bool {
    running_server().is_some_and(|server| {
        !matches!((server.endpoint().local_path(), local_endpoint()), (Some(path), Ok(local)) if paneflow_home::same_endpoint(path, &local))
    })
}

fn connect(start: bool) -> Result<Server, CliError> {
    if let Ok(target) = std::env::var(paneflow_home::SERVER_ENV)
        && let Ok(server) = resolve(&target, start)
    {
        return Ok(server);
    }
    local(start)
}

static SERVER: OnceLock<Result<Server, (i32, String)>> = OnceLock::new();

pub(super) fn server() -> Result<&'static Server, CliError> {
    SERVER
        .get_or_init(|| connect(true).map_err(|error| (error.code, error.message)))
        .as_ref()
        .map_err(|(code, message)| CliError {
            code: *code,
            message: message.clone(),
        })
}

pub(super) fn running_server() -> Option<&'static Server> {
    if let Some(Ok(server)) = SERVER.get() {
        return Some(server);
    }
    let server = connect(false).ok()?;
    let _ = SERVER.set(Ok(server));
    SERVER.get().and_then(|server| server.as_ref().ok())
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

fn deadline_of(method: &str) -> Duration {
    paneflow_api::methods::config::reply_deadline(method, CALL_DEADLINE).max(CALL_DEADLINE)
}

impl Server {
    pub(super) fn hosts(&self) -> Result<HostList, CliError> {
        serde_json::from_value(self.call("hosts.list", json!({}))?)
            .map_err(|error| CliError::runtime(format!("invalid hosts.list response: {error}")))
    }

    pub(super) fn endpoint(&self) -> &paneflow_wire::Endpoint {
        self.link.endpoint()
    }

    pub(super) fn raw(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        self.link.call(method, params, deadline_of(method))
    }

    pub(super) fn call(&self, method: &str, params: Value) -> Result<Value, CliError> {
        self.raw(method, params).map_err(|error| cli_error(&error))
    }

    pub(super) fn follow(&self, method: &str, params: Value) -> Result<Value, CliError> {
        self.link
            .follow(method, params)
            .map_err(|error| cli_error(&error))
    }

    pub(super) fn next_frame(&self, stream: &str, wait: Duration) -> Frame {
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

    fn layout(&self) -> Option<headless::WorkerLayout> {
        let view = self.raw("layout.view", json!({})).ok()?;
        view.get("view")
            .filter(|view| view.get("state").is_some())
            .map(headless::worker_layout_of)
    }

    pub(super) fn projections(&self) -> Vec<Value> {
        self.raw("agent.snapshot", json!({}))
            .ok()
            .and_then(|snapshot| snapshot["sessions"].as_array().cloned())
            .unwrap_or_default()
    }

    fn decorated(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        let Some(layout) = self.layout() else {
            return self
                .raw(method, params)
                .map(|result| worker_state::with_projections(method, result, &self.projections()));
        };
        let requested = headless::requested_layout_surface(&params, &layout);
        let params = if paneflow_host::control::CONTROLLER_ONLY_METHODS.contains(&method) {
            params
        } else {
            headless::name_sessions(params, &layout)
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
                let status = headless::with_requested_surface(status, requested);
                worker_state::with_projections(
                    method,
                    headless::agent_status(status, &projections),
                    &projections,
                )
            }),
            _ => self
                .raw(method, params)
                .map(|result| headless::with_requested_surface(result, requested)),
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
    fn loopback_websocket_requires_a_literal_local_socket() {
        for authority in ["127.0.0.1:8080", "[::1]:8080"] {
            let endpoint = remote(&format!("ws://{authority}")).unwrap();
            assert_eq!(endpoint.to_string(), authority);
            assert!(endpoint.local_path().is_none());
        }
        assert!(remote("ws://127.0.0.1").is_err());
        assert_eq!(
            remote("ws://Lab.tail.ts.net:8080").unwrap().to_string(),
            "lab.tail.ts.net:8080"
        );
        assert!(remote("tcp://127.0.0.1:8080").is_err());
    }

    #[test]
    fn saved_addresses_stop_at_the_first_available_transport() {
        let host = Host {
            label: "lab".into(),
            endpoints: ["ssh://dev@lab:22", "ws://[::1]:8080", "wss://lab"]
                .map(String::from)
                .into(),
            ..Host::default()
        };
        let mut attempted = Vec::new();
        let result = first_available(&host, |address| {
            assert!(remote_endpoint(address));
            attempted.push(address.to_owned());
            match address {
                "ssh://dev@lab:22" => Err("offline".into()),
                _ => Ok(42),
            }
        });
        let (connection, address, failures) = result.expect("second endpoint connects");
        assert_eq!(connection, 42);
        assert_eq!(address, host.endpoints[1]);
        assert_eq!(attempted, host.endpoints[..2]);
        assert_eq!(failures, ["ssh://dev@lab:22: offline"]);
    }

    #[test]
    fn paneflow_server_naming_the_installed_app_is_ignored_even_when_overrides_are_allowed() {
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

        assert_eq!(
            honored_server(Some(&installed), Some(&reserved), false),
            None
        );
        assert_eq!(
            honored_server(Some(&installed), Some(&reserved), true),
            None
        );
        assert_eq!(
            honored_server(Some(&named), Some(&reserved), false),
            Some(other)
        );
        assert_eq!(honored_server(None, Some(&reserved), false), None);
    }
}
