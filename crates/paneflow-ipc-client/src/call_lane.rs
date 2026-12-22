use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::line_wire::{LineRead, Wire};

pub const CALL_PATH: &str = "/api/call";

const MAX_HEAD_LINE: usize = 8 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEADERS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRefusal {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    Unreachable(String),
    Refused(CallRefusal),
    Malformed(String),
}

impl std::fmt::Display for CallFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(reason) | Self::Malformed(reason) => formatter.write_str(reason),
            Self::Refused(refusal) => write!(formatter, "{}: {}", refusal.code, refusal.message),
        }
    }
}

pub fn request_bytes(method: &str, payload: &Value) -> Vec<u8> {
    let body = json!({"method": method, "payload": payload}).to_string();
    let mut request = format!(
        "POST {CALL_PATH} HTTP/1.1\r\nHost: paneflow\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body.as_bytes());
    request
}

fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn head_line(wire: &mut Wire, deadline: Instant) -> Result<String, CallFailure> {
    match wire.read_line(left(deadline)) {
        Ok(LineRead::Line(line)) => Ok(line.trim_end_matches(['\r', '\n']).to_string()),
        Ok(LineRead::Eof) => Err(CallFailure::Malformed(
            "the server closed the connection before its answer".into(),
        )),
        Ok(LineRead::Idle) => Err(CallFailure::Unreachable(
            "the server did not answer in time".into(),
        )),
        Ok(LineRead::TooLong) => Err(CallFailure::Malformed(
            "the server sent an overlong header line".into(),
        )),
        Err(error) => Err(CallFailure::Unreachable(error.to_string())),
    }
}

pub fn parse_answer(status: u16, body: &[u8]) -> Result<Value, CallFailure> {
    let answer: Value = serde_json::from_slice(body)
        .map_err(|error| CallFailure::Malformed(format!("the answer is not JSON: {error}")))?;
    if let Some(error) = answer.get("error").filter(|error| !error.is_null()) {
        return Err(CallFailure::Refused(CallRefusal {
            code: error["code"].as_str().unwrap_or("internal").to_string(),
            message: error["message"]
                .as_str()
                .unwrap_or("the server refused the call")
                .to_string(),
        }));
    }
    if status != 200 {
        return Err(CallFailure::Malformed(format!(
            "the server answered HTTP {status} without an error"
        )));
    }
    Ok(answer.get("payload").cloned().unwrap_or(Value::Null))
}

pub fn call_once(
    endpoint: &Path,
    method: &str,
    payload: &Value,
    deadline: Duration,
) -> Result<Value, CallFailure> {
    call_with_deadlines(endpoint, method, payload, deadline, deadline)
}

pub fn call_with_deadlines(
    endpoint: &Path,
    method: &str,
    payload: &Value,
    connect: Duration,
    deadline: Duration,
) -> Result<Value, CallFailure> {
    let until = Instant::now() + deadline;
    let mut wire = Wire::connect_with_timeout(endpoint, MAX_HEAD_LINE, connect.min(deadline))
        .map_err(|error| CallFailure::Unreachable(format!("{}: {error}", endpoint.display())))?;
    wire.set_max_write(usize::MAX);
    wire.write_raw_with_timeout(&request_bytes(method, payload), left(until))
        .map_err(|error| CallFailure::Unreachable(error.to_string()))?;
    let status_line = head_line(&mut wire, until)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| CallFailure::Malformed(format!("not an HTTP status line: {status_line}")))?;
    let mut length = None;
    for _ in 0..MAX_HEADERS {
        let line = head_line(&mut wire, until)?;
        if line.is_empty() {
            let length = length.ok_or_else(|| {
                CallFailure::Malformed("the answer carries no Content-Length".into())
            })?;
            if length > MAX_BODY {
                return Err(CallFailure::Malformed(format!(
                    "the answer of {length} bytes is over {MAX_BODY}"
                )));
            }
            let body = wire
                .read_exact_with_timeout(length, left(until))
                .map_err(|error| CallFailure::Unreachable(error.to_string()))?;
            return parse_answer(status, &body);
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    Err(CallFailure::Malformed(
        "the answer has too many headers".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc::{channel, RecvTimeoutError, Sender};

    use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions, Stream};

    const PATIENCE: Duration = Duration::from_millis(200);
    const OUTCOME_DEADLINE: Duration = Duration::from_secs(10);

    struct Server {
        endpoint: std::path::PathBuf,
        _client_left: Sender<()>,
        _home: tempfile::TempDir,
    }

    fn server(mut step: impl FnMut(&mut Stream) -> std::io::Result<()> + Send + 'static) -> Server {
        let home = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-call-lane-{}-{}",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ));
        #[cfg(not(windows))]
        let endpoint = home.path().join("call.sock");
        let listener = ListenerOptions::new()
            .name(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap())
            .create_sync()
            .unwrap();
        let (client_left, left) = channel::<()>();
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            while left.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Timeout) {
                if step(&mut stream).is_err() {
                    return;
                }
            }
        });
        Server {
            endpoint,
            _client_left: client_left,
            _home: home,
        }
    }

    fn outcome<T: Send + 'static>(step: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, finished) = channel();
        std::thread::spawn(move || done.send(step()));
        finished
            .recv_timeout(OUTCOME_DEADLINE)
            .expect("the call never came back")
    }

    fn assert_the_call_gives_up(server: &Server, payload: Value) {
        let endpoint = server.endpoint.clone();
        let failure =
            outcome(move || call_once(&endpoint, "agent.event", &payload, PATIENCE)).unwrap_err();
        assert!(
            matches!(failure, CallFailure::Unreachable(_)),
            "{failure:?}"
        );
    }

    #[test]
    fn a_call_gives_up_on_a_server_that_never_reads() {
        let server = server(|_| Ok(()));
        assert_the_call_gives_up(&server, json!("x".repeat(16 * 1024 * 1024)));
    }

    #[test]
    fn a_call_gives_up_on_a_server_that_reads_slowly() {
        let server = server(|stream| stream.read(&mut [0u8; 4096]).map(drop));
        assert_the_call_gives_up(&server, json!("x".repeat(16 * 1024 * 1024)));
    }

    #[test]
    fn a_call_gives_up_on_a_server_that_answers_its_head_byte_by_byte() {
        let server = server(|stream| stream.write_all(b"H"));
        assert_the_call_gives_up(&server, json!({}));
    }

    #[test]
    fn a_call_gives_up_on_a_server_that_answers_its_body_byte_by_byte() {
        let mut head = Some("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
        let server = server(move |stream| stream.write_all(head.take().unwrap_or(" ").as_bytes()));
        assert_the_call_gives_up(&server, json!({}));
    }

    #[test]
    fn a_wire_without_time_left_neither_sends_nor_waits() {
        let server = server(|_| Ok(()));
        let mut wire =
            Wire::connect_with_timeout(&server.endpoint, MAX_HEAD_LINE, OUTCOME_DEADLINE).unwrap();
        let (sent, line, body) = outcome(move || {
            (
                wire.write_raw_with_timeout(b"late", Duration::ZERO),
                wire.read_line(Duration::ZERO),
                wire.read_exact_with_timeout(1, Duration::ZERO),
            )
        });
        assert_eq!(sent.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(matches!(line.unwrap(), LineRead::Idle));
        assert_eq!(body.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_request_names_the_call_lane_and_carries_its_exact_length() {
        let request = String::from_utf8(request_bytes("agent.event", &json!({"a": 1}))).unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /api/call HTTP/1.1\r\n"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {}", body.len())),
            "{head}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"method": "agent.event", "payload": {"a": 1}})
        );
    }

    #[test]
    fn an_answer_is_its_payload_and_a_refusal_keeps_its_code() {
        assert_eq!(
            parse_answer(200, br#"{"payload":{"accepted":true}}"#).unwrap(),
            json!({"accepted": true})
        );
        assert_eq!(
            parse_answer(
                404,
                br#"{"error":{"code":"method_not_found","message":"no"}}"#
            ),
            Err(CallFailure::Refused(CallRefusal {
                code: "method_not_found".into(),
                message: "no".into()
            }))
        );
        assert!(matches!(
            parse_answer(200, b"not json"),
            Err(CallFailure::Malformed(_))
        ));
    }

    #[test]
    fn no_endpoint_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-call-lane-absent-{}",
            std::process::id()
        ));
        #[cfg(not(windows))]
        let endpoint = dir.path().join("absent.sock");
        let failure =
            call_once(&endpoint, "agent.event", &json!({}), Duration::from_secs(2)).unwrap_err();
        assert!(
            matches!(failure, CallFailure::Unreachable(_)),
            "{failure:?}"
        );
        drop(dir);
    }
}
