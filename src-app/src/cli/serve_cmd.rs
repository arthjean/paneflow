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
    #[command(about = "Check whether the worker can stop separately from the server")]
    Stop {
        #[arg(
            long,
            default_value_t = 5_000,
            help = "Milliseconds to wait for the server to answer"
        )]
        drain_ms: u64,
    },
    #[command(hide = true, about = "Run a standalone worker in this process")]
    Run {
        #[arg(long, help = "State home this worker serves")]
        home: Option<PathBuf>,
    },
}

pub fn run(command: ServeCommand) -> Result<i32, CliError> {
    match command {
        ServeCommand::Run { home } => run_worker(home),
        ServeCommand::Start => start(&resolve_home()?),
        ServeCommand::Status => status(&resolve_home()?),
        ServeCommand::Stop { drain_ms } => {
            stop(&resolve_home()?, std::time::Duration::from_millis(drain_ms))
        }
    }
}

fn resolve_home() -> Result<PathBuf, CliError> {
    paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })
}

fn run_worker(home: Option<PathBuf>) -> Result<i32, CliError> {
    let home = match home {
        Some(home) => home,
        None => resolve_home()?,
    };
    let support = paneflow_serve::launcher::LaunchSupport {
        helper_bin_dir: crate::ai_hooks::extract::ensure_binaries_extracted()
            .map_err(|error| format!("{error:#}")),
    };
    if let Some(server) = serving_server(&home) {
        return Err(CliError::runtime(server));
    }
    match paneflow_serve::run_with(&home, support) {
        Ok(()) => Ok(EXIT_OK),
        Err(paneflow_serve::WorkerError::AlreadyRunning(lock)) => match serving_server(&home) {
            Some(server) => Err(CliError::runtime(server)),
            None => {
                eprintln!("paneflow serve: already running (owner lock {lock})");
                Ok(EXIT_OK)
            }
        },
        Err(error) => Err(CliError::runtime(error.to_string())),
    }
}

fn serving_server(home: &Path) -> Option<String> {
    let identity = match bootstrap::probe(home, &paneflow_home::host_endpoint_path(home)) {
        Probe::Running(identity) => *identity,
        Probe::Unreachable(_) | Probe::Busy(_) | Probe::Faulted(_) => {
            bootstrap::read_instance_record(home)?
        }
    };
    identity.in_server.then(|| {
        format!(
            "the Paneflow server (pid {}) already serves {}; no separate worker runs",
            identity.pid,
            home.display()
        )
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
    let adoption = bootstrap::ensure_worker_with(home, |client| {
        crate::host_bootstrap::ensure(home, &controller, client)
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
            let sessions = worker_status(&endpoint)
                .map(|status| status["session_count"].clone())
                .unwrap_or(Value::Null);
            json!({
                "state": "running",
                "pid": identity.pid,
                "build_id": identity.build_id,
                "protocol": identity.protocol,
                "required_core_protocol": identity.required_core_protocol,
                "home": identity.home,
                "endpoint": identity.endpoint,
                "version": identity.version,
                "session_count": sessions,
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

fn stop(home: &Path, drain: std::time::Duration) -> Result<i32, CliError> {
    let endpoint = paneflow_home::host_endpoint_path(home);
    match bootstrap::probe_within(
        home,
        &endpoint,
        std::time::Instant::now() + drain.min(bootstrap::PROBE_PATIENCE),
    ) {
        Probe::Unreachable(_) => {
            let held =
                paneflow_serve::layout_authority::owner_lock_held(home).map_err(|error| {
                    CliError::runtime(format!("cannot check the worker lock: {error}"))
                })?;
            super::print_json(&json!({
                "home": home.display().to_string(),
                "stopped": !held,
                "state": if held { "worker lock held" } else { "not running" },
            }))?;
            Ok(if held { super::EXIT_RUNTIME } else { EXIT_OK })
        }
        Probe::Running(identity) => {
            super::print_json(&json!({
                "home": home.display().to_string(),
                "endpoint": endpoint.display().to_string(),
                "stopped": false,
                "state": "in server",
                "pid": identity.pid,
                "message": paneflow_serve::server::in_server_refusal(identity.pid),
            }))?;
            Ok(super::EXIT_RUNTIME)
        }
        Probe::Busy(reason) | Probe::Faulted(reason) => Err(CliError::runtime(reason)),
    }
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
        let worker = paneflow_serve::open_with(
            home,
            paneflow_serve::Launching {
                in_server: true,
                core: Some(paneflow_serve::core::Core::InServer(host.clone())),
                ..Default::default()
            },
        )
        .unwrap();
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

        assert_eq!(
            stop(home.path(), paneflow_serve::DRAIN_WAIT).expect("stop answers"),
            super::super::EXIT_RUNTIME
        );
        assert_eq!(status_report(home.path()).0["state"], "running");
        server.stop().unwrap();
        worker.stop();
        assert_eq!(
            stop(home.path(), std::time::Duration::from_millis(100)).expect("stop answers"),
            EXIT_OK,
            "stopping a worker that is not running is not an error"
        );
    }
}
