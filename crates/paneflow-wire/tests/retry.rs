#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{Server, TIMEOUT, default_server, serve_api, wait_until};
use paneflow_api::history::{API_REVISION, History, RETRY_KEYS_REVISION};
use paneflow_wire::ControlLimits;
use paneflow_wire::client::{Control, Opened, call_once, hello};
use paneflow_wire::link::{Link, LinkHello};
use serde_json::{Value, json};

const CREATE: &str = "workspace.create";

fn open(server: &Server, revision: u32, token: Option<&str>) -> Control {
    match Control::open(server.path(), &hello(revision, 1, token), TIMEOUT).unwrap() {
        Opened::Welcome(control) => *control,
        _ => panic!("the server refused the handshake"),
    }
}

fn cut(server: &Server, control: Control) -> String {
    let id = control.client_id().to_string();
    let token = control.reconnect_token().to_string();
    control.into_socket().drop_without_close();
    wait_until("the server sees the cut", || {
        !server.hub().connected_clients().contains(&id)
    });
    token
}

fn created(server: &Server) -> usize {
    server.probe.created.load(Ordering::SeqCst)
}

fn call_alone(server: &Server, payload: &Value) -> Value {
    let body = json!({"api_revision": API_REVISION, "method": CREATE, "payload": payload});
    call_once(server.path(), &body, TIMEOUT)
        .unwrap()
        .json()
        .unwrap()
}

#[test]
fn a_creation_repeated_after_a_cut_creates_once_and_gives_the_same_answer() {
    let server = default_server();
    let request = json!({"idempotency_key": "k", "name": "slow"});
    let mut first = open(&server, API_REVISION, None);
    first.send_request(CREATE, request.clone()).unwrap();
    wait_until("the first call runs", || created(&server) == 1);
    let token = cut(&server, first);

    let mut resumed = open(&server, API_REVISION, Some(&token));
    assert_eq!(resumed.welcome["client"]["keeps_idempotency_keys"], true);
    let repeat = resumed.send_request(CREATE, request.clone()).unwrap();
    server.probe.open("slow");
    assert_eq!(
        resumed.response(&repeat).unwrap()["payload"],
        json!({"index": 1})
    );
    let other_arguments = json!({"idempotency_key": "k", "space": "elsewhere"});
    for again in [request, other_arguments] {
        assert_eq!(
            resumed.call(CREATE, again).unwrap()["payload"],
            json!({"index": 1})
        );
    }
    assert_eq!(created(&server), 1);
}

#[test]
fn a_client_never_meets_the_key_of_another_one() {
    let server = default_server();
    let request = json!({"idempotency_key": "k"});
    let mut first = open(&server, API_REVISION, None);
    let mut second = open(&server, API_REVISION, None);
    assert_eq!(second.welcome["client"]["keeps_idempotency_keys"], false);
    for (index, client) in [(1, &mut first), (2, &mut second)] {
        for _ in 0..2 {
            assert_eq!(
                client.call(CREATE, request.clone()).unwrap()["payload"]["index"],
                index
            );
        }
    }
    for _ in 0..2 {
        assert_eq!(call_alone(&server, &request)["payload"]["index"], 3);
    }
    assert_eq!(created(&server), 3);
}

#[test]
fn the_reconnect_token_keeps_the_keys_after_the_grace() {
    let server = serve_api(
        ControlLimits {
            reconnect_grace: Duration::ZERO,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let request = json!({"idempotency_key": "k"});
    let mut control = open(&server, API_REVISION, None);
    control.call(CREATE, request.clone()).unwrap();
    for _ in 0..2 {
        let earlier = control.client_id().to_string();
        let token = cut(&server, control);
        control = open(&server, API_REVISION, Some(&token));
        assert_eq!(control.welcome["client"]["resumed"], false);
        assert_ne!(control.client_id(), earlier);
        assert_eq!(control.welcome["client"]["keeps_idempotency_keys"], true);
        assert_eq!(
            control.call(CREATE, request.clone()).unwrap()["payload"]["index"],
            1
        );
    }
}

#[test]
fn a_failed_creation_runs_again_unless_it_left_something_behind() {
    let server = default_server();
    let mut control = open(&server, API_REVISION, None);
    let mut attempts = |space: &str| {
        let request = json!({"idempotency_key": space, "space": space});
        [(); 2].map(|()| {
            let answer = control.call(CREATE, request.clone()).unwrap();
            answer["error"]["data"]["attempt"].as_u64().unwrap()
        })
    };
    assert_eq!(attempts("nothing_created"), [1, 2]);
    assert_eq!(attempts("launch_failed"), [3, 3]);
}

#[test]
fn a_wrong_key_or_one_sent_before_the_revision_creates_nothing() {
    let server = default_server();
    let mut control = open(&server, API_REVISION, None);
    for (key, reason) in [
        (json!(7), "idempotency_key must be a string"),
        (
            json!("k".repeat(129)),
            "idempotency_key is 129 bytes, and the limit is 128",
        ),
    ] {
        let refused = control
            .call(CREATE, json!({"idempotency_key": key}))
            .unwrap();
        assert_eq!(refused["error"]["code"], "bad_request");
        assert_eq!(refused["error"]["message"], reason);
    }
    let mut old = open(&server, RETRY_KEYS_REVISION - 1, None);
    assert!(
        old.welcome["client"]
            .get("keeps_idempotency_keys")
            .is_none()
    );
    assert!(old.welcome["limits"].get("max_pending_bytes").is_none());
    let refused = old.call(CREATE, json!({"idempotency_key": "k"})).unwrap();
    assert_eq!(refused["error"]["code"], "revision_too_low");
    assert_eq!(created(&server), 0);
    assert_eq!(old.call(CREATE, json!({})).unwrap()["payload"]["index"], 1);
}

#[test]
fn a_link_repeats_a_creation_through_a_cut_and_reports_any_other_call_lost() {
    let server = default_server();
    let link = Link::open(server.path(), LinkHello::new("app", "cut", "1"), |_, _| {}).unwrap();
    let call = |method: &'static str, payload: Value| {
        let link = link.clone();
        std::thread::spawn(move || link.call(method, payload, TIMEOUT))
    };
    let creation = call(CREATE, json!({"name": "slow"}));
    let other = call("block", json!({"gate": "other"}));
    wait_until("both calls run", || {
        created(&server) == 1 && server.probe.running() == 1
    });
    link.drop_connection_for_test();
    let lost = other.join().unwrap().unwrap_err();
    assert_eq!(lost.code, "disconnected");
    server.probe.open("slow");
    assert_eq!(creation.join().unwrap().unwrap(), json!({"index": 1}));
    assert_eq!(created(&server), 1);
    server.probe.open("other");
    link.close();
}

#[test]
fn a_client_that_makes_many_creations_never_costs_another_one_its_key() {
    let server = default_server();
    let request = json!({"idempotency_key": "mine"});
    let mut victim = open(&server, API_REVISION, None);
    let first = victim.call(CREATE, request.clone()).unwrap()["payload"].clone();
    let token = cut(&server, victim);
    let mut busy = open(&server, API_REVISION, None);
    let mut refused = Value::Null;
    for index in 0..2_000 {
        let answer = busy
            .call(CREATE, json!({"idempotency_key": format!("k{index}")}))
            .unwrap();
        if answer.get("error").is_some() {
            refused = answer;
            break;
        }
    }
    let before = created(&server);
    let mut resumed = open(&server, API_REVISION, Some(&token));
    assert_eq!(resumed.welcome["client"]["keeps_idempotency_keys"], true);
    assert_eq!(resumed.call(CREATE, request).unwrap()["payload"], first);
    assert_eq!(created(&server), before);

    assert_eq!(
        refused["error"]["data"]["reason"],
        "too_many_idempotency_keys"
    );
    let known = busy.call(CREATE, json!({"idempotency_key": "k0"})).unwrap();
    assert_eq!(known["payload"]["index"], 2);
    assert!(busy.call(CREATE, json!({})).unwrap().get("error").is_none());
}

#[test]
fn a_link_still_creates_when_the_server_keeps_no_more_keys() {
    let server = serve_api(
        ControlLimits {
            max_retry_keys: 1,
            ..ControlLimits::default()
        },
        History::shipped(),
    );
    let link = Link::open(server.path(), LinkHello::new("app", "full", "1"), |_, _| {}).unwrap();
    for index in 1..=3 {
        assert_eq!(
            link.call(CREATE, json!({}), TIMEOUT).unwrap()["index"],
            index
        );
    }
    let refused = link
        .call(CREATE, json!({"idempotency_key": "mine"}), TIMEOUT)
        .unwrap_err();
    assert_eq!(refused.reason(), Some("too_many_idempotency_keys"));
    assert_eq!(created(&server), 3);
    link.close();
}
