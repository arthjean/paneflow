use std::path::Path;

use clap::Subcommand;
use paneflow_host::protocol::ClientHello;
use paneflow_host::{HostClient, Probe};
use serde_json::{Value, json};

use super::{CliError, EXIT_OK, EXIT_RUNTIME};

const CLIENT_NAME: &str = "paneflow-cli";

#[derive(Subcommand, Debug)]
pub enum HostCommand {
    #[command(
        about = "Start the detached local host for this PANEFLOW_HOME, or adopt the one already serving it"
    )]
    Start,
    #[command(about = "Report the host serving this PANEFLOW_HOME and every session it knows")]
    Status,
    #[command(
        hide = true,
        about = "Retired: `paneflow server stop` stops the server"
    )]
    Stop {
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        _retired: Vec<String>,
    },
}

const RETIRED_STOP: &str = "`paneflow host stop` is retired and stopped nothing: the host runs inside the Paneflow server; run `paneflow server stop` to stop the server and the programs it runs";

pub fn run(command: HostCommand) -> Result<i32, CliError> {
    if let HostCommand::Stop { .. } = command {
        return Err(CliError::runtime(RETIRED_STOP));
    }
    let home = paneflow_home::paneflow_home().ok_or_else(|| {
        CliError::runtime("cannot resolve the Paneflow state home; set PANEFLOW_HOME")
    })?;
    match command {
        HostCommand::Start => start(&home),
        HostCommand::Status => status(&home),
        HostCommand::Stop { .. } => Err(CliError::runtime(RETIRED_STOP)),
    }
}

fn start(home: &Path) -> Result<i32, CliError> {
    let controller = std::env::current_exe()
        .map_err(|e| CliError::runtime(format!("cannot locate the paneflow executable: {e}")))?;
    let adoption = super::server::announcing_a_wait(home, || {
        paneflow_bootstrap::host::ensure(home, &controller, CLIENT_NAME)
    })
    .map_err(|e| CliError::runtime(e.to_string()))?;
    super::print_json(&json!({
        "home": home.display().to_string(),
        "started": adoption.started,
        "executable": adoption.executable,
        "identity": adoption.identity,
    }))?;
    Ok(EXIT_OK)
}

fn status(home: &Path) -> Result<i32, CliError> {
    let (report, code) = status_report(home)?;
    super::print_json(&report)?;
    Ok(code)
}

fn status_report(home: &Path) -> Result<(Value, i32), CliError> {
    let endpoint = paneflow_host::endpoint::host_endpoint_path(home);
    let hello = ClientHello::local(CLIENT_NAME);
    let report = match paneflow_host::probe(home, &endpoint, &hello) {
        Probe::Running(identity) => {
            let mut client = HostClient::connect(&endpoint, &hello)
                .map_err(|e| CliError::runtime(e.to_string()))?;
            let status = client.call("host.status", json!({})).unwrap_or(Value::Null);
            let helpers = status["helpers"].clone();
            let resources = status["resources"].clone();
            let listed = client
                .call("session.list", json!({}))
                .map_err(|e| CliError::runtime(e.to_string()))?;
            let sessions: Vec<Value> = listed["sessions"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(session_line)
                .collect();
            let live = sessions
                .iter()
                .filter(|s| s["live"].as_bool() == Some(true))
                .count();
            json!({
                "state": "running",
                "home": home.display().to_string(),
                "endpoint": endpoint.display().to_string(),
                "identity": *identity,
                "helpers": helpers,
                "resources": resources,
                "live_sessions": live,
                "sessions": sessions,
            })
        }
        Probe::Unreachable(error) => json!({
            "state": "unreachable",
            "home": home.display().to_string(),
            "endpoint": endpoint.display().to_string(),
            "error": error.to_string(),
            "last_instance_record": paneflow_host::bootstrap::read_instance_record(home),
            "last_instance_record_verified": false,
        }),
        Probe::Incompatible(message) => json!({
            "state": "incompatible",
            "home": home.display().to_string(),
            "endpoint": endpoint.display().to_string(),
            "message": message,
        }),
        Probe::Busy(message) => {
            return Ok((
                json!({
                    "state": "busy",
                    "home": home.display().to_string(),
                    "endpoint": endpoint.display().to_string(),
                    "message": format!(
                        "the host is running but every connection slot is taken ({message}); retry once other clients disconnect"
                    ),
                }),
                EXIT_RUNTIME,
            ));
        }
        Probe::Unanswered(message) | Probe::HungUp(message) => json!({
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
    Ok((report, EXIT_OK))
}

fn session_line(row: Value) -> Value {
    json!({
        "session": row["session"],
        "generation": row["generation"],
        "workspace": row["workspace"],
        "title": row["title"],
        "cwd": row["cwd"],
        "shell": row["shell"],
        "pid": row["pid"],
        "lifecycle": row["lifecycle"],
        "live": row["live"],
        "owned": row["owned"],
        "reconnection": row["reconnection"],
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn status_reports_a_host_with_every_connection_slot_taken_as_busy() {
        let home = tempfile::tempdir().expect("home");
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("a host");
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .expect("the host serves its endpoint");
        let limit = HostClient::connect(&endpoint, &ClientHello::local(CLIENT_NAME))
            .expect("the host answers")
            .call("host.status", json!({}))
            .expect("host.status answers")["resources"]["connections"]["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .expect("host.status reports its connection limit");
        let settled = Instant::now() + Duration::from_secs(20);
        while server.active_connections() > 0 {
            assert!(Instant::now() < settled, "the first connection is released");
            std::thread::sleep(Duration::from_millis(10));
        }
        let held: Vec<_> = (0..limit)
            .map(|_| std::os::unix::net::UnixStream::connect(&endpoint).expect("a slot"))
            .collect();
        while server.active_connections() < limit {
            assert!(
                Instant::now() < settled,
                "every held connection is accepted"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let (report, code) = status_report(home.path()).expect("status answers");

        assert_eq!(report["state"], "busy", "{report}");
        assert!(
            report["message"]
                .as_str()
                .is_some_and(|message| message.contains("every connection slot is taken")),
            "{report}"
        );
        assert_eq!(code, EXIT_RUNTIME);
        drop(held);
        server.stop().expect("the host stops");
    }
}
