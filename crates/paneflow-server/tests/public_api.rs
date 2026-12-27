#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
use paneflow_host::protocol::ClientHello;
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::link::{LinkEvent, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(30);

pub(crate) struct Server {
    home: PathBuf,
    child: Option<Child>,
}

impl Server {
    pub(crate) fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }

    pub(crate) fn endpoint(&self) -> PathBuf {
        paneflow_home::host_endpoint_path(&self.home)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Ok(mut client) =
            HostClient::connect(&self.endpoint(), &ClientHello::local("public-api-test"))
        {
            let _ = client.call("host.shutdown", json!({"force": true}));
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn start_server(home: &Path) -> Server {
    start_server_with(home, &[])
}

pub(crate) fn start_server_with(home: &Path, environment: &[(&str, &Path)]) -> Server {
    let child = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_paneflow-server")))
        .arg("--home")
        .arg(home)
        .arg("serve")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server starts");
    let server = Server {
        home: home.to_path_buf(),
        child: Some(child),
    };
    let deadline = Instant::now() + PATIENCE;
    while HostClient::connect(&server.endpoint(), &ClientHello::local("public-api-test")).is_err() {
        assert!(Instant::now() < deadline, "the server never answered");
        std::thread::sleep(Duration::from_millis(50));
    }
    server
}

fn control(server: &Server) -> Box<Control> {
    match Control::open(
        &server.endpoint(),
        &paneflow_wire::client::hello(1, 1, None),
        Duration::from_secs(10),
    )
    .expect("the control upgrade answers")
    {
        Opened::Welcome(control) => control,
        Opened::Closed(reason) => panic!("the server closed the control connection: {reason:?}"),
        Opened::Refused(response) => panic!("the server refused /api/control: {}", response.status),
        Opened::Dropped => panic!("the server dropped the control connection"),
    }
}

#[test]
fn hosts_survive_restart_and_notify_other_clients_only_on_change() {
    let home = tempfile::tempdir().unwrap();
    let server = start_server(home.path());
    let mut observer = control(&server);
    let mut writer = control(&server);
    let endpoints = json!(["ssh://dev@lab:22", "ws://[::1]:8000", "wss://studio"]);
    let added = writer
        .call(
            "hosts.put",
            json!({"host":{"label":"Studio","endpoints":endpoints}}),
        )
        .unwrap();
    let host = &added["payload"]["host"];
    assert!(host["id"].as_str().unwrap().starts_with("host:"), "{added}");
    assert_eq!(host["endpoints"], endpoints);
    let changed = observer.event().unwrap();
    assert_eq!(
        changed["payload"],
        json!({"type":"hosts_changed","payload":{"hash":added["payload"]["hash"]}})
    );
    let same = writer.call("hosts.put", json!({"host":host})).unwrap();
    assert_eq!(same["payload"], added["payload"]);
    let second = json!({"id":"host:a","label":"A","endpoints":["ssh://a"]});
    let next = writer.call("hosts.put", json!({"host":second})).unwrap();
    assert_ne!(next["payload"]["hash"], added["payload"]["hash"]);
    assert_eq!(
        observer.event().unwrap()["payload"]["payload"]["hash"],
        next["payload"]["hash"]
    );
    let mut updated = host.clone();
    updated["label"] = json!("Desktop");
    let edit = writer.call("hosts.put", json!({"host":updated})).unwrap();
    assert_eq!(
        observer.event().unwrap()["payload"]["payload"]["hash"],
        edit["payload"]["hash"]
    );
    drop((writer, observer, server));
    let server = start_server(home.path());
    let mut reader = control(&server);
    let list = reader.call("hosts.list", json!({})).unwrap();
    assert_eq!(
        list["payload"],
        json!({"hosts":[updated,second],"hash":edit["payload"]["hash"]})
    );
    let removed = reader
        .call("hosts.remove", json!({"id":host["id"]}))
        .unwrap();
    assert_eq!(removed["payload"]["removed"], true);
    assert_eq!(
        reader.event().unwrap()["payload"]["payload"]["hash"],
        removed["payload"]["hash"]
    );
    drop((reader, server));
    let server = start_server(home.path());
    assert_eq!(
        control(&server).call("hosts.list", json!({})).unwrap()["payload"]["hosts"],
        json!([second])
    );
}

#[test]
fn hosts_reject_invalid_fields_and_name_the_conflicting_host() {
    let home = tempfile::tempdir().unwrap();
    let server = start_server(home.path());
    let mut writer = control(&server);
    let mut put = |label: &str, endpoints: Value| {
        writer
            .call(
                "hosts.put",
                json!({"host":{"label":label,"endpoints":endpoints}}),
            )
            .unwrap()
    };
    for label in ["", " lab", "lab ", "é".repeat(65).as_str()] {
        let response = put(label, json!(["ssh://lab"]));
        assert_eq!(response["error"]["code"], "bad_request", "{response}");
        assert_eq!(response["error"]["data"]["field"], "host.label");
    }
    for addresses in [
        json!([]),
        json!(["ssh://lab", "unix:///tmp/sock"]),
        json!(["npipe://lab"]),
        json!([r"\\.\pipe\lab"]),
        json!(["ssh://"]),
        json!(["ws://lab:65536"]),
    ] {
        let response = put("lab", addresses);
        assert_eq!(response["error"]["code"], "bad_request", "{response}");
        assert_eq!(response["error"]["data"]["field"], "host.endpoints");
    }
    let first = put(&"É".repeat(64), json!(["ssh://lab"]));
    let conflict = put(&"é".repeat(64), json!(["ssh://other"]));
    assert_eq!(conflict["error"]["code"], "conflict", "{conflict}");
    assert_eq!(
        conflict["error"]["data"]["id"],
        first["payload"]["host"]["id"]
    );
    assert_eq!(
        writer.call("hosts.list", json!({})).unwrap()["payload"]["hosts"],
        json!([first["payload"]["host"]])
    );
}

#[test]
fn hosts_match_labels_with_unicode_case_folding() {
    let home = tempfile::tempdir().unwrap();
    let server = start_server(home.path());
    let mut writer = control(&server);
    let mut put = |label: &str| {
        writer
            .call(
                "hosts.put",
                json!({"host":{"label":label,"endpoints":["ssh://lab"]}}),
            )
            .unwrap()
    };
    let pairs = [("Σ", "ς"), ("Straße", "STRASSE")].map(|(label, alias)| (put(label), put(alias)));
    for (first, duplicate) in &pairs {
        let id = first["payload"]["host"]["id"].as_str().unwrap();
        assert_eq!(duplicate["error"]["code"], "conflict", "{pairs:?}");
        assert_eq!(duplicate["error"]["data"]["id"], id);
    }
}

fn get(server: &Server, path: &str) -> paneflow_wire::client::HttpResponse {
    paneflow_wire::client::get(&server.endpoint(), path, Duration::from_secs(10))
        .expect("the GET answers")
}

fn names(listed: &Value) -> Vec<String> {
    listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["name"].as_str().or(entry.as_str()))
        .map(str::to_string)
        .collect()
}

#[test]
fn api_help_lists_every_served_method_with_the_schemas_of_its_arguments_and_result() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());

    let response = get(&server, "/api/help");
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    let help = response.json().expect("the help is JSON");

    let capabilities = control(&server)
        .call("system.capabilities", json!({}))
        .expect("system.capabilities answers");
    let served = names(&capabilities["payload"]["methods"]);
    assert!(served.len() > 40, "{served:?}");
    let listed = names(&help["methods"]);
    for method in &served {
        assert!(
            listed.contains(method),
            "{method} is served but not in /api/help"
        );
    }
    let catalog = paneflow_api::host_catalog().expect("the catalog builds");
    for entry in help["methods"].as_array().expect("methods") {
        let name = entry["name"].as_str().expect("a name");
        let descriptor = catalog.get(name).expect("every listed method is declared");
        assert!(descriptor.is_published(), "{name}");
        assert!(
            entry["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{name}"
        );
        assert!(entry["params"].is_object(), "{name} has no argument schema");
        assert!(entry["result"].is_object(), "{name} has no result schema");
        assert!(entry.get("owner").is_none(), "{name} names an owner");
    }
    let read = help["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "surface.read")
        .expect("surface.read is listed");
    assert!(read["params"]["properties"]["lines"].is_object(), "{read}");
    assert!(
        read["result"]["properties"]["total_lines"].is_object(),
        "{read}"
    );
    assert_eq!(
        help["protocol"]["api_revision"],
        paneflow_api::history::History::shipped().newest()
    );
}

#[test]
fn system_describe_lists_the_live_event_stream_and_refuses_the_retired_window_stream() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    let (client, _received) = link(&server);
    let retired = client
        .call(
            "system.describe",
            json!({"method": "events.subscribe"}),
            PATIENCE,
        )
        .expect_err("the window event stream was retired");
    assert_eq!(retired.code, "method_not_found", "{retired:?}");
    let direct = client
        .call("events.subscribe", json!({}), PATIENCE)
        .expect_err("the retired method cannot be called");
    assert_eq!(direct.code, "method_not_found", "{direct:?}");
    client
        .call(
            "system.describe",
            json!({"method": "events.follow"}),
            PATIENCE,
        )
        .expect("the server event stream remains available");
}

#[test]
fn llms_txt_renders_the_protocol_the_limits_every_method_and_every_event() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());

    let help = get(&server, "/api/help").json().expect("the help is JSON");
    let response = get(&server, "/llms.txt");
    assert_eq!(response.status, 200);
    assert!(
        response
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("text/plain")),
        "{:?}",
        response.headers
    );
    let guide = String::from_utf8(response.body).expect("the guide is UTF-8");
    for section in ["## Protocol", "## Limits", "## Methods", "## Events"] {
        assert!(guide.contains(section), "{section} missing");
    }
    for expected in [
        "/api/control",
        "/api/data",
        "/api/call",
        "paneflow.control.v1",
        "- message size: 1048576",
        "- event backlog: 8388608",
        "- reconnect grace (s): 60",
    ] {
        assert!(guide.contains(expected), "{expected} missing");
    }
    let keyed_creation = format!(
        "and `session.create` from revision {}",
        paneflow_api::history::PENDING_LAUNCHES_REVISION
    );
    assert!(guide.contains(&keyed_creation), "{keyed_creation} missing");
    for method in names(&help["methods"]) {
        assert!(
            guide.contains(&format!("### {method}\n")),
            "{method} missing"
        );
    }
    for event in names(&help["events"]) {
        assert!(guide.contains(&format!("### {event}\n")), "{event} missing");
    }
}

const MESSAGE_LIMIT: usize = 1024 * 1024;

pub(crate) fn call_filling_a_message(
    control: &mut Control,
    method: &str,
    params: impl Fn(String) -> Value,
) -> Value {
    let id = "1";
    let empty = json!({
        "type": "request", "id": id, "method": method, "payload": params(String::new()),
    });
    let padding = "x".repeat(MESSAGE_LIMIT - empty.to_string().len());
    control
        .send_request_with_id(id, method, params(padding))
        .expect("the request fits in a message");
    control.response(id).expect("the server answers")
}

fn sections(page: &str, kind: &str) -> Vec<String> {
    page.split(&format!("<section id=\"{kind}-"))
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect()
}

#[test]
fn the_web_page_holds_the_methods_and_events_of_api_help_and_every_error_has_its_status() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    let help = get(&server, "/api/help").json().expect("the help is JSON");
    let page = help["protocol"]["llms_html_path"].as_str().expect("a path");
    let response = get(&server, page);
    assert_eq!(response.status, 200);
    assert!(
        response
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("text/html")),
        "{:?}",
        response.headers
    );
    let page = String::from_utf8(response.body).expect("the page is UTF-8");
    assert_eq!(sections(&page, "method"), names(&help["methods"]));
    assert_eq!(sections(&page, "event"), names(&help["events"]));
    let errors = help["protocol"]["errors"].as_object().expect("errors");
    assert_eq!(errors.len(), paneflow_wire::ErrorCode::ALL.len());
    for code in paneflow_wire::ErrorCode::ALL {
        assert_eq!(errors[code.as_str()], code.status(), "{}", code.as_str());
        assert!((400..600).contains(&code.status()), "{}", code.as_str());
    }
    let refused = control(&server)
        .call("no.such.method", json!({}))
        .expect("the server answers");
    assert_eq!(refused["error"]["code"], "method_not_found");
    assert_eq!(refused["error"]["status"], errors["method_not_found"]);
}

#[test]
fn a_request_whose_event_is_too_large_fails_at_once_and_revision_2_keeps_its_code() {
    let home = tempfile::tempdir().expect("a home");
    let server = start_server(home.path());
    let mut window = control(&server);
    let numbers_longer_once_written_again = vec!["1e5"; 150_000].join(",");
    let perform = |revision: u32| {
        let client = window.client_id();
        let body = format!(
            r#"{{"api_revision":{revision},"method":"client.perform","payload":{{"client_id":"{client}","action":"counters","args":{{"numbers":[{numbers_longer_once_written_again}]}}}}}}"#
        );
        paneflow_wire::client::post_json(
            &server.endpoint(),
            paneflow_wire::CALL_PATH,
            body.as_bytes(),
            PATIENCE,
        )
        .expect("the server answers")
        .json()
        .expect("the answer is JSON")["error"]
            .clone()
    };
    let refused = perform(paneflow_api::history::API_REVISION);
    assert_eq!(refused["code"], "too_large", "{refused}");
    assert_eq!(refused["status"], 413);
    assert_eq!(refused["data"]["event_type"], "client.perform");
    assert_eq!(refused["data"]["limit"], MESSAGE_LIMIT);
    assert!(refused["data"]["size"].as_u64() > Some(MESSAGE_LIMIT as u64));
    let before = perform(2);
    assert_eq!(before["code"], "client_unavailable", "{before}");
    assert_eq!(before["status"], 409);
    assert!(before["data"].is_null(), "{before}");
    window.set_timeout(Duration::from_millis(100));
    window.call("system.ping", json!({})).expect("a ping");
    assert!(window.event().is_err(), "the window never sees the request");
}

fn link(
    server: &Server,
) -> (
    paneflow_wire::link::Link,
    std::sync::mpsc::Receiver<LinkEvent>,
) {
    paneflow_wire::link::Link::open_with_channel(
        &server.endpoint(),
        LinkHello::new("cli", "public-api-test", "0"),
    )
    .expect("the link opens")
}

fn next_followed(
    received: &std::sync::mpsc::Receiver<LinkEvent>,
    stream: &str,
    wanted: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no {stream} frame arrived");
        if let Ok(LinkEvent::Event {
            event_type,
            payload,
        }) = received.recv_timeout(left)
            && event_type == stream
            && wanted(&payload)
        {
            return payload;
        }
    }
}

#[test]
fn client_follow_delivers_a_stream_as_control_events_and_a_dropped_link_resumes_the_same_client() {
    let home = tempfile::tempdir().expect("a home");
    let work = tempfile::tempdir().expect("a work directory");
    let server = start_server(home.path());
    let (link, received) = link(&server);
    let first_id = link.client_id();

    let header = link
        .follow("events.follow", json!({}))
        .expect("client.follow answers");
    assert_eq!(header["type"], "following", "{header}");

    let created = || {
        link.call(
            "workspace.create",
            json!({"name": "followed", "cwd": work.path().display().to_string()}),
            PATIENCE,
        )
        .expect("workspace.create answers")
    };
    created();
    let event = next_followed(&received, "events.follow", |payload| {
        payload["type"]
            .as_str()
            .is_some_and(|kind| !kind.is_empty())
    });
    assert!(event["seq"].as_u64().is_some(), "{event}");

    link.drop_connection_for_test();
    let deadline = Instant::now() + PATIENCE;
    let resumed = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the link never reconnected");
        if let Ok(LinkEvent::Connected {
            client_id, resumed, ..
        }) = received.recv_timeout(left)
        {
            break (client_id, resumed);
        }
    };
    assert_eq!(resumed, (first_id.clone(), true));
    assert_eq!(link.client_id(), first_id);

    created();
    next_followed(&received, "events.follow", |payload| {
        payload["seq"].is_u64()
    });

    assert_eq!(
        link.call(
            "client.unfollow",
            json!({"method": "events.follow"}),
            PATIENCE
        )
        .expect("client.unfollow answers"),
        json!({"followed": true})
    );
    let refused = link
        .follow("session.output", json!({}))
        .expect_err("session.output cannot be followed on the control connection");
    assert_eq!(refused.code, "not_supported", "{refused}");
    link.close();
}

#[test]
fn the_helpers_call_lane_reaches_agent_event_and_resume_attempt_on_the_real_server() {
    use paneflow_ipc_client::call_lane::{CallFailure, call_once};
    let home = tempfile::tempdir().unwrap();
    let server = start_server(home.path());
    let event = call_once(
        &server.endpoint(),
        "agent.event",
        &json!({
            "session": "00000000-0000-4000-8000-000000000000",
            "event": "ai.session_start",
            "payload": {},
        }),
        Duration::from_secs(10),
    );
    match &event {
        Ok(answer) => assert!(answer.get("accepted").is_some(), "{answer}"),
        Err(CallFailure::Refused(refusal)) => assert!(
            !matches!(refusal.code.as_str(), "method_not_found" | "not_supported"),
            "{refusal:?}"
        ),
        Err(other) => panic!("agent.event did not cross /api/call: {other:?}"),
    }
    let attempt = call_once(
        &server.endpoint(),
        "session.resume_attempt",
        &json!({
            "session": "00000000-0000-4000-8000-000000000000",
            "attempt": "0123456789abcdef0123456789abcdef",
            "outcome": "started",
            "pid": 1,
        }),
        Duration::from_secs(10),
    );
    match &attempt {
        Ok(_) => {}
        Err(CallFailure::Refused(refusal)) => assert!(
            !matches!(refusal.code.as_str(), "method_not_found" | "not_supported"),
            "{refusal:?}"
        ),
        Err(other) => panic!("session.resume_attempt did not cross /api/call: {other:?}"),
    }
    eprintln!("agent.event: {event:?}; session.resume_attempt: {attempt:?}");
}
