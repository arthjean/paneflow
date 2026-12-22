#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{TIMEOUT, endpoint, listen};
use paneflow_wire::client::{Received, Upgraded, exchange, post_json, upgrade};
use paneflow_wire::http::{Reply, Upgrade};
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{Duplex, FrontDoor, FrontDoorLimits};
use serde_json::{Value, json};

fn serve(limits: FrontDoorLimits) -> common::Endpoint {
    let endpoint = endpoint();
    let door = FrontDoor::new(limits)
        .post(
            "/api/echo",
            Arc::new(|post: paneflow_wire::http::Post| Reply {
                status: 200,
                body: json!({"route": "echo", "body": String::from_utf8_lossy(&post.body)}),
            }),
        )
        .websocket(
            "/api/words",
            "paneflow.test.v1",
            Arc::new(|mut upgrade: Upgrade| {
                let deadline = std::time::Instant::now() + TIMEOUT;
                if let Ok(MessageRead::Message(Message::Text(text))) =
                    upgrade.reader.read(1024, deadline)
                {
                    let _ = upgrade.writer.text(&format!("words heard {text}"), TIMEOUT);
                }
            }),
        );
    listen(&endpoint.path, move |stream| {
        door.serve(Duplex::accepted(stream, Vec::new()).unwrap());
    });
    endpoint
}

#[test]
fn a_request_reaches_the_handler_registered_for_its_method_and_path() {
    let endpoint = serve(FrontDoorLimits::default());
    let response = post_json(&endpoint.path, "/api/echo", b"{\"x\":1}", TIMEOUT).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json().unwrap(),
        json!({"route": "echo", "body": "{\"x\":1}"})
    );

    let Upgraded::Open(mut socket) =
        upgrade(&endpoint.path, "/api/words", "paneflow.test.v1", TIMEOUT).unwrap()
    else {
        panic!("the upgrade to a declared subprotocol was refused");
    };
    socket.writer().text("hello", TIMEOUT).unwrap();
    match socket.receive(TIMEOUT, true) {
        Received::Json(Value::String(text)) => assert_eq!(text, "words heard hello"),
        other => panic!("the WebSocket handler did not answer: {other:?}"),
    }

    let wrong_method = exchange(
        &endpoint.path,
        b"GET /api/echo HTTP/1.1\r\nHost: paneflow\r\n\r\n",
        TIMEOUT,
    )
    .unwrap()
    .unwrap();
    assert_eq!(wrong_method.status, 405);
}

#[test]
fn a_path_without_a_handler_answers_404_with_a_not_found_error() {
    let endpoint = serve(FrontDoorLimits::default());
    let response = post_json(&endpoint.path, "/api/nothing-here", b"{}", TIMEOUT).unwrap();
    assert_eq!(response.status, 404);
    let body = response.json().unwrap();
    assert_eq!(body["error"]["code"], "not_found");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("/api/nothing-here")
    );
}

#[test]
fn a_line_delimited_json_rpc_client_gets_400_naming_the_http_protocol_and_reaches_no_handler() {
    let endpoint = serve(FrontDoorLimits::default());
    for request in [
        &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.hello\",\"params\":{}}\n"[..],
        b"\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"/api/echo\"}\n",
    ] {
        let response = exchange(&endpoint.path, request, TIMEOUT)
            .unwrap()
            .expect("the line client is answered");
        assert_eq!(response.status, 400);
        let body = response.json().unwrap();
        assert_eq!(body["error"]["code"], "bad_request", "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        for named in [
            "line-delimited JSON-RPC",
            paneflow_wire::CONTROL_PATH,
            paneflow_wire::CONTROL_SUBPROTOCOL,
            paneflow_wire::CALL_PATH,
        ] {
            assert!(message.contains(named), "{named} missing from {message}");
        }
    }
}

#[test]
fn a_request_head_over_eight_kib_answers_431() {
    let endpoint = serve(FrontDoorLimits::default());
    let filler = "a".repeat(9 * 1024);
    let request =
        format!("GET /api/words HTTP/1.1\r\nHost: paneflow\r\nX-Filler: {filler}\r\n\r\n");
    let response = exchange(&endpoint.path, request.as_bytes(), TIMEOUT)
        .unwrap()
        .unwrap();
    assert_eq!(response.status, 431);

    let within = format!(
        "POST /api/echo HTTP/1.1\r\nHost: paneflow\r\nX-Filler: {}\r\nContent-Length: 0\r\n\r\n",
        "a".repeat(7 * 1024)
    );
    let response = exchange(&endpoint.path, within.as_bytes(), TIMEOUT)
        .unwrap()
        .unwrap();
    assert_eq!(response.status, 200, "a 7 KiB head is within the limit");
}

#[test]
fn a_head_not_complete_by_its_deadline_closes_the_connection_without_an_answer() {
    let endpoint = serve(FrontDoorLimits {
        head_deadline: Duration::from_millis(200),
        ..FrontDoorLimits::default()
    });
    let answer = exchange(
        &endpoint.path,
        b"GET /api/words HTTP/1.1\r\nHost: pane",
        TIMEOUT,
    )
    .unwrap();
    assert!(
        answer.is_none(),
        "the server answered a head it never finished reading: {answer:?}"
    );
}

#[test]
fn an_upgrade_to_a_subprotocol_no_handler_declares_answers_400() {
    let endpoint = serve(FrontDoorLimits::default());
    match upgrade(&endpoint.path, "/api/words", "paneflow.other.v9", TIMEOUT).unwrap() {
        Upgraded::Refused(response) => {
            assert_eq!(response.status, 400);
            assert_eq!(response.json().unwrap()["error"]["code"], "bad_request");
        }
        Upgraded::Open(_) => panic!("an undeclared subprotocol was accepted"),
    }
}
