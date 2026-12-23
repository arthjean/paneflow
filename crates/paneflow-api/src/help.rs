use serde_json::{Value, json};

use crate::descriptor::Descriptor;

pub const HELP_PATH: &str = "/api/help";
pub const LLMS_PATH: &str = "/llms.txt";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventSpec {
    pub name: &'static str,
    pub summary: &'static str,
}

pub const FOLLOWED_EVENT_NOTE: &str = "Sent after client.follow names the stream of the same name; the payload is one frame of that stream, as the stream's own method describes it.";

pub const EVENTS: &[EventSpec] = &[
    EventSpec {
        name: "hosts_changed",
        summary: "The server saved a new host list. Call hosts.list unless its last hash matches the hash in this event.",
    },
    EventSpec {
        name: "client.perform",
        summary: "A client.perform names this client: run the action and answer with client.reply {request_id, result} or {request_id, error}. The payload carries request_id, action and args.",
    },
    EventSpec {
        name: "event_dropped",
        summary: "An event was larger than the message limit and was not delivered. The payload carries event_type and, when known, session_id: re-read the state it concerned.",
    },
    EventSpec {
        name: "workspace_view_changed",
        summary: "Sent to clients attached to the workspace (workspace.attach or workspace.attach_all) when its view changes. The payload carries workspace_id and data.revision, not the view: a client holding a lower revision reads workspace.view. Titles, program status and agent state never send it.",
    },
    EventSpec {
        name: "workspace_detached_changed",
        summary: "Sent to clients attached to a workspace when its detached inventory changes. The payload carries workspace_id and data.revision. Read workspace.detached to refresh the inventory, even if the visible view revision is unchanged.",
    },
    EventSpec {
        name: "workspaces_changed",
        summary: "Sent to every attached client when a workspace is added, removed, renamed, reordered or made active: read workspace.list.",
    },
    EventSpec {
        name: "surface_event",
        summary: "Sent to attached clients when a terminal's title, working directory, foreground process, program status, resume record or bell changes, when it exits, or when its session starts or runs again under the same id. A window can name a session in the layout before it starts it: terminal.started tells when to attach. The payload carries surface_id, session, type (the terminal.* event) and payload (its newest value); several changes of one kind in one flush send only the newest.",
    },
    EventSpec {
        name: "agent_changed",
        summary: "Sent to attached clients when the agent in a terminal changes state. The payload carries surface_id, session and payload {tool, previous, state}.",
    },
    EventSpec {
        name: "tab.created",
        summary: "One of the layout events (workspace.*, tab.*, pane.*, surface.*, layout.changed) of an attached workspace, sent before the workspace_view_changed of the same change. The payload names the workspace, tab, pane or surface it concerns.",
    },
    EventSpec {
        name: "events.follow",
        summary: FOLLOWED_EVENT_NOTE,
    },
    EventSpec {
        name: "agent.follow",
        summary: FOLLOWED_EVENT_NOTE,
    },
    EventSpec {
        name: "approval.follow",
        summary: FOLLOWED_EVENT_NOTE,
    },
    EventSpec {
        name: "prompt.follow",
        summary: FOLLOWED_EVENT_NOTE,
    },
];

pub fn method_entry(descriptor: &Descriptor, since: u32) -> Value {
    let spec = &descriptor.spec;
    json!({
        "name": spec.name,
        "description": spec.summary,
        "since_revision": since,
        "ordered": spec.ordered,
        "stream": descriptor.is_stream(),
        "reply": spec.reply.label(),
        "gate": spec.gate.label(),
        "gate_note": spec.gate.note(),
        "audience": spec.audience.label(),
        "scope": spec.scope.label(),
        "scope_note": spec.scope.note(),
        "params": descriptor.params_schema(),
        "result": descriptor.result_schema(),
        "examples": descriptor
            .examples()
            .into_iter()
            .map(|example| json!({"params": example.params, "result": example.result}))
            .collect::<Vec<_>>(),
    })
}

pub fn help_document(server: Value, protocol: Value, methods: Vec<Value>) -> Value {
    json!({
        "server": server,
        "protocol": protocol,
        "methods": methods,
        "events": EVENTS
            .iter()
            .map(|event| json!({"name": event.name, "description": event.summary}))
            .collect::<Vec<_>>(),
    })
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "-".to_string(),
        other => other.to_string(),
    }
}

fn field_lines(schema: &Value, out: &mut String) {
    let root = schema;
    let object = match schema.get("properties") {
        Some(_) => schema,
        None => schema
            .get("anyOf")
            .or_else(|| schema.get("oneOf"))
            .and_then(Value::as_array)
            .and_then(|forms| forms.iter().find(|form| form.get("properties").is_some()))
            .unwrap_or(root),
    };
    let required: Vec<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(fields) = object.get("properties").and_then(Value::as_object) else {
        out.push_str("  (no fields)\n");
        return;
    };
    if fields.is_empty() {
        out.push_str("  (no fields)\n");
    }
    for (name, field) in fields {
        let kind = field
            .get("type")
            .map(text)
            .or_else(|| field.get("$ref").map(text))
            .unwrap_or_else(|| "any".to_string());
        let presence = if required.contains(&name.as_str()) {
            "required"
        } else {
            "optional"
        };
        let about = field
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        out.push_str(&format!("  - `{name}` ({kind}, {presence}) {about}\n"));
    }
}

pub fn llms_txt(help: &Value) -> String {
    let server = &help["server"];
    let protocol = &help["protocol"];
    let mut out = format!(
        "# {} {}\n\n> Every client of this server (the Paneflow app, the paneflow CLI, scripts, agents) uses the same API. This guide is rendered by the server from the descriptors that authorize each call, so it describes exactly the server that answered.\n\n",
        text(&server["name"]),
        text(&server["version"])
    );
    out.push_str("## Protocol\n\n");
    let control = &protocol["control"];
    out.push_str(&format!(
        "- Control: `GET {}` upgrades to a WebSocket with the subprotocol `{}`. The first message is `{{\"type\":\"hello\",\"api_revision\":N,\"api_min_revision\":M,\"client\":{{\"kind\",\"name\",\"version\",\"platform\"}}}}`, at most {} bytes, sent within {} s; the server answers `welcome` with the chosen revision, the client id and a reconnect token. A client that answers `client.perform` lists its actions in `client.actions`, and `client.list` reports them. Requests are `{{\"type\":\"request\",\"id\",\"method\",\"payload\"}}` and answered by `{{\"type\":\"response\",\"id\",\"payload\"}}` or `{{\"type\":\"response\",\"id\",\"error\":{{\"code\",\"message\"}}}}`. A client may send a request before the previous one is answered. Requests to methods marked ordered apply one at a time per connection, in the order they arrive on it; ordered requests sent on two connections, or before and after a reconnect, keep no order between them. An ordered request that fails in its method still lets the next one run. A request refused for capacity (`refused`, \"too many pending requests\") never runs and is answered at once, so its answer can arrive before the answers to earlier ordered requests. Other requests may run concurrently and answer in any order, so match each response to its request by `id`. Events are `{{\"type\":\"event\",\"seq\",\"payload\":{{\"type\",\"payload\"}}}}` with a gap-free `seq`.\n",
        text(&control["path"]),
        text(&control["subprotocol"]),
        text(&control["hello_bytes"]),
        text(&control["hello_deadline_s"]),
    ));
    let data = &protocol["data"];
    out.push_str(&format!(
        "- Data: `data.connect` returns a one-time ticket; `GET {}` upgrades to a binary WebSocket with the subprotocol `{}`, opened by HELLO `0x01` and the ticket. The stream starts with a snapshot of the terminal, then carries its bytes; resize, theme, clear, reset and child exit travel in-band as `ESC _ {};<nonce>;<json> ESC \\`. A dropped stream resumes by byte count for {} s. A HELLO that appends the token of the stream it replaces also gets, after the snapshot, a `missed` message: the notifications and the last clipboard copy the program asked for since the snapshot of that stream, numbered in order from 1, with the age of that copy in `age_ms`; then a `facts` message: the current `title`, `cwd` (null when the program never set them) and `progress` (null when there is none), with the age of that progress in `age_ms`.\n",
        text(&data["path"]),
        text(&data["subprotocol"]),
        text(&data["inband_prefix"]),
        text(&data["resume_window_s"]),
    ));
    let call = &protocol["call"];
    out.push_str(&format!(
        "- One-shot: `POST {}` with `{{\"api_revision\",\"method\",\"payload\"}}` answers `{{\"payload\"}}` or `{{\"error\"}}`, with the same authorization as the control connection.\n",
        text(&call["path"])
    ));
    out.push_str(&format!(
        "- Description: `GET {HELP_PATH}` returns this guide as JSON, with the JSON Schema of every method's arguments and result; `GET {LLMS_PATH}` returns it as text.\n"
    ));
    out.push_str(&format!(
        "- Revisions: this server speaks API revisions {} to {}. A client names the newest it knows; the server translates older shapes.\n\n",
        text(&protocol["api_min_revision"]),
        text(&protocol["api_revision"])
    ));
    out.push_str("## Limits\n\n");
    for (name, value) in [
        ("hello size", &control["hello_bytes"]),
        ("hello deadline (s)", &control["hello_deadline_s"]),
        ("message size", &control["max_message_bytes"]),
        (
            "requests pending per connection",
            &control["max_pending_requests"],
        ),
        ("event backlog", &control["event_backlog_bytes"]),
        ("ping interval (s)", &control["ping_interval_s"]),
        ("pong timeout (s)", &control["pong_timeout_s"]),
        ("missed pings before close", &control["missed_pings"]),
        ("reconnect grace (s)", &control["reconnect_grace_s"]),
        ("data message size", &data["max_message_bytes"]),
        ("data ticket lifetime (s)", &data["ticket_lifetime_s"]),
        ("data handshake deadline (s)", &data["handshake_deadline_s"]),
        ("one-shot body size", &call["body_bytes"]),
    ] {
        out.push_str(&format!("- {name}: {}\n", text(value)));
    }
    out.push_str("\nA request past the pending limits is refused with `refused` and data `{reason: busy}` before it runs; send it again after a pause.\n");
    out.push_str("If a method panics while handling a request, the server answers with `internal` (status 500). The connection stays open, and later ordered requests still run in arrival order.\n");
    out.push_str("If the connection closes before a response arrives, for example because the server stops, the outcome of that request is unknown: it may have run, in full or in part. Check the state before sending it again.\n");
    out.push_str("\n## Methods\n\n");
    for method in help["methods"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "### {}\n\n{}\n\n",
            text(&method["name"]),
            text(&method["description"])
        ));
        let mut traits = vec![format!("reply {}", text(&method["reply"]))];
        if method["ordered"] == true {
            traits.push("ordered".to_string());
        }
        if method["stream"] == true {
            traits.push("stream: follow it with client.follow".to_string());
        }
        if method["gate"] != "none" {
            traits.push(format!("gate {}", text(&method["gate"])));
        }
        if method["scope"] != "none" {
            traits.push(format!("scope {}", text(&method["scope"])));
        }
        out.push_str(&format!("{}\n\n", traits.join(", ")));
        for note in ["gate_note", "scope_note"] {
            if let Some(note) = method[note].as_str() {
                out.push_str(&format!("{note}\n\n"));
            }
        }
        out.push_str("Arguments:\n");
        field_lines(&method["params"], &mut out);
        out.push_str("\nResult:\n");
        field_lines(&method["result"], &mut out);
        if let Some(example) = method["examples"].as_array().and_then(|all| all.first()) {
            out.push_str(&format!(
                "\nExample: `{}` answers `{}`\n",
                example["params"], example["result"]
            ));
        }
        out.push('\n');
    }
    out.push_str("## Events\n\n");
    for event in help["events"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "- `{}`: {}\n",
            text(&event["name"]),
            text(&event["description"])
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_descriptor_carries_a_description() {
        let catalog = crate::host_catalog().expect("the catalog builds");
        let missing: Vec<&str> = catalog
            .iter()
            .filter(|descriptor| descriptor.spec.summary.trim().is_empty())
            .map(Descriptor::name)
            .collect();
        assert!(
            missing.is_empty(),
            "these methods have no description: {}",
            missing.join(", ")
        );
    }

    #[test]
    fn every_event_carries_a_description() {
        for event in EVENTS {
            assert!(!event.summary.trim().is_empty(), "{}", event.name);
        }
    }

    #[test]
    fn a_method_entry_carries_both_schemas_and_names_no_owner() {
        let catalog = crate::host_catalog().expect("the catalog builds");
        let entry = method_entry(catalog.get("surface.read").expect("surface.read"), 1);
        assert_eq!(entry["name"], "surface.read");
        assert!(
            entry["params"]["properties"]["lines"].is_object(),
            "{entry}"
        );
        assert!(
            entry["result"]["properties"]["total_lines"].is_object(),
            "{entry}"
        );
        assert!(entry.get("owner").is_none(), "{entry}");
        assert!(entry.get("fallback").is_none(), "{entry}");
    }

    #[test]
    fn the_text_guide_renders_the_protocol_the_limits_every_method_and_every_event() {
        let catalog = crate::host_catalog().expect("the catalog builds");
        let methods: Vec<Value> = ["surface.read", "agent.follow"]
            .iter()
            .map(|name| method_entry(catalog.get(name).expect(name), 1))
            .collect();
        let help = help_document(
            json!({"name": "Paneflow server", "version": "1.2.3"}),
            json!({
                "api_revision": 1,
                "api_min_revision": 1,
                "control": {"path": "/api/control", "subprotocol": "paneflow.control.v1", "hello_bytes": 512, "hello_deadline_s": 5, "max_message_bytes": 1048576},
                "data": {"path": "/api/data", "subprotocol": "paneflow.data.terminal.v1", "inband_prefix": "paneflow1", "resume_window_s": 60},
                "call": {"path": "/api/call", "body_bytes": 1048576},
            }),
            methods,
        );
        let guide = llms_txt(&help);
        for expected in [
            "# Paneflow server 1.2.3",
            "## Protocol",
            "paneflow.control.v1",
            "Requests to methods marked ordered apply one at a time per connection, in the order they arrive on it",
            "ordered requests sent on two connections, or before and after a reconnect, keep no order between them",
            "An ordered request that fails in its method still lets the next one run",
            "never runs and is answered at once, so its answer can arrive before the answers to earlier ordered requests",
            "match each response to its request by `id`",
            "/api/data",
            "/api/call",
            "## Limits",
            "- message size: 1048576",
            "`{reason: busy}` before it runs",
            "answers with `internal` (status 500)",
            "the outcome of that request is unknown",
            "### surface.read",
            "`lines`",
            "`total_lines`",
            "### agent.follow",
            "stream: follow it with client.follow",
            "## Events",
            "`client.perform`",
            "`event_dropped`",
        ] {
            assert!(
                guide.contains(expected),
                "{expected} missing from:\n{guide}"
            );
        }
    }
}
