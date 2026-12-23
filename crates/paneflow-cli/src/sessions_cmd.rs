use std::time::Duration;

use clap::Subcommand;
use paneflow_serve::controller::Bootstrap;
use paneflow_serve::protocol::CAPABILITY_SESSION_RUNTIME_RESUME;
use serde_json::{Value, json};

use super::server::{Frame, Server};
use super::{CliError, EXIT_OK};

const FRAME_WAIT: Duration = Duration::from_millis(250);

#[derive(Subcommand, Debug)]
pub enum SessionsCommand {
    #[command(
        about = "Resume a session's runtime through the worker (refused unless the worker advertises session.runtime.resume)"
    )]
    Resume {
        #[arg(help = "Session id as the worker publishes it")]
        session: String,
    },
}

pub fn run(
    command: Option<SessionsCommand>,
    follow: bool,
    json_out: bool,
) -> Result<i32, CliError> {
    let server = super::server::server()?;
    match command {
        Some(SessionsCommand::Resume { session }) => resume(server, &session),
        None if follow => stream(server, json_out),
        None => list(server, json_out),
    }
}

fn bootstrap_of(answered: &Value, resumed: bool) -> Result<Bootstrap, CliError> {
    let identity = serde_json::from_value(answered["worker"].clone()).map_err(|error| {
        CliError::runtime(format!(
            "the server did not answer with a worker identity: {error}"
        ))
    })?;
    let sessions: Vec<Value> = answered["sessions"].as_array().cloned().unwrap_or_default();
    Ok(Bootstrap {
        identity: Box::new(identity),
        core_connected: answered["core_connected"].as_bool().unwrap_or_default(),
        fresh: sessions.clone(),
        sessions,
        resumed,
    })
}

fn list(server: &Server, json_out: bool) -> Result<i32, CliError> {
    let bootstrap = bootstrap_of(&server.call("agent.snapshot", json!({}))?, false)?;
    if json_out {
        print_line(&bootstrap.to_value())?;
    } else {
        print_bootstrap(&bootstrap);
    }
    Ok(EXIT_OK)
}

fn resume(server: &Server, session: &str) -> Result<i32, CliError> {
    let identity = server.call("worker.hello", json!({}))?;
    let advertised = identity["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|capability| capability == CAPABILITY_SESSION_RUNTIME_RESUME);
    if !advertised {
        return Err(CliError::runtime(format!(
            "capability not advertised: {CAPABILITY_SESSION_RUNTIME_RESUME}"
        )));
    }
    Err(CliError::runtime(format!(
        "the worker advertises {CAPABILITY_SESSION_RUNTIME_RESUME} but this CLI cannot drive it yet \
         (session {session})"
    )))
}

fn print_header(header: &Value, resumed: bool, json_out: bool) -> Result<(), CliError> {
    let bootstrap = bootstrap_of(header, resumed)?;
    if json_out {
        print_line(&bootstrap.to_value())
    } else {
        print_bootstrap(&bootstrap);
        Ok(())
    }
}

fn stream(server: &Server, json_out: bool) -> Result<i32, CliError> {
    let _ = ctrlc::set_handler(|| std::process::exit(EXIT_OK));
    let header = server.follow("agent.follow", json!({}))?;
    print_header(&header, false, json_out)?;
    loop {
        match server.next_frame("agent.follow", FRAME_WAIT) {
            Frame::Data(event) if event["type"] == "event" => {
                if json_out {
                    print_line(&event)?;
                } else {
                    println!("{}", human_event(&event));
                }
            }
            Frame::Data(_) | Frame::Quiet => {}
            Frame::Restarted => {
                let header = server.follow("agent.follow", json!({}))?;
                print_header(&header, true, json_out)?;
            }
            Frame::Ended(reason) => {
                return Err(CliError::runtime(format!(
                    "the agent stream ended: {reason}"
                )));
            }
        }
    }
}

fn print_line(value: &Value) -> Result<(), CliError> {
    let rendered = serde_json::to_string(value)
        .map_err(|error| CliError::runtime(format!("failed to render JSON: {error}")))?;
    println!("{rendered}");
    Ok(())
}

fn print_bootstrap(bootstrap: &Bootstrap) {
    println!(
        "worker {} protocol {} pid {} core {} capabilities {}",
        bootstrap.identity.version,
        bootstrap.identity.protocol,
        bootstrap.identity.pid,
        if bootstrap.core_connected {
            "connected"
        } else {
            "disconnected"
        },
        bootstrap.identity.capabilities.join(","),
    );
    for session in &bootstrap.fresh {
        println!("{}", human_event(session));
    }
}

fn human_event(value: &Value) -> String {
    let session = value["session"].as_str().unwrap_or("?");
    let status = value["status"].as_str().unwrap_or("idle");
    let source = value["activity_source"].as_str().unwrap_or("none");
    let runtime = value["runtime_id"].as_str().unwrap_or("-");
    let notify = value["notify"]["kind"]
        .as_str()
        .map(|kind| format!(" notify:{kind}"))
        .unwrap_or_default();
    format!("{session}  {status:<9} {source:<7} {runtime}{notify}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_human_line_names_the_state_its_source_and_its_attention() {
        let line = human_event(&json!({
            "session": "01JABC",
            "status": "idle",
            "activity_source": "declared",
            "runtime_id": "com.anthropic.claude-code",
            "notify": {"kind": "finished"},
        }));
        assert!(line.contains("01JABC"));
        assert!(line.contains("idle"));
        assert!(line.contains("declared"));
        assert!(line.contains("com.anthropic.claude-code"));
        assert!(line.contains("notify:finished"));
    }
}
