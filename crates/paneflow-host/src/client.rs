use std::io;
use std::path::Path;
use std::time::Duration;

use paneflow_config::schema::{HostInstanceToken, SessionGeneration, SessionId, WorkspaceId};
use serde_json::{Value, json};

use crate::host::{CellSize, CreateSession, SessionAppearance, SessionSummary};
use crate::protocol::{
    self, ClientHello, DATA_CHUNK_RAW_BYTES, HostIdentity, INPUT_ORIGIN_PROGRAM, Incompatibility,
    InputOrigin, MAX_CHECKPOINT_BYTES, MAX_CONTROL_FRAME_BYTES, REQUEST_DEADLINE, decode_data,
    encode_data, request,
};
use crate::runtime::Checkpoint;
use paneflow_ipc_client::host_control::SHORTEST_PROBE;
use paneflow_ipc_client::line_wire::{LineRead, Wire};
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::link::{LinkError, LinkHello};

#[derive(Debug, thiserror::Error)]
pub enum HostClientError {
    #[error("local host unreachable at {endpoint}: {source}")]
    Unreachable { endpoint: String, source: io::Error },
    #[error("local host incompatible: {0}")]
    Incompatible(String),
    #[error("host error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("host protocol violation: {0}")]
    Protocol(String),
    #[error("connection to the local host failed: {0}")]
    Io(#[from] io::Error),
}

impl HostClientError {
    pub fn is_endpoint_absent(&self) -> bool {
        matches!(self, Self::Unreachable { source, .. } if matches!(source.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused))
    }

    pub fn is_unanswered(&self) -> bool {
        matches!(
            self,
            Self::Unreachable { source, .. } | Self::Io(source)
                if source.kind() == io::ErrorKind::TimedOut
        )
    }

    pub fn code(&self) -> Option<i64> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn is_session_gone(&self) -> bool {
        matches!(
            self.code(),
            Some(protocol::ERR_SESSION_NOT_FOUND)
                | Some(protocol::ERR_SESSION_NOT_LIVE)
                | Some(protocol::ERR_GENERATION_MISMATCH)
        )
    }

    pub fn is_capacity_refusal(&self) -> bool {
        self.code() == Some(protocol::ERR_BUSY)
    }

    pub fn is_connection_loss(&self) -> bool {
        matches!(
            self,
            Self::Unreachable { .. } | Self::Io(_) | Self::Protocol(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub session: SessionId,
    pub host_instance: HostInstanceToken,
    pub checkpoint: Checkpoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTextReply {
    pub text: String,
    pub live: bool,
    pub available: bool,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputEnd {
    pub next_offset: u64,
    pub live: bool,
    pub stopped_by_client: bool,
}

enum Transport {
    Wire(Wire),
    Direct(Box<Control>),
    InProcess(Box<crate::server::in_process::InProcess>),
    Control(paneflow_wire::link::Link),
}

pub struct HostClient {
    transport: Transport,
    next_id: u64,
    identity: HostIdentity,
}

impl HostClient {
    pub(crate) fn legacy(endpoint: &Path) -> Option<Self> {
        let mut wire =
            Wire::connect_with_timeout(endpoint, MAX_CONTROL_FRAME_BYTES, REQUEST_DEADLINE).ok()?;
        wire.write_raw_with_timeout(b"GET /api/control HTTP/1.0\r\n\r\n", REQUEST_DEADLINE)
            .ok()?;
        let LineRead::Line(line) = wire.read_line(REQUEST_DEADLINE).ok()? else {
            return None;
        };
        let response: Value = serde_json::from_str(&line).ok()?;
        if response["jsonrpc"] != "2.0"
            || response.get("id") != Some(&Value::Null)
            || response["error"]["code"] != protocol::ERR_PARSE
        {
            return None;
        }
        Self::greet(
            Transport::Wire(wire),
            &ClientHello::control("paneflow-desktop-bootstrap"),
            REQUEST_DEADLINE,
        )
        .ok()
    }

    pub fn connect(endpoint: &Path, hello: &ClientHello) -> Result<Self, HostClientError> {
        Self::connect_within(endpoint, hello, REQUEST_DEADLINE)
    }

    pub fn connect_within(
        endpoint: &Path,
        hello: &ClientHello,
        handshake_deadline: Duration,
    ) -> Result<Self, HostClientError> {
        let kind =
            if hello.attaches() || hello.client.starts_with(crate::peer::WINDOW_CLIENT_PREFIX) {
                "app"
            } else {
                "cli"
            };
        let request = LinkHello::new(kind, &hello.client, env!("CARGO_PKG_VERSION")).message(None);
        let opened = Control::open(endpoint, &request, handshake_deadline).map_err(|source| {
            HostClientError::Unreachable {
                endpoint: endpoint.display().to_string(),
                source,
            }
        })?;
        let control = match opened {
            Opened::Welcome(control) => control,
            Opened::Closed(Some((_, reason))) if reason.starts_with("no common API revision:") => {
                return Err(HostClientError::Incompatible(reason));
            }
            Opened::Refused(response) if response.status == 503 => {
                return Err(HostClientError::Rpc {
                    code: protocol::ERR_BUSY,
                    message: "host busy: too many concurrent connections".into(),
                    data: None,
                });
            }
            Opened::Refused(response) => {
                return Err(HostClientError::Protocol(format!(
                    "control upgrade refused with HTTP {}",
                    response.status
                )));
            }
            Opened::Closed(_) | Opened::Dropped => {
                return Err(HostClientError::Protocol(
                    "the server closed the control connection".into(),
                ));
            }
        };
        Self::greet_control(Transport::Direct(control), hello, handshake_deadline)
    }

    pub fn connect_legacy_line(
        endpoint: &Path,
        hello: &ClientHello,
    ) -> Result<Self, HostClientError> {
        let handshake_deadline = REQUEST_DEADLINE;
        let wire =
            Wire::connect_with_timeout(endpoint, MAX_CONTROL_FRAME_BYTES, handshake_deadline)
                .map_err(|source| HostClientError::Unreachable {
                    endpoint: endpoint.display().to_string(),
                    source,
                })?;
        Self::greet(Transport::Wire(wire), hello, handshake_deadline)
    }

    pub fn over_control(
        link: paneflow_wire::link::Link,
        hello: &ClientHello,
    ) -> Result<Self, HostClientError> {
        Self::greet_control(Transport::Control(link), hello, REQUEST_DEADLINE)
    }

    fn greet_control(
        transport: Transport,
        hello: &ClientHello,
        deadline: Duration,
    ) -> Result<Self, HostClientError> {
        match Self::greet(transport, hello, deadline) {
            Err(HostClientError::Rpc { code, message, .. })
                if code == protocol::ERR_INVALID_PARAMS =>
            {
                Err(HostClientError::Incompatible(message))
            }
            greeted => greeted,
        }
    }

    pub fn in_process(
        host: std::sync::Arc<crate::host::SessionHost>,
        hello: &ClientHello,
    ) -> Result<Self, HostClientError> {
        let caller = crate::server::in_process::InProcess::new(host);
        Self::greet(
            Transport::InProcess(Box::new(caller)),
            hello,
            REQUEST_DEADLINE,
        )
    }

    fn greet(
        transport: Transport,
        hello: &ClientHello,
        handshake_deadline: Duration,
    ) -> Result<Self, HostClientError> {
        let mut client = Self {
            transport,
            next_id: 1,
            identity: HostIdentity {
                name: String::new(),
                version: String::new(),
                protocol: 0,
                build_id: String::new(),
                host_instance: HostInstanceToken::new(),
                engine: hello
                    .engine
                    .clone()
                    .unwrap_or_else(protocol::local_engine_identity),
                pid: 0,
                home: String::new(),
                endpoint: String::new(),
                started_at_ms: 0,
            },
        };
        let offered = match client.call_within("host.hello", to_value(hello)?, handshake_deadline) {
            Ok(value) => value,
            Err(HostClientError::Rpc { code, message, .. })
                if code == protocol::ERR_INCOMPATIBLE =>
            {
                return Err(HostClientError::Incompatible(message));
            }
            Err(HostClientError::Io(error)) => {
                return Err(client
                    .pending_refusal()
                    .unwrap_or(HostClientError::Io(error)));
            }
            Err(error) => return Err(error),
        };
        let identity: HostIdentity = serde_json::from_value(offered)
            .map_err(|e| HostClientError::Protocol(format!("invalid host identity: {e}")))?;
        protocol::check_compatibility(
            hello.protocol,
            &identity.engine,
            identity.protocol,
            hello.engine.as_ref(),
        )
        .map_err(|incompatibility: Incompatibility| {
            HostClientError::Incompatible(incompatibility.to_string())
        })?;
        if let Some(drift) = protocol::build_drift(&identity.version, hello.build.as_deref()) {
            log::info!("paneflow-host client: {drift}; protocol and engine decide compatibility");
        }
        client.identity = identity;
        Ok(client)
    }

    fn pending_refusal(&mut self) -> Option<HostClientError> {
        let Transport::Wire(wire) = &mut self.transport else {
            return None;
        };
        let LineRead::Line(line) = wire.read_line(SHORTEST_PROBE).ok()? else {
            return None;
        };
        let value: Value = serde_json::from_str(line.trim()).ok()?;
        if value.get("id").is_some_and(|id| !id.is_null()) || value.get("error").is_none() {
            return None;
        }
        result_or_error(value).err()
    }

    pub fn identity(&self) -> &HostIdentity {
        &self.identity
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, HostClientError> {
        self.call_within(method, params, REQUEST_DEADLINE)
    }

    fn call_within(
        &mut self,
        method: &str,
        params: Value,
        deadline: Duration,
    ) -> Result<Value, HostClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let wire = match &mut self.transport {
            Transport::InProcess(caller) => return result_or_error(caller.call(method, params)),
            Transport::Direct(control) => {
                control.set_timeout(deadline);
                let mut reply = control.call(method, params)?;
                if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
                    let error = LinkError::of_response(error);
                    return Err(HostClientError::Rpc {
                        code: legacy_code(&error),
                        message: error.message,
                        data: error.data.map(|data| *data),
                    });
                }
                return Ok(reply["payload"].take());
            }
            Transport::Control(link) => {
                return link
                    .call(method, params, deadline)
                    .map_err(|error| control_error(link.endpoint(), error));
            }
            Transport::Wire(wire) => wire,
        };
        wire.write_json(&request(id, method, params))?;
        let value = self.read_value_within(deadline)?;
        expect_id(&value, id)?;
        result_or_error(value)
    }

    fn read_value(&mut self) -> Result<Value, HostClientError> {
        self.read_value_within(REQUEST_DEADLINE)
    }

    fn read_value_within(&mut self, deadline: Duration) -> Result<Value, HostClientError> {
        let Transport::Wire(wire) = &mut self.transport else {
            return Err(HostClientError::Protocol(
                "a caller inside the Paneflow server reads no stream from the host".to_string(),
            ));
        };
        match wire.read_line(deadline)? {
            LineRead::Line(line) => serde_json::from_str(&line)
                .map_err(|e| HostClientError::Protocol(format!("invalid host frame: {e}"))),
            LineRead::Eof => Err(HostClientError::Protocol(
                "the host closed the connection".to_string(),
            )),
            LineRead::TooLong => Err(HostClientError::Protocol(
                "host frame exceeds the 64 KiB control frame limit".to_string(),
            )),
            LineRead::Idle => Err(HostClientError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("the host sent no frame within {deadline:?}"),
            ))),
        }
    }

    fn call_summary(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<SessionSummary, HostClientError> {
        let value = self.call(method, params)?;
        serde_json::from_value(value)
            .map_err(|e| HostClientError::Protocol(format!("invalid session summary: {e}")))
    }

    pub fn list(
        &mut self,
        workspace: Option<&WorkspaceId>,
    ) -> Result<Vec<crate::host::SessionRow>, HostClientError> {
        let value = self.call("session.list", json!({"workspace": workspace}))?;
        serde_json::from_value(value["sessions"].clone())
            .map_err(|e| HostClientError::Protocol(format!("invalid session list: {e}")))
    }

    pub fn inspect(&mut self, session: &SessionId) -> Result<SessionSummary, HostClientError> {
        self.call_summary("session.inspect", json!({"session": session}))
    }

    pub fn text(&mut self, session: &SessionId) -> Result<SessionTextReply, HostClientError> {
        let mut reply = SessionTextReply {
            text: String::new(),
            live: false,
            available: false,
            complete: false,
        };
        let mut from = 0u64;
        loop {
            let frame = self.call("session.text", json!({"session": session, "from": from}))?;
            reply
                .text
                .push_str(frame["text"].as_str().unwrap_or_default());
            reply.live = frame["live"].as_bool().unwrap_or(false);
            reply.available = frame["available"].as_bool().unwrap_or(false);
            reply.complete = frame["complete"].as_bool().unwrap_or(false);
            match frame["next_offset"].as_u64() {
                Some(next) if next > from => from = next,
                _ => return Ok(reply),
            }
        }
    }

    pub fn create(&mut self, request: &CreateSession) -> Result<SessionSummary, HostClientError> {
        self.call_summary("session.create", to_value(request)?)
    }

    pub fn stop(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<SessionSummary, HostClientError> {
        self.call_summary(
            "session.stop",
            json!({"session": session, "generation": generation}),
        )
    }

    pub fn restart(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<SessionSummary, HostClientError> {
        self.call_summary(
            "session.restart",
            json!({"session": session, "generation": generation}),
        )
    }

    pub fn restart_resuming(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        resume: &crate::host::ResumeRequest,
    ) -> Result<SessionSummary, HostClientError> {
        self.call_summary(
            "session.restart",
            json!({"session": session, "generation": generation, "resume": resume}),
        )
    }

    pub fn prepare_resume(
        &mut self,
        session: &SessionId,
        resume: &crate::host::ResumeRequest,
    ) -> Result<crate::host::PreparedResume, HostClientError> {
        let mut params = serde_json::to_value(resume).unwrap_or_else(|_| json!({}));
        params["session"] = json!(session);
        let value = self.call("session.prepare_resume", params)?;
        serde_json::from_value(value)
            .map_err(|error| HostClientError::Protocol(format!("invalid prepared resume: {error}")))
    }

    pub fn discard_resume(
        &mut self,
        session: &SessionId,
        record: paneflow_program_resume::RecordId,
    ) -> Result<SessionSummary, HostClientError> {
        self.call_summary(
            "session.discard_resume",
            json!({"session": session, "record": record}),
        )
    }

    pub fn remove(&mut self, session: &SessionId) -> Result<(), HostClientError> {
        self.call("session.remove", json!({"session": session}))?;
        Ok(())
    }

    pub fn input(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        bytes: &[u8],
    ) -> Result<usize, HostClientError> {
        self.input_from(session, generation, bytes, InputOrigin::Typed)
    }

    pub fn input_from(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        bytes: &[u8],
        origin: InputOrigin,
    ) -> Result<usize, HostClientError> {
        let mut accepted = 0usize;
        for chunk in bytes.chunks(DATA_CHUNK_RAW_BYTES) {
            let mut params =
                json!({"session": session, "generation": generation, "data": encode_data(chunk)});
            if origin == InputOrigin::Program {
                params["origin"] = json!(INPUT_ORIGIN_PROGRAM);
            }
            let reply = self.call("session.input", params)?;
            accepted =
                accepted.saturating_add(reply["accepted_bytes"].as_u64().unwrap_or(0) as usize);
        }
        Ok(accepted)
    }

    pub fn bind_runtime(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        runtime_id: Option<&str>,
    ) -> Result<(), HostClientError> {
        self.call(
            "session.runtime.bind",
            json!({"session": session, "generation": generation, "runtime_id": runtime_id}),
        )?;
        Ok(())
    }

    pub fn resize(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
    ) -> Result<(), HostClientError> {
        let client = match &self.transport {
            Transport::Control(link) => Some(link.client_id()),
            Transport::Direct(control) => Some(control.client_id().to_owned()),
            _ => None,
        };
        let method = if let Some(client) = client {
            let claim = self.call(
                "surface.own",
                json!({
                    "session": session, "generation": generation, "mode": "request",
                    "preferred_size": {"cols": cols, "rows": rows, "cell": cell},
                }),
            )?;
            if claim["owner"] != client {
                return Ok(());
            }
            "terminal.resize"
        } else {
            "session.resize"
        };
        self.call(
            method,
            json!({
                "session": session,
                "generation": generation,
                "cols": cols,
                "rows": rows,
                "cell": cell,
            }),
        )
        .map(|_| ())
    }

    pub fn clear_history(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> Result<(), HostClientError> {
        self.call(
            "session.clear_history",
            json!({"session": session, "generation": generation}),
        )
        .map(|_| ())
    }

    pub fn reset(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> Result<(), HostClientError> {
        self.call(
            "session.reset",
            json!({"session": session, "generation": generation}),
        )
        .map(|_| ())
    }

    pub fn set_appearance(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        appearance: &SessionAppearance,
    ) -> Result<(), HostClientError> {
        self.call(
            "session.appearance",
            json!({"session": session, "generation": generation, "appearance": appearance}),
        )
        .map(|_| ())
    }

    pub fn set_workspace(
        &mut self,
        session: &SessionId,
        workspace: &WorkspaceId,
    ) -> Result<(), HostClientError> {
        self.call(
            "session.workspace",
            json!({"session": session, "workspace": workspace}),
        )
        .map(|_| ())
    }

    pub fn attach(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<Attachment, HostClientError> {
        let header = self.call(
            "session.attach",
            json!({"session": session, "generation": generation}),
        )?;
        let generation: SessionGeneration = serde_json::from_value(header["generation"].clone())
            .map_err(|e| HostClientError::Protocol(format!("invalid generation: {e}")))?;
        let host_instance: HostInstanceToken =
            serde_json::from_value(header["host_instance"].clone())
                .map_err(|e| HostClientError::Protocol(format!("invalid host instance: {e}")))?;
        let expected = header["bytes"]
            .as_u64()
            .ok_or_else(|| HostClientError::Protocol("missing checkpoint size".to_string()))?;
        if expected > MAX_CHECKPOINT_BYTES as u64 {
            return Err(HostClientError::Protocol(format!(
                "checkpoint of {expected} bytes exceeds the attachment limit"
            )));
        }
        let cols = header["cols"].as_u64().unwrap_or(0) as u16;
        let rows = header["rows"].as_u64().unwrap_or(0) as u16;
        let offset = header["offset"]
            .as_u64()
            .ok_or_else(|| HostClientError::Protocol("missing checkpoint offset".to_string()))?;
        let mut snapshot = Vec::with_capacity(expected as usize);
        let mut next_index = 0u64;
        loop {
            let frame = self.read_value()?;
            match frame["type"].as_str() {
                Some("chunk") => {
                    if frame["index"].as_u64() != Some(next_index) {
                        return Err(HostClientError::Protocol(
                            "checkpoint chunks arrived out of order".to_string(),
                        ));
                    }
                    next_index += 1;
                    let data = frame["data"].as_str().unwrap_or_default();
                    let bytes = decode_data(data).map_err(HostClientError::Protocol)?;
                    if snapshot.len() + bytes.len() > expected as usize {
                        return Err(HostClientError::Protocol(
                            "checkpoint exceeded its announced size".to_string(),
                        ));
                    }
                    snapshot.extend_from_slice(&bytes);
                }
                Some("end") => break,
                _ => {
                    return Err(result_or_error(frame).err().unwrap_or_else(|| {
                        HostClientError::Protocol(
                            "unexpected frame in checkpoint stream".to_string(),
                        )
                    }));
                }
            }
        }
        if snapshot.len() as u64 != expected {
            return Err(HostClientError::Protocol(format!(
                "checkpoint delivered {} of {expected} bytes",
                snapshot.len()
            )));
        }
        Ok(Attachment {
            session: session.clone(),
            host_instance,
            checkpoint: Checkpoint {
                generation,
                offset,
                cols,
                rows,
                snapshot,
                cell: crate::host::CellSize {
                    width: 0,
                    height: 0,
                },
                appearance: None,
                runtime_id: 0,
            },
        })
    }

    pub fn follow_approvals(
        &mut self,
        mut on_snapshot: impl FnMut(&Value) -> bool,
    ) -> Result<(), HostClientError> {
        let header = self.call(crate::agent_write::METHOD_APPROVAL_FOLLOW, json!({}))?;
        if !on_snapshot(&header) {
            return Ok(());
        }
        loop {
            let frame = self.read_value()?;
            match frame["type"].as_str() {
                Some("approvals") => {
                    if !on_snapshot(&frame) {
                        return Ok(());
                    }
                }
                Some("keepalive") => {}
                Some("end") => {
                    return Err(HostClientError::Protocol(
                        frame["reason"]
                            .as_str()
                            .unwrap_or("the host ended the approval stream")
                            .to_string(),
                    ));
                }
                _ => {
                    return Err(result_or_error(frame).err().unwrap_or_else(|| {
                        HostClientError::Protocol("unexpected frame in approval stream".to_string())
                    }));
                }
            }
        }
    }

    pub fn decide_approval(&mut self, id: u64, allow: bool) -> Result<(), HostClientError> {
        let decision = if allow { "allow" } else { "deny" };
        self.call(
            crate::agent_write::METHOD_APPROVAL_DECIDE,
            json!({"id": id, "decision": decision}),
        )
        .map(|_| ())
    }

    pub fn output(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        from: u64,
        follow: bool,
        mut on_output: impl FnMut(u64, &[u8]) -> bool,
        mut keep_following: impl FnMut() -> bool,
    ) -> Result<OutputEnd, HostClientError> {
        self.call(
            "session.output",
            json!({"session": session, "generation": generation, "from": from, "follow": follow}),
        )?;
        let mut next_offset = from;
        loop {
            let frame = self.read_value()?;
            match frame["type"].as_str() {
                Some("output") => {
                    let offset = frame["offset"].as_u64().ok_or_else(|| {
                        HostClientError::Protocol("output frame without offset".to_string())
                    })?;
                    let data = frame["data"].as_str().unwrap_or_default();
                    let bytes = decode_data(data).map_err(HostClientError::Protocol)?;
                    next_offset = offset.saturating_add(bytes.len() as u64);
                    if !on_output(offset, &bytes) || !keep_following() {
                        return Ok(OutputEnd {
                            next_offset,
                            live: true,
                            stopped_by_client: true,
                        });
                    }
                }
                Some("keepalive") => {
                    if !keep_following() {
                        return Ok(OutputEnd {
                            next_offset,
                            live: true,
                            stopped_by_client: true,
                        });
                    }
                }
                Some("end") => {
                    let next_offset = frame["next_offset"].as_u64().ok_or_else(|| {
                        HostClientError::Protocol("end frame without next_offset".to_string())
                    })?;
                    return Ok(OutputEnd {
                        next_offset,
                        live: frame["live"].as_bool().unwrap_or(false),
                        stopped_by_client: false,
                    });
                }
                _ => {
                    return Err(result_or_error(frame).err().unwrap_or_else(|| {
                        HostClientError::Protocol("unexpected frame in output stream".to_string())
                    }));
                }
            }
        }
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, HostClientError> {
    serde_json::to_value(value).map_err(|e| HostClientError::Protocol(e.to_string()))
}

fn expect_id(value: &Value, id: u64) -> Result<(), HostClientError> {
    match value.get("id") {
        Some(Value::Number(n)) if n.as_u64() == Some(id) => Ok(()),
        Some(Value::Null) | None if value.get("error").is_some() => Ok(()),
        other => Err(HostClientError::Protocol(format!(
            "response id {other:?} does not match request {id}"
        ))),
    }
}

fn legacy_code(error: &paneflow_wire::link::LinkError) -> i64 {
    let by_reason = match error.reason() {
        Some("busy") => Some(protocol::ERR_BUSY),
        Some("generation_mismatch") => Some(protocol::ERR_GENERATION_MISMATCH),
        Some("session_not_live") => Some(protocol::ERR_SESSION_NOT_LIVE),
        Some("session_live") => Some(protocol::ERR_SESSION_LIVE),
        Some("launch_pending") => Some(protocol::ERR_LAUNCH_PENDING),
        Some("ownership_unresolved") => Some(protocol::ERR_OWNERSHIP_UNRESOLVED),
        Some("shutting_down") => Some(protocol::ERR_SHUTTING_DOWN),
        Some("output_evicted") => Some(protocol::ERR_OUTPUT_EVICTED),
        _ => None,
    };
    by_reason.unwrap_or(match error.code.as_str() {
        "session_not_found" => protocol::ERR_SESSION_NOT_FOUND,
        "method_not_found" => protocol::ERR_METHOD_NOT_FOUND,
        "bad_request" => protocol::ERR_INVALID_PARAMS,
        "refused" => paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
        "client_unavailable" => protocol::ERR_NO_CONTROLLER,
        "not_found" => crate::worker_lane::ERR_NOT_FOUND,
        "not_supported" => crate::worker_lane::ERR_STREAM_ON_CONTROL,
        "too_large" => protocol::ERR_FRAME_TOO_LARGE,
        "timeout" => protocol::ERR_DEADLINE,
        _ => protocol::ERR_INTERNAL,
    })
}

fn control_error(
    endpoint: &paneflow_wire::Endpoint,
    error: paneflow_wire::link::LinkError,
) -> HostClientError {
    if !error.is_transport() {
        return HostClientError::Rpc {
            code: legacy_code(&error),
            message: error.message,
            data: error.data.map(|data| *data),
        };
    }
    let kind = match error.code.as_str() {
        paneflow_wire::link::TIMED_OUT => io::ErrorKind::TimedOut,
        paneflow_wire::link::UNREACHABLE => {
            return HostClientError::Unreachable {
                endpoint: endpoint.to_string(),
                source: io::Error::new(io::ErrorKind::NotFound, error.message),
            };
        }
        _ => io::ErrorKind::ConnectionReset,
    };
    HostClientError::Io(io::Error::new(kind, error.message))
}

fn result_or_error(value: Value) -> Result<Value, HostClientError> {
    if let Some(error) = value.get("error") {
        return Err(HostClientError::Rpc {
            code: error["code"].as_i64().unwrap_or(0),
            message: error["message"]
                .as_str()
                .unwrap_or("unknown error")
                .to_string(),
            data: error.get("data").cloned(),
        });
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| HostClientError::Protocol("frame carries neither result nor error".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_busy_pipe_without_an_acceptor_times_out_without_claiming_the_host_is_absent() {
        use interprocess::local_socket::{GenericFilePath, ListenerOptions, Stream, prelude::*};
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-connect-deadline-{}",
            SessionId::new()
        ));
        let listener = ListenerOptions::new()
            .name(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap())
            .create_sync()
            .unwrap();
        let held =
            Stream::connect(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap()).unwrap();
        let accepted = listener.accept().unwrap();
        drop(listener);
        let handshake_deadline = std::time::Duration::from_millis(250);
        let started = std::time::Instant::now();
        let error = match HostClient::connect_within(
            &endpoint,
            &ClientHello::control("bounded-probe"),
            handshake_deadline,
        ) {
            Ok(_) => panic!("an endpoint with no acceptor cannot handshake"),
            Err(error) => error,
        };
        assert!(started.elapsed() < handshake_deadline + std::time::Duration::from_secs(2));
        assert!(!error.is_endpoint_absent());
        assert!(
            matches!(error, HostClientError::Unreachable { source, .. } if source.kind() == io::ErrorKind::TimedOut)
        );
        drop(accepted);
        drop(held);
    }

    #[test]
    fn an_inaccessible_or_stalled_endpoint_is_not_an_absent_host() {
        for (kind, absent) in [
            (io::ErrorKind::NotFound, true),
            (io::ErrorKind::ConnectionRefused, true),
            (io::ErrorKind::PermissionDenied, false),
            (io::ErrorKind::TimedOut, false),
            (io::ErrorKind::WouldBlock, false),
        ] {
            let error = HostClientError::Unreachable {
                endpoint: "fixture".into(),
                source: io::Error::from(kind),
            };
            assert_eq!(error.is_endpoint_absent(), absent);
        }
    }

    #[test]
    fn only_the_busy_code_is_a_capacity_refusal() {
        let rpc = |code| HostClientError::Rpc {
            code,
            message: "fixture".into(),
            data: None,
        };
        assert!(rpc(protocol::ERR_BUSY).is_capacity_refusal());
        for code in [
            protocol::ERR_CHECKPOINT_TOO_LARGE,
            protocol::ERR_LAUNCH_PENDING,
            protocol::ERR_SHUTTING_DOWN,
            protocol::ERR_INCOMPATIBLE,
            protocol::ERR_INTERNAL,
        ] {
            assert!(!rpc(code).is_capacity_refusal(), "{code}");
        }
        assert!(!HostClientError::Incompatible("fixture".into()).is_capacity_refusal());
        assert!(
            !HostClientError::Unreachable {
                endpoint: "fixture".into(),
                source: io::Error::from(io::ErrorKind::ConnectionRefused),
            }
            .is_capacity_refusal()
        );
    }
}
