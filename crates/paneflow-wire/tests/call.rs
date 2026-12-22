#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use common::{TIMEOUT, default_server};
use paneflow_wire::client::{Control, Opened, call_once, hello, post_json};
use serde_json::{Value, json};

#[test]
fn a_successful_call_answers_200_with_its_payload() {
    let server = default_server();
    let response = call_once(
        server.path(),
        &json!({"api_revision": 1, "method": "echo", "payload": {"k": "v"}}),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.json().unwrap(), json!({"payload": {"k": "v"}}));
}

#[test]
fn a_failing_call_answers_the_error_status_with_code_message_and_status() {
    let server = default_server();
    let response = call_once(
        server.path(),
        &json!({"api_revision": 1, "method": "fail", "payload": {}}),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(response.status, 409);
    assert_eq!(
        response.json().unwrap(),
        json!({"error": {"code": "conflict", "message": "this call always fails", "status": 409}})
    );
    let unknown = call_once(server.path(), &json!({"method": "nope"}), TIMEOUT).unwrap();
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.json().unwrap()["error"]["code"], "method_not_found");
}

#[test]
fn a_payload_is_named_fields_or_nothing_on_both_routes() {
    let server = default_server();
    let Opened::Welcome(mut control) =
        Control::open(server.path(), &hello(1, 1, None), TIMEOUT).unwrap()
    else {
        panic!("expected a welcome");
    };
    let mut answers = |payload: Value| {
        let call = json!({"api_revision": 1, "method": "echo", "payload": payload});
        let over_call = call_once(server.path(), &call, TIMEOUT).unwrap();
        let mut over_control = control.call("echo", payload).unwrap();
        let mut over_call = over_call.json().unwrap();
        ["payload", "error"].map(|field| {
            assert_eq!(over_call[field], over_control[field]);
            over_control[field].take();
            over_call[field].take()
        })
    };
    let [nothing, error] = answers(Value::Null);
    assert_eq!((nothing, error), (json!({}), Value::Null));
    for payload in [json!([]), json!(["s"]), json!("s"), json!(1), json!(false)] {
        let [answered, error] = answers(payload);
        assert_eq!(answered, Value::Null, "the service answered: {error}");
        assert_eq!(error["code"], "bad_request", "{error}");
    }
    let missing = call_once(server.path(), &json!({"method": "echo"}), TIMEOUT).unwrap();
    assert_eq!(missing.json().unwrap(), json!({"payload": {}}));
}

#[test]
fn a_call_whose_method_panics_answers_500_internal_and_ends_its_client() {
    let server = default_server();
    let response = call_once(
        server.path(),
        &json!({"api_revision": 1, "method": "panic", "payload": {}}),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(response.status, 500);
    assert_eq!(
        response.json().unwrap(),
        json!({"error": {"code": "internal", "message": "the server failed while answering this request", "status": 500}})
    );
    let ended = server.probe.ended.lock().unwrap();
    assert_eq!(ended.len(), 1);
    assert!(ended[0].starts_with("call:"), "{ended:?}");
}

#[test]
fn a_body_over_one_mib_answers_413() {
    let server = default_server();
    let body = format!(
        "{{\"method\":\"echo\",\"payload\":{{\"fill\":\"{}\"}}}}",
        "z".repeat(1024 * 1024)
    );
    let response = post_json(server.path(), "/api/call", body.as_bytes(), TIMEOUT).unwrap();
    assert_eq!(response.status, 413);
    assert_eq!(response.json().unwrap()["error"]["code"], "too_large");
}

#[test]
fn a_call_refused_on_the_control_lane_is_refused_the_same_way_here() {
    let server = default_server();
    let Opened::Welcome(mut control) =
        Control::open(server.path(), &hello(1, 1, None), TIMEOUT).unwrap()
    else {
        panic!("no welcome");
    };
    let on_control = control.call("refuse", json!({})).unwrap();
    let on_call = call_once(server.path(), &json!({"method": "refuse"}), TIMEOUT).unwrap();
    assert_eq!(on_call.status, 403);
    assert_eq!(on_call.json().unwrap()["error"], on_control["error"]);
}
