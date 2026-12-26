use crate::cli_headless::{command, configured_home};
use crate::support::InProcessServer;
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(60);

fn frame(events: &Receiver<LinkEvent>, kind: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let LinkEvent::Event {
            event_type,
            payload,
        } = events.recv_timeout(left).unwrap()
            && event_type == "prompt.follow"
            && payload["type"] == kind
        {
            return payload;
        }
    }
}

#[test]
fn cli_prompt_source_names_only_the_answering_window_in_the_requested_reply() {
    let root = configured_home(json!({}));
    let home = root.path();
    let server = InProcessServer::start(home);
    let output = command(home, &["new", "--name", "shared"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    let surface = &view["tabs"][0]["panes"][0]["surface"]["surface_id"];
    assert!(surface.is_u64(), "{view}");
    let client = |name| {
        let (window, events) =
            Link::open_with_channel(&server.endpoint(), LinkHello::new("app", name, "1")).unwrap();
        window
            .call("layout.attach", json!({"client":"window"}), WAIT)
            .unwrap();
        let authority = window.call("system.whoami", json!({}), WAIT).unwrap();
        assert_eq!(authority["principal"], "window", "{authority}");
        let attached = window
            .call(
                "workspace.attach",
                json!({"workspace_id":view["workspace_id"]}),
                WAIT,
            )
            .unwrap();
        assert_eq!(
            attached["view"]["tabs"][0]["panes"][0]["surface"]["surface_id"],
            *surface
        );
        window
            .follow("prompt.follow", json!({ "kinds": ["input"] }))
            .unwrap();
        (window, events)
    };
    let (first, first_events) = client("first-window");
    let (second, second_events) = client("second-window");
    assert_ne!(first.client_id(), second.client_id());

    let ask = || {
        command(home, &["ask", "What did you write?", "--json"])
            .env("PANEFLOW_WORKSPACE_ID", view["workspace_id"].to_string())
            .env("PANEFLOW_SURFACE_ID", surface.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let asking = ask();
    let shown_first = frame(&first_events, "requested");
    let shown_second = frame(&second_events, "requested");
    assert_eq!(shown_first["id"], shown_second["id"]);
    assert!(shown_first.get("answered_by").is_none());
    assert!(shown_second.get("answered_by").is_none());
    second.call(
        "prompt.reply",
        json!({ "id": shown_second["id"], "token": shown_second["token"], "answer": "reply from the second window" }),
        WAIT,
    ).unwrap();
    let answered = asking.wait_with_output().unwrap();
    assert!(answered.status.success(), "{answered:?}");
    let answer: Value = serde_json::from_slice(&answered.stdout).unwrap();
    assert_eq!(answer["answer"], "reply from the second window");
    assert_eq!(answer["answered_by"], second.client_id());
    for events in [&first_events, &second_events] {
        let closed = frame(events, "ended");
        assert_eq!(closed["reason"], "answered");
        assert!(closed.get("answered_by").is_none());
    }

    let asking = ask();
    let offered = frame(&first_events, "requested");
    frame(&second_events, "requested");
    first
        .call(
            "prompt.reply",
            json!({ "id": offered["id"], "answer": "reply without window proof" }),
            WAIT,
        )
        .unwrap();
    let answered = asking.wait_with_output().unwrap();
    assert!(answered.status.success(), "{answered:?}");
    let answer: Value = serde_json::from_slice(&answered.stdout).unwrap();
    assert_eq!(answer["answer"], "reply without window proof");
    assert!(answer.get("answered_by").is_none(), "{answer}");

    let external = |name| {
        Link::open(
            &server.endpoint(),
            LinkHello::new("cli", name, "1"),
            |_, _| {},
        )
        .unwrap()
    };
    let requester = external("requester");
    let other = external("another-caller");
    for (waiter, expected_id) in [(&requester, Some(second.client_id())), (&other, None)] {
        let pending = requester
            .call(
                "prompt.request",
                json!({ "kind": "input", "title": "Wait separately", "wait_ms": 0 }),
                WAIT,
            )
            .unwrap();
        frame(&first_events, "requested");
        let offered = frame(&second_events, "requested");
        assert_eq!(offered["id"], pending["id"]);
        second
            .call(
                "prompt.reply",
                json!({ "id": offered["id"], "token": offered["token"], "answer": "known window" }),
                WAIT,
            )
            .unwrap();
        let outcome = waiter
            .call("prompt.wait", json!({ "id": pending["id"] }), WAIT)
            .unwrap();
        assert_eq!(outcome["answer"], "known window");
        assert_eq!(outcome["answered_by"].as_str(), expected_id.as_deref());
    }
}
