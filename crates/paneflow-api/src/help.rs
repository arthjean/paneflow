use serde_json::{Value, json};

use crate::descriptor::Descriptor;
use crate::methods::events::ClientEvent;
use crate::methods::surface_type::SurfaceType;

pub const HELP_PATH: &str = "/api/help";
pub const LLMS_PATH: &str = "/llms.txt";
pub const LLMS_HTML_PATH: &str = "/llms.html";

pub fn method_entry(descriptor: &Descriptor, since: u32) -> Value {
    let spec = &descriptor.spec;
    json!({
        "name": spec.name,
        "description": spec.summary,
        "since_revision": since,
        "ordered": spec.ordered,
        "stream": descriptor.is_stream(),
        "reply": spec.reply.label(),
        "audience": spec.audience.label(),
        "scope": spec.scope.label(),
        "scope_note": spec.scope.note(),
        "local": spec.local,
        "validation_notes": spec.notes,
        "params": descriptor.params_schema(),
        "result": descriptor.result_schema(),
        "examples": descriptor
            .examples()
            .into_iter()
            .map(|example| json!({"params": example.params, "result": example.result}))
            .collect::<Vec<_>>(),
    })
}

pub fn event_entry(event: &ClientEvent, since: u32) -> Value {
    json!({
        "name": event.name,
        "description": event.summary,
        "since_revision": since,
        "stream": event.is_stream(),
        "payload": event.payload_schema(),
        "examples": event.examples(),
    })
}

pub fn help_document(
    server: Value,
    protocol: Value,
    methods: Vec<Value>,
    events: Vec<Value>,
    surface_types: Vec<Value>,
) -> Value {
    json!({
        "server": server,
        "protocol": protocol,
        "methods": methods,
        "events": events,
        "surface_types": surface_types,
    })
}

pub fn surface_type_entry(known: &SurfaceType) -> Value {
    let methods: Vec<Value> = known
        .api
        .methods
        .iter()
        .map(|(name, method)| {
            json!({
                "name": name,
                "description": method.description,
                "invoke": {"method": "surface.call", "params": {"method": name}},
                "args_schema": method.input_schema,
                "output_schema": method.output_schema,
                "actions": method.actions,
            })
        })
        .collect();
    json!({
        "name": known.name,
        "description": known.description,
        "variants": known.variants.iter().map(|variant| &variant.variant).collect::<Vec<_>>(),
        "methods": methods,
        "events": known.api.events,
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
        "- Control: `GET {}` upgrades to a WebSocket with the subprotocol `{}`. The first message is `{{\"type\":\"hello\",\"api_revision\":N,\"api_min_revision\":M,\"client\":{{\"kind\",\"name\",\"version\",\"platform\"}}}}`, at most {} bytes, sent within {} s; the server answers `welcome` with the chosen revision, the client id and a reconnect token, to send as `reconnect_token` in the next hello after a cut. A client that answers `client.perform` lists its actions in `client.actions`, and `client.list` reports them. Requests are `{{\"type\":\"request\",\"id\",\"method\",\"payload\"}}` and answered by `{{\"type\":\"response\",\"id\",\"payload\"}}` or `{{\"type\":\"response\",\"id\",\"error\":{{\"code\",\"message\",\"status\",\"data\"?}}}}`. A client may send a request before the previous one is answered. Requests to methods marked ordered apply one at a time per connection, in the order they arrive on it; ordered requests sent on two connections, or before and after a reconnect, keep no order between them. Only surface.event on a surface without a process lets the next request run before it is answered: its events keep their order on that surface. An ordered request that fails in its method still lets the next one run. Other requests may run concurrently and answer in any order, so match each response to its request by `id`. Events are `{{\"type\":\"event\",\"seq\",\"payload\":{{\"type\",\"payload\"}}}}` with a gap-free `seq`; a response carries the `seq` of the last event sent before its request was read. A client may offer the WebSocket extension `permessage-deflate`: the server then compresses its messages from {} bytes up, each one alone, except the ones that carry a secret.\n",
        text(&control["path"]),
        text(&control["subprotocol"]),
        text(&control["hello_bytes"]),
        text(&control["hello_deadline_s"]),
        text(&control["compression_threshold_bytes"]),
    ));
    let data = &protocol["data"];
    out.push_str(&format!(
        "- Data: `data.connect` returns a one-time ticket; `GET {}` upgrades to a binary WebSocket with the subprotocol `{}`, opened by HELLO `0x01` and the ticket. The stream starts with a snapshot of the terminal, then carries its bytes; resize, theme, clear, reset and child exit travel in-band as `ESC _ {};<nonce>;<json> ESC \\`. A dropped stream resumes by byte count for {} s, and each WELCOME gives a new token. The previous token works until the server hears the pong to the ping it sends right after that WELCOME: when the connection is cut before the WELCOME arrives, resume again with the token you have. A network change can kill an open connection without a word while new ones work, so send a WebSocket ping on a quiet stream: a server of revision {} or later answers each with a pong. When the pong stays away for 30 s and a connection opened since that ping got an answer, drop the stream and resume it. A HELLO that appends the token of the stream it replaces also gets, after the snapshot, a `missed` message: the notifications and the last clipboard copy the program asked for since the snapshot of that stream, numbered in order from 1, with the age of that copy in `age_ms`; then a `facts` message: the current `title`, `cwd` (null when the program never set them) and `progress` (null when there is none), with the age of that progress in `age_ms`. A terminal of another host sends its `facts` after every snapshot, with `remote_generation`: the program shown. Send that number with input, and another program never gets it.\n",
        text(&data["path"]),
        text(&data["subprotocol"]),
        text(&data["inband_prefix"]),
        text(&data["resume_window_s"]),
        crate::history::ANSWERED_PINGS_REVISION,
    ));
    let surfaces = &data["surfaces"];
    out.push_str(&format!(
        "- Two-way data: `data.connect` with `surface_id` and `ref` returns a ticket for a stream of bytes that another surface serves, with the subprotocol `{}` unless the surface names another. Its WELCOME ends with 8 more bytes: how many bytes of yours the server has received, little-endian. A binary message carries 1 to {} bytes; an empty one closes its direction and leaves the other open. A text message is `{{\"taken\":T,\"until\":U}}`: its sender has taken T bytes and accepts bytes up to position U, counted from the start of the stream. Each side sends one as soon as the connection opens, starts with U = {}, and never sends past the U it was given. Keep the bytes you sent until they are taken: after a cut, RESUME with the count of bytes you received, then send again from the position in WELCOME, and close your direction again if you had closed it. Close with 1000 to leave the stream. The server ends a stream with one of these WebSocket closes:\n",
        text(&surfaces["subprotocol"]),
        text(&data["max_message_bytes"]),
        text(&surfaces["first_window_bytes"]),
    ));
    for end in surfaces["ends"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  - `{}`: {} \"{}\". {}\n",
            text(&end["name"]),
            text(&end["close_code"]),
            text(&end["close_reason"]),
            text(&end["meaning"])
        ));
    }
    let call = &protocol["call"];
    out.push_str(&format!(
        "- One-shot: `POST {}` with `{{\"api_revision\",\"method\",\"payload\"}}` answers `{{\"payload\"}}` or `{{\"error\"}}`, with the same authorization as the control connection.\n",
        text(&call["path"])
    ));
    out.push_str(&format!(
        "- Description: `GET {HELP_PATH}` returns this guide as JSON, with the JSON Schema of every method's arguments and result and of every event's payload; `GET {LLMS_PATH}` returns it as text and `GET {LLMS_HTML_PATH}` as a web page.\n"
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
        (
            "request and response bytes pending per connection",
            &control["max_pending_bytes"],
        ),
        (
            "estimated memory of one request payload once read",
            &control["max_payload_memory_bytes"],
        ),
        ("event backlog", &control["event_backlog_bytes"]),
        ("ping interval (s)", &control["ping_interval_s"]),
        ("pong timeout (s)", &control["pong_timeout_s"]),
        ("missed pings before close", &control["missed_pings"]),
        ("reconnect grace (s)", &control["reconnect_grace_s"]),
        (
            "idempotency key size",
            &control["max_idempotency_key_bytes"],
        ),
        (
            "idempotency key lifetime after the answer (s)",
            &control["idempotency_key_lifetime_s"],
        ),
        (
            "idempotency keys kept per client",
            &control["max_idempotency_keys"],
        ),
        (
            "longest time a close can be undone (s)",
            &control["max_undoable_for_secs"],
        ),
        ("data message size", &data["max_message_bytes"]),
        ("data ticket lifetime (s)", &data["ticket_lifetime_s"]),
        ("data handshake deadline (s)", &data["handshake_deadline_s"]),
        (
            "first window of each direction of a two-way stream",
            &surfaces["first_window_bytes"],
        ),
        (
            "largest window of each direction of a two-way stream",
            &surfaces["largest_window_bytes"],
        ),
        (
            "windows past the first, shared by all two-way streams",
            &surfaces["shared_window_bytes"],
        ),
        ("data ref size", &surfaces["ref_bytes"]),
        ("one-shot body size", &call["body_bytes"]),
    ] {
        out.push_str(&format!("- {name}: {}\n", text(value)));
    }
    out.push_str("\nPast the pending limits the server reads no further requests from that connection until an answer has left; nothing is refused, and other connections are not slowed. When the unread requests of all clients together fill the server, a client that has more than a few of them waiting, or that sends a large one, is read again as room returns. A payload of very many small values, whose memory once read would pass the limit above, is refused with `too_large`, and the connection stays open. It still answers pings while it holds little unread work, and sends pongs on its own while it does not read. A single request larger than the byte limit runs when nothing else is pending. A server older than revision ");
    out.push_str(&text(&control["idempotency_key_since_revision"]));
    out.push_str(" refuses such a request with `refused` and data `{reason: busy}` before it runs; send it again after a pause.\n");
    out.push_str("If a method panics while handling a request, the server answers with `internal` (status 500). The connection stays open, and later ordered requests still run in arrival order.\n");
    out.push_str("If the connection closes before a response arrives, for example because the server stops, the outcome of that request is unknown: it may have run, in full or in part. Check the state before sending it again, or make it safe to repeat with an `idempotency_key`. When a connection is cut, the server drops its requests that have not started and stops the calls that only wait for a person, an action or another client; what they started goes on.\n");
    out.push_str(&format!(
        "\n## Repeating a creation\n\n`{}` take an `idempotency_key` from revision {}, and `{}` from revision {}. Make up a random one for each thing to create and send it again with every repeat. The server keeps the answer of a creation that succeeded, or that failed to start a program in a pane or a session it did create, and gives it to a repeat with the same key and method; a `layout.apply` that only moves, closes or renames creates nothing, and its key is ignored. A repeat that arrives while the first call runs waits for it. Only the key is compared: other arguments sent with a known key are ignored. An answer says what the first call did, not what exists now. A call that created nothing is forgotten, and its repeat runs. No key is forgotten before its time to make room: once a client holds its share, or the server holds all it can, a creation with a new key does not run and is refused with `refused` and data `{{reason: too_many_idempotency_keys}}`; send it without a key, or later. A repeat whose answer was too large to keep does not run either and is refused with data `{{reason: idempotent_answer_not_kept}}`.\n\nOn a control connection a key belongs to the client: reconnect with the `reconnect_token`, and `client.keeps_idempotency_keys` in the welcome says whether earlier keys still count, which outlasts the reconnect grace. No other client can reach them. A one-shot call has no client, so its keys are shared by the one-shot calls of the same caller. Each run of `paneflow api call` is a new client: the same key in two runs creates two things. A Lua script that runs inside the server has no client either, and its keys are ignored. Keys live in memory, for the time and number above, and a server restart forgets them.\n",
        crate::retry::METHODS.join("`, `"),
        text(&control["idempotency_key_since_revision"]),
        crate::methods::session::SESSION_CREATE,
        crate::retry::keys_since(crate::methods::session::SESSION_CREATE),
    ));
    out.push_str("\n## Errors\n\nEvery error carries a `code`, a `message` and a numeric `status` with the meaning it has in HTTP.\n\n");
    for (code, status) in protocol["errors"].as_object().into_iter().flatten() {
        out.push_str(&format!("- `{code}`: {}\n", text(status)));
    }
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
        if method["scope"] != "none" {
            traits.push(format!("scope {}", text(&method["scope"])));
        }
        if method["local"] == true {
            traits.push(LOCAL_ONLY.to_string());
        }
        out.push_str(&format!("{}\n\n", traits.join(", ")));
        let notes = method["validation_notes"].as_array().into_iter().flatten();
        for note in notes.filter_map(Value::as_str) {
            out.push_str(&format!("- {note}\n"));
        }
        if method["validation_notes"]
            .as_array()
            .is_some_and(|notes| !notes.is_empty())
        {
            out.push('\n');
        }
        if let Some(note) = method["scope_note"].as_str() {
            out.push_str(&format!("{note}\n\n"));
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
            "### {}\n\n{}\n\n",
            text(&event["name"]),
            text(&event["description"])
        ));
        if event["stream"] == true {
            let examples = event["examples"].as_array().into_iter().flatten();
            let types: Vec<String> = examples
                .filter_map(|example| example["type"].as_str())
                .map(|kind| format!("`{kind}`"))
                .collect();
            out.push_str(&format!("Frame types: {}\n\n", types.join(", ")));
            continue;
        }
        let payload = &event["payload"];
        out.push_str("Payload:\n");
        field_lines(payload, &mut out);
        for example in event["examples"].as_array().into_iter().flatten() {
            out.push_str(&format!("\nExample: `{example}`\n"));
        }
        out.push('\n');
    }
    out.push_str("## Surface types\n\n`surface.create` creates a surface from a variant, and `surface.call` runs a method of its type. `surface_type.list` gives every schema.\n\n");
    for known in help["surface_types"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "### Type {}\n\n{}\n\nVariants: {}\n",
            text(&known["name"]),
            text(&known["description"]),
            code_names(known["variants"].as_array().into_iter().flatten())
        ));
        for method in known["methods"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "\nMethod `{}`: {}\n",
                text(&method["name"]),
                text(&method["description"])
            ));
            field_lines(&method["args_schema"], &mut out);
        }
        if let Some(events) = known["events"].as_object().filter(|held| !held.is_empty()) {
            let names: Vec<String> = events.keys().map(|name| format!("`{name}`")).collect();
            out.push_str(&format!("\nEvents: {}\n", names.join(", ")));
        }
        out.push('\n');
    }
    out
}

fn code_names<'a>(names: impl Iterator<Item = &'a Value>) -> String {
    names
        .map(|name| format!("`{}`", text(name)))
        .collect::<Vec<_>>()
        .join(", ")
}

const LOCAL_ONLY: &str = "local: only over this computer's own socket or pipe";

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const PAGE_STYLE: &str = ":root{color-scheme:light dark}body{font:15px/1.5 system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem}pre{overflow:auto;padding:.75rem;border:1px solid #8884;border-radius:6px}code,pre{font:13px/1.45 ui-monospace,monospace}section{border-top:1px solid #8884;margin-top:1.5rem}nav ul{columns:16rem;padding-left:1rem}td,th{text-align:left;padding:.15rem 1rem .15rem 0}";

fn code_block(title: &str, value: &Value, out: &mut String) {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_default();
    out.push_str(&format!(
        "<h4>{title}</h4>\n<pre>{}</pre>\n",
        escaped(&pretty)
    ));
}

fn index_list(title: &str, kind: &str, entries: &Value, out: &mut String) {
    out.push_str(&format!("<h3>{title}</h3>\n<ul>\n"));
    for entry in entries.as_array().into_iter().flatten() {
        let name = escaped(&text(&entry["name"]));
        out.push_str(&format!("<li><a href=\"#{kind}-{name}\">{name}</a></li>\n"));
    }
    out.push_str("</ul>\n");
}

fn heading(kind: &str, entry: &Value, traits: &[String], out: &mut String) {
    let name = escaped(&text(&entry["name"]));
    out.push_str(&format!(
        "<section id=\"{kind}-{name}\">\n<h3>{name}</h3>\n<p>{}</p>\n<p>{}</p>\n",
        escaped(&text(&entry["description"])),
        escaped(&traits.join(", "))
    ));
}

pub fn llms_html(help: &Value) -> String {
    let server = &help["server"];
    let title = escaped(&format!(
        "{} {}",
        text(&server["name"]),
        text(&server["version"])
    ));
    let mut out = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n<title>{title}</title>\n<style>{PAGE_STYLE}</style>\n</head>\n<body>\n<h1>{title}</h1>\n<p>The API this server answers, for people. Programs read <a href=\"{HELP_PATH}\">{HELP_PATH}</a>; the guide to the protocol is <a href=\"{LLMS_PATH}\">{LLMS_PATH}</a>.</p>\n<nav>\n"
    );
    index_list("Methods", "method", &help["methods"], &mut out);
    index_list("Events", "event", &help["events"], &mut out);
    index_list("Surface types", "type", &help["surface_types"], &mut out);
    out.push_str("</nav>\n<h2>Errors</h2>\n<table>\n<tr><th>Code</th><th>Status</th></tr>\n");
    for (code, status) in help["protocol"]["errors"].as_object().into_iter().flatten() {
        out.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td></tr>\n",
            escaped(code),
            escaped(&text(status))
        ));
    }
    out.push_str("</table>\n<h2>Methods</h2>\n");
    for method in help["methods"].as_array().into_iter().flatten() {
        let mut traits = vec![
            format!("since revision {}", text(&method["since_revision"])),
            format!("reply {}", text(&method["reply"])),
        ];
        if method["ordered"] == true {
            traits.push("ordered".into());
        }
        if method["local"] == true {
            traits.push(LOCAL_ONLY.into());
        }
        heading("method", method, &traits, &mut out);
        let notes: Vec<&str> = method["validation_notes"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([&method["scope_note"]])
            .filter_map(Value::as_str)
            .collect();
        if !notes.is_empty() {
            out.push_str("<ul>\n");
            for note in notes {
                out.push_str(&format!("<li>{}</li>\n", escaped(note)));
            }
            out.push_str("</ul>\n");
        }
        code_block("Arguments", &method["params"], &mut out);
        code_block("Result", &method["result"], &mut out);
        code_block("Examples", &method["examples"], &mut out);
        out.push_str("</section>\n");
    }
    out.push_str("<h2>Events</h2>\n");
    for event in help["events"].as_array().into_iter().flatten() {
        let traits = [format!("since revision {}", text(&event["since_revision"]))];
        heading("event", event, &traits, &mut out);
        code_block("Payload", &event["payload"], &mut out);
        code_block("Examples", &event["examples"], &mut out);
        out.push_str("</section>\n");
    }
    out.push_str("<h2>Surface types</h2>\n");
    for known in help["surface_types"].as_array().into_iter().flatten() {
        let variants: Vec<String> = known["variants"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect();
        heading("type", known, &variants, &mut out);
        code_block("Methods", &known["methods"], &mut out);
        code_block("Events", &known["events"], &mut out);
        out.push_str("</section>\n");
    }
    out.push_str("</body>\n</html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::surface_type::{SurfaceApi, SurfaceMethod, SurfaceVariant};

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
    fn the_web_page_escapes_what_a_description_or_an_example_holds() {
        let help = help_document(
            json!({"name": "<b>&", "version": "1"}),
            json!({}),
            vec![json!({"name": "demo", "description": "a < b", "examples": ["</pre><script>"]})],
            Vec::new(),
            Vec::new(),
        );
        let page = llms_html(&help);
        assert!(page.contains("a &lt; b"), "{page}");
        assert!(!page.contains("<script>"), "{page}");
        assert!(!page.contains("<b>"), "{page}");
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
                "errors": {"too_large": 413},
            }),
            methods,
            crate::methods::events::CLIENT_EVENTS
                .iter()
                .map(|event| event_entry(event, 1))
                .collect(),
            vec![surface_type_entry(&SurfaceType {
                name: "note".into(),
                variants: vec![SurfaceVariant {
                    variant: "note.plain".into(),
                    ..SurfaceVariant::default()
                }],
                api: SurfaceApi {
                    methods: [("append".to_string(), SurfaceMethod::default())].into(),
                    events: [("changed".to_string(), json!({}))].into(),
                },
                ..SurfaceType::default()
            })],
        );
        let page = llms_html(&help);
        for (kind, entries) in [("method", &help["methods"]), ("event", &help["events"])] {
            for entry in entries.as_array().expect("a list") {
                let name = entry["name"].as_str().expect("a name");
                assert!(
                    page.contains(&format!("<section id=\"{kind}-{name}\">")),
                    "{name}"
                );
            }
        }
        assert!(page.contains("<td><code>too_large</code></td><td>413</td>"));
        let guide = llms_txt(&help);
        for expected in [
            "# Paneflow server 1.2.3",
            "## Protocol",
            "paneflow.control.v1",
            "Requests to methods marked ordered apply one at a time per connection, in the order they arrive on it",
            "ordered requests sent on two connections, or before and after a reconnect, keep no order between them",
            "An ordered request that fails in its method still lets the next one run",
            "match each response to its request by `id`",
            "/api/data",
            "/api/call",
            "## Limits",
            "- message size: 1048576",
            "nothing is refused, and other connections are not slowed",
            "## Repeating a creation",
            "`surface.split`",
            "answers with `internal` (status 500)",
            "the outcome of that request is unknown",
            "### surface.read",
            "`lines`",
            "`total_lines`",
            "### agent.follow",
            "stream: follow it with client.follow",
            "## Events",
            "- `too_large`: 413",
            "### client.perform",
            "### event_dropped",
            "`payload_type`",
            "### Type note",
            "Variants: `note.plain`",
            "Method `append`",
            "Events: `changed`",
        ] {
            assert!(
                guide.contains(expected),
                "{expected} missing from:\n{guide}"
            );
        }
    }
}
