use paneflow_ipc_client::IpcTransport;
use serde_json::{Value, json};

use super::selector::{Pane, resolve_target};
use super::server::Frame;
use super::{CliError, EXIT_OK};

const FRAME_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

fn concerns(event: &Value, pane: Option<&Pane>) -> bool {
    pane.is_none_or(|pane| match pane {
        Pane::Layout(_) => event["surface_id"] == pane.json(),
        Pane::Outside { session } => event["session"] == session.as_str(),
    })
}

pub fn watch(
    client: &impl IpcTransport,
    surface: Option<&str>,
    types: &[String],
    events_only: bool,
) -> Result<i32, CliError> {
    let surface = match surface {
        Some(selector) => {
            Some(resolve_target(client, selector).map_err(|e| CliError::target(e.message))?)
        }
        None => None,
    };
    let mut params = json!({});
    if !types.is_empty() {
        params["types"] = json!(types);
    }
    let server = super::server::server()?;
    let header = server
        .follow("events.follow", params.clone())
        .map_err(|error| CliError::target(format!("watch failed: {}", error.message)))?;
    let _ = ctrlc::set_handler(|| std::process::exit(EXIT_OK));
    if !events_only {
        println!("{header}");
    }
    loop {
        match server.next_frame("events.follow", FRAME_WAIT) {
            Frame::Data(event) if event["seq"].is_u64() => {
                if concerns(&event, surface.as_ref()) {
                    println!("{event}");
                }
            }
            Frame::Data(_) | Frame::Quiet => {}
            Frame::Restarted => {
                let header = server.follow("events.follow", params.clone())?;
                if !events_only {
                    println!("{header}");
                }
            }
            Frame::Ended(reason) => {
                return Err(CliError::target(format!("watch failed: {reason}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_filter_keeps_only_the_events_that_name_that_surface() {
        assert!(concerns(
            &json!({"type": "pane.created", "surface_id": 4}),
            Some(&Pane::of_layout(4))
        ));
        assert!(!concerns(
            &json!({"type": "pane.created", "surface_id": 5}),
            Some(&Pane::of_layout(4))
        ));
        assert!(!concerns(
            &json!({"type": "workspace.created"}),
            Some(&Pane::of_layout(4))
        ));
        assert!(concerns(&json!({"type": "workspace.created"}), None));
    }
}
