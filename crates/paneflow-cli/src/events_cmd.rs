use std::time::Duration;

use paneflow_api::methods::events::{
    CLIENT_CHANGED, CLIENT_CONNECTED, CLIENT_CONNECTION_CHANGED, CLIENT_DISCONNECTED,
    CLIENT_JOINED, CLIENT_LEFT, CLIENT_PERFORMED,
};
use paneflow_serve::controller::EventRequest;
use serde_json::{Value, json};

use super::{CliError, EXIT_OK};

const FRAME_WAIT: Duration = Duration::from_millis(250);

const ID_FIELDS: &[&str] = &[
    "workspace_id",
    "tab_id",
    "slot_id",
    "pane_id",
    "surface_id",
    "session",
];

pub(super) fn request(
    types: &[String],
    since: Option<u64>,
    workspace: Option<u64>,
) -> EventRequest {
    EventRequest {
        types: types
            .iter()
            .flat_map(|entry| entry.split(','))
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect(),
        workspace_id: workspace,
        since,
        epoch: None,
    }
}

pub(super) fn human_line(event: &Value) -> String {
    if let Some(data) = event.get("data").filter(|_| event.get("seq").is_none()) {
        let kind = event["type"].as_str().unwrap_or_default();
        let client = data["client_id"]
            .as_str()
            .or(data["client"]["client_id"].as_str());
        return match client {
            Some(id) => format!("{kind} client_id={id}"),
            None => kind.to_string(),
        };
    }
    let mut line = format!(
        "{} {}",
        event["seq"].as_u64().unwrap_or_default(),
        event["type"].as_str().unwrap_or_default()
    );
    for field in ID_FIELDS {
        match &event[*field] {
            Value::Null => {}
            Value::String(text) => line.push_str(&format!(" {field}={text}")),
            other => line.push_str(&format!(" {field}={other}")),
        }
    }
    line
}

pub(super) fn restarted_line(seq: u64, epoch: &str, json_out: bool) -> String {
    if json_out {
        json!({"type": "restarted", "seq": seq, "epoch": epoch}).to_string()
    } else {
        format!(
            "-- the worker restarted: the event sequence restarted at seq {seq} (epoch {epoch})"
        )
    }
}

pub(super) fn follow_params(request: &EventRequest) -> Value {
    let mut params = json!({});
    if !request.types.is_empty() {
        params["types"] = json!(request.types);
    }
    if let Some(workspace) = request.workspace_id {
        params["workspace_id"] = json!(workspace);
    }
    if let Some(since) = request.since {
        params["since"] = json!(since);
    }
    params
}

pub(super) fn run(
    types: &[String],
    since: Option<u64>,
    workspace: Option<u64>,
    all: bool,
    json_out: bool,
) -> Result<i32, CliError> {
    let server = super::server::server()?;
    let follow = |since| {
        if all {
            server.call("workspace.attach_all", json!({"event_scope": "all"}))?;
        }
        server.follow(
            "events.follow",
            follow_params(&request(types, since, workspace)),
        )
    };
    let header = follow(since)?;
    let requested = request(types, None, workspace);
    let includes = |kind: &str| {
        all && matches!(
            kind,
            CLIENT_JOINED
                | CLIENT_CHANGED
                | CLIENT_LEFT
                | CLIENT_CONNECTED
                | CLIENT_CONNECTION_CHANGED
                | CLIENT_DISCONNECTED
                | CLIENT_PERFORMED
        ) && (requested.types.is_empty() || requested.types.iter().any(|entry| entry == kind))
    };
    let mut epoch = header["epoch"].as_str().unwrap_or_default().to_string();
    let _ = ctrlc::set_handler(|| std::process::exit(EXIT_OK));
    loop {
        match server.next_frame_including("events.follow", FRAME_WAIT, includes) {
            super::server::Frame::Data(event)
                if event["seq"].is_u64() || event["type"].as_str().is_some_and(includes) =>
            {
                if json_out {
                    println!("{event}");
                } else {
                    println!("{}", human_line(&event));
                }
            }
            super::server::Frame::Data(_) | super::server::Frame::Quiet => {}
            super::server::Frame::Restarted => {
                let header = follow(None)?;
                let now = header["epoch"].as_str().unwrap_or_default().to_string();
                if now != epoch {
                    println!(
                        "{}",
                        restarted_line(header["seq"].as_u64().unwrap_or_default(), &now, json_out)
                    );
                    epoch = now;
                }
            }
            super::server::Frame::Ended(reason) => {
                return Err(CliError::runtime(format!(
                    "the event stream ended: {reason}"
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_and_since_map_to_the_follow_parameters() {
        let built = request(
            &[
                "terminal.*,pane.closed".to_string(),
                " layout.changed ".to_string(),
            ],
            Some(41),
            Some(7),
        );
        assert_eq!(built.types, ["terminal.*", "pane.closed", "layout.changed"]);
        assert_eq!(built.since, Some(41));
        assert_eq!(built.workspace_id, Some(7));
        assert_eq!(built.epoch, None);
    }

    #[test]
    fn a_human_line_carries_the_seq_the_type_and_every_id() {
        let line = human_line(&json!({
            "seq": 42,
            "ts": 1,
            "type": "pane.created",
            "workspace_id": 1,
            "tab_id": 2,
            "pane_id": 5,
            "data": {},
        }));
        assert_eq!(line, "42 pane.created workspace_id=1 tab_id=2 pane_id=5");
        let line =
            human_line(&json!({"seq": 3, "type": "terminal.bell", "session": "s-1", "data": {}}));
        assert_eq!(line, "3 terminal.bell session=s-1");
    }
}
