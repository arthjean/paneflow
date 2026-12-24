use std::path::{Path, PathBuf};

use clap::Subcommand;
use paneflow_serve::bootstrap::{self, Probe};
use serde_json::{Value, json};

use super::{CliError, EXIT_OK};

#[derive(Subcommand, Debug)]
pub enum ServeCommand {
    #[command(about = "Start or adopt the Paneflow server for this PANEFLOW_HOME")]
    Start,
    #[command(
        about = "Print the worker pid, protocol version, home, session count and advertised capabilities"
    )]
    Status,
    #[command(
        hide = true,
        about = "Retired: `paneflow server stop` stops the server"
    )]
    Stop {
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        _retired: Vec<String>,
    },
    #[command(hide = true, about = "Retired: the worker runs only inside the server")]
    Run {
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        _retired: Vec<String>,
    },
}

const RETIRED_STOP: &str = "`paneflow serve stop` is retired and stopped nothing: the worker runs inside the Paneflow server and stops with it; run `paneflow server stop` to stop the server";

const RETIRED_RUN: &str = "`paneflow serve run` is retired and started nothing: the worker runs only inside the Paneflow server; manage it with `paneflow server`";

pub fn run(command: ServeCommand) -> Result<i32, CliError> {
    match command {
        ServeCommand::Run { .. } => Err(CliError::runtime(RETIRED_RUN)),
        ServeCommand::Start => start(&resolve_home()?),
        ServeCommand::Status => status(&resolve_home()?),
        ServeCommand::Stop { .. } => Err(CliError::runtime(RETIRED_STOP)),
    }
}

fn resolve_home() -> Result<PathBuf, CliError> {
    paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })
}

fn start(home: &Path) -> Result<i32, CliError> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    if let Probe::Running(identity) = bootstrap::probe(home, &endpoint) {
        super::print_json(&json!({
            "home": home.display().to_string(),
            "started": false,
            "state": "already running",
            "identity": *identity,
        }))?;
        return Ok(EXIT_OK);
    }
    let controller = std::env::current_exe()
        .map_err(|e| CliError::runtime(format!("cannot locate the paneflow executable: {e}")))?;
    let adoption = super::server::announcing_a_wait(home, || {
        bootstrap::ensure_worker_with(home, |client| {
            paneflow_bootstrap::host::ensure(home, &controller, client)
        })
    })
    .map_err(|e| CliError::runtime(e.to_string()))?;
    super::print_json(&json!({
        "home": home.display().to_string(),
        "started": adoption.started,
        "state": if adoption.started { "started" } else { "already running" },
        "replaced": adoption.replaced,
        "identity": adoption.identity,
    }))?;
    Ok(EXIT_OK)
}

fn status(home: &Path) -> Result<i32, CliError> {
    let (report, code) = status_report(home);
    super::print_json(&report)?;
    Ok(code)
}

fn status_report(home: &Path) -> (Value, i32) {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let report = match bootstrap::probe(home, &endpoint) {
        Probe::Running(identity) => {
            let status = worker_status(&endpoint).unwrap_or(Value::Null);
            json!({
                "state": "running",
                "pid": identity.pid,
                "build_id": identity.build_id,
                "protocol": identity.protocol,
                "required_core_protocol": identity.required_core_protocol,
                "home": identity.home,
                "endpoint": identity.endpoint,
                "version": identity.version,
                "session_count": status["session_count"],
                "layout_set_aside": status["layout"]["set_aside"],
                "capabilities": identity.capabilities,
            })
        }
        Probe::Unreachable(error) => json!({
            "state": "unreachable",
            "home": home.display().to_string(),
            "endpoint": endpoint.display().to_string(),
            "error": error,
            "last_instance_record": bootstrap::read_instance_record(home),
        }),
        Probe::Busy(message) => {
            return (
                json!({
                    "state": "busy",
                    "home": home.display().to_string(),
                    "endpoint": endpoint.display().to_string(),
                    "message": format!(
                        "the worker is running but every connection slot is taken ({message}); retry once other clients disconnect"
                    ),
                }),
                super::EXIT_RUNTIME,
            );
        }
        Probe::Unanswered(message) => json!({
            "state": "unanswered",
            "home": home.display().to_string(),
            "endpoint": endpoint.display().to_string(),
            "message": format!(
                "the server has not answered yet ({message}); it may be starting, restoring its sessions, or busy, so try again in a moment"
            ),
        }),
        Probe::Faulted(message) => json!({
            "state": "faulted",
            "home": home.display().to_string(),
            "endpoint": endpoint.display().to_string(),
            "message": message,
        }),
    };
    (report, EXIT_OK)
}

fn worker_status(endpoint: &Path) -> Option<Value> {
    let mut control = paneflow_host::HostClient::connect(
        endpoint,
        &paneflow_host::protocol::ClientHello::control("paneflow-cli"),
    )
    .ok()?;
    control
        .call(paneflow_serve::protocol::METHOD_WORKER_STATUS, json!({}))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(
        home: &Path,
    ) -> (
        paneflow_host::ServerHandle,
        paneflow_serve::worker::RunningWorker,
    ) {
        let endpoint = paneflow_home::host_endpoint_path(home);
        let host = paneflow_host::SessionHost::open(home, &endpoint, Default::default()).unwrap();
        let worker =
            paneflow_serve::open_with(&host, paneflow_serve::Launching::default()).unwrap();
        host.serve_worker_lane(worker.control_lane());
        (
            paneflow_host::ServerHandle::spawn(host, endpoint).unwrap(),
            worker,
        )
    }

    #[cfg(unix)]
    #[test]
    fn status_reports_a_worker_with_every_connection_slot_taken_as_busy() {
        let home = tempfile::tempdir().expect("home");
        let (server, worker) = server(home.path());
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let held: Vec<_> = (0..paneflow_host::server::MAX_CONNECTIONS)
            .map(|_| std::os::unix::net::UnixStream::connect(&endpoint).expect("a slot"))
            .collect();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while server.active_connections() < held.len() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (report, code) = status_report(home.path());

        assert_eq!(report["state"], "busy", "{report}");
        assert!(
            report["message"]
                .as_str()
                .is_some_and(|message| message.contains("every connection slot is taken")),
            "{report}"
        );
        assert_eq!(code, super::super::EXIT_RUNTIME);
        drop(held);
        server.stop().unwrap();
        worker.stop();
    }

    #[cfg(unix)]
    #[test]
    fn status_reports_a_server_gone_behind_an_unanswered_connection_as_unreachable() {
        let home = tempfile::tempdir().expect("home");
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        std::fs::create_dir_all(endpoint.parent().expect("an endpoint directory"))
            .expect("the endpoint directory");
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).expect("a listener");
        let (release, released) = std::sync::mpsc::channel::<()>();
        let gone = endpoint.clone();
        let holder = std::thread::spawn(move || {
            let (held, _) = listener.accept().expect("the probe connects");
            std::fs::remove_file(&gone).expect("the endpoint goes away");
            drop(listener);
            let _ = released.recv();
            drop(held);
        });

        let (report, code) = status_report(home.path());
        let _ = release.send(());
        holder.join().expect("the holder ends");

        assert_eq!(report["state"], "unreachable", "{report}");
        assert_eq!(code, EXIT_OK);
    }

    #[test]
    fn a_second_start_adopts_the_running_worker_and_status_prints_its_capabilities() {
        let home = tempfile::tempdir().expect("home");
        let (server, worker) = server(home.path());

        assert_eq!(
            start(home.path()).expect("start answers"),
            EXIT_OK,
            "a second start exits 0 instead of racing the running worker"
        );

        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let reported = worker_status(&endpoint).expect("worker.status answers the CLI");
        assert_eq!(
            reported["pid"].as_u64(),
            Some(u64::from(std::process::id()))
        );
        assert_eq!(
            reported["protocol"].as_u64(),
            Some(u64::from(paneflow_serve::WORKER_PROTOCOL_VERSION))
        );
        assert_eq!(reported["home"], home.path().display().to_string());
        assert!(reported["session_count"].as_u64().is_some());
        assert_eq!(
            reported["capabilities"]
                .as_array()
                .map(|entries| entries.len()),
            Some(paneflow_serve::advertised_capabilities().len())
        );
        assert_eq!(status(home.path()).expect("status answers"), EXIT_OK);
        server.stop().unwrap();
        worker.stop();
    }

    #[test]
    fn status_names_the_layout_file_set_aside_and_its_sessions() {
        let home = tempfile::tempdir().expect("home");
        let session = paneflow_config::schema::SessionId::new().to_string();
        let kept = home.path().join("session.json.partial-1");
        std::fs::write(&kept, format!(r#"{{"session": "{session}", "layout": "#)).unwrap();
        let (server, worker) = server(home.path());
        let (report, code) = status_report(home.path());
        assert_eq!(code, EXIT_OK);
        assert_eq!(
            report["layout_set_aside"],
            json!([{"path": kept.display().to_string(), "sessions": [session]}]),
            "{report}"
        );
        server.stop().unwrap();
        worker.stop();
    }
}
