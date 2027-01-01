use std::path::Path;
use std::time::Duration;

use paneflow_ipc_client::line_wire::{LineRead, Wire};
use serde_json::{Value, json};

use crate::protocol::{
    MAX_CONTROL_FRAME_BYTES, METHOD_WORKER_HELLO, METHOD_WORKER_SHUTDOWN, WORKER_PROTOCOL_VERSION,
    WorkerIdentity,
};

pub(crate) const END_WAIT: Duration = Duration::from_secs(15);
const REPLY_WAIT: Duration = Duration::from_secs(10);

pub(crate) fn agreed_to_stop(home: &Path) -> bool {
    let Some(worker) = recorded(home) else {
        return false;
    };
    match ask_to_stop(&worker) {
        Ok(()) => {
            log::info!(
                "paneflow-serve: stopping the worker {} (pid {}) that an earlier version left running",
                worker.version,
                worker.pid
            );
            true
        }
        Err(reason) => {
            log::warn!(
                "paneflow-serve: the worker {} (pid {}) of an earlier version did not agree to stop: {reason}",
                worker.version,
                worker.pid
            );
            false
        }
    }
}

fn recorded(home: &Path) -> Option<WorkerIdentity> {
    crate::bootstrap::read_instance_record(home).filter(|worker| {
        !worker.in_server
            && worker.name == "paneflow-serve"
            && paneflow_home::home_fingerprint(Path::new(&worker.home))
                == paneflow_home::home_fingerprint(home)
    })
}

fn ask_to_stop(worker: &WorkerIdentity) -> Result<(), String> {
    let mut wire = Wire::connect_with_timeout(
        Path::new(&worker.endpoint),
        MAX_CONTROL_FRAME_BYTES,
        REPLY_WAIT,
    )
    .map_err(|error| error.to_string())?;
    let hello = json!({"client": "paneflow-server", "protocol": WORKER_PROTOCOL_VERSION});
    let answered = call(&mut wire, 1, METHOD_WORKER_HELLO, hello)?;
    if serde_json::from_value::<WorkerIdentity>(answered)
        .ok()
        .as_ref()
        != Some(worker)
    {
        return Err(format!("another process answers on {}", worker.endpoint));
    }
    let reply = call(&mut wire, 2, METHOD_WORKER_SHUTDOWN, json!({}))?;
    if reply["stopping"] != true {
        return Err(format!("it answered {reply}"));
    }
    Ok(())
}

fn call(wire: &mut Wire, id: u64, method: &str, params: Value) -> Result<Value, String> {
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    wire.write_json_with_timeout(&request, REPLY_WAIT)
        .map_err(|error| format!("{method}: {error}"))?;
    let line = match wire.read_line(REPLY_WAIT) {
        Ok(LineRead::Line(line)) => line,
        Ok(LineRead::Eof) => return Err(format!("{method}: it closed the connection")),
        Ok(LineRead::Idle) => return Err(format!("{method}: no answer within {REPLY_WAIT:?}")),
        Ok(LineRead::TooLong) => return Err(format!("{method}: the answer is too long")),
        Err(error) => return Err(format!("{method}: {error}")),
    };
    let mut reply: Value =
        serde_json::from_str(&line).map_err(|error| format!("{method}: {error}"))?;
    match reply.get("error") {
        Some(error) => Err(format!("{method}: {error}")),
        None => Ok(reply["result"].take()),
    }
}
