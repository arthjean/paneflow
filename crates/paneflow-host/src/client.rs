use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_api::methods::server::SERVER_STOP;
use paneflow_api::methods::terminal::{Blob, FormattedScreen, MAX_CHUNK_BYTES};
use paneflow_config::schema::{HostInstanceToken, SessionGeneration, SessionId, WorkspaceId};
use serde_json::{Value, json};

use crate::data_stream::{
    DataStream, StreamOpenError, TERMINAL_SUBPROTOCOL, TerminalStream, Ticket,
};
use crate::host::{CellSize, CreateSession, SessionAppearance, SessionSummary};
use crate::protocol::{
    self, ClientHello, DATA_CHUNK_RAW_BYTES, HostIdentity, INPUT_ORIGIN_PROGRAM, Incompatibility,
    InputOrigin, MAX_CONTROL_FRAME_BYTES, REQUEST_DEADLINE, SHUTDOWN_REPLY_WAIT, encode_data,
    request,
};
use paneflow_ipc_client::host_control::SHORTEST_PROBE;
use paneflow_ipc_client::line_wire::{LineRead, Wire};
use paneflow_wire::client::{Control, Opened};
use paneflow_wire::link::{LinkError, LinkHello, ask_until_placed};

#[derive(Debug, thiserror::Error)]
pub enum HostClientError {
    #[error("{0}")]
    Stream(#[from] StreamOpenError),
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

    pub fn is_hang_up(&self) -> bool {
        matches!(
            self,
            Self::Unreachable { source, .. } | Self::Io(source)
                if paneflow_wire::client::is_hang_up(source.kind())
        )
    }

    pub fn code(&self) -> Option<i64> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn is_server_leaving(&self) -> bool {
        self.is_hang_up() || self.code() == Some(protocol::ERR_SHUTTING_DOWN)
    }

    pub fn session_in_the_surface(&self) -> Option<SessionId> {
        match self {
            Self::Rpc {
                code: protocol::ERR_SURFACE_TAKEN,
                data: Some(data),
                ..
            } => SessionId::parse(data["session"].as_str()?).ok(),
            _ => None,
        }
    }

    pub fn unavailability(&self) -> Option<paneflow_api::methods::availability::Availability> {
        match self {
            Self::Rpc {
                code: protocol::ERR_SURFACE_UNAVAILABLE,
                data: Some(data),
                ..
            } => serde_json::from_value(data.clone()).ok(),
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

    pub fn is_action_failure(&self) -> bool {
        matches!(
            self,
            Self::Rpc { data: Some(data), .. }
                if data[paneflow_api::client_key::ACTION_FAILED] == true
        )
    }

    pub fn names_a_replaced_program(&self) -> bool {
        matches!(
            self,
            Self::Rpc { data: Some(data), .. }
                if data["reason"] == paneflow_api::methods::terminal::PROGRAM_REPLACED
        )
    }

    pub fn unwritten_since_the_surface_moved_to(&self) -> Option<u64> {
        match self {
            Self::Rpc {
                data: Some(data), ..
            } if !self.is_action_failure() => data[paneflow_api::client_key::MOVED_TO].as_u64(),
            _ => None,
        }
    }

    pub fn is_capacity_refusal(&self) -> bool {
        self.code() == Some(protocol::ERR_BUSY)
            || matches!(
                self,
                Self::Stream(StreamOpenError::Rejected(crate::data_stream::Reject::Limit))
            )
    }

    pub fn is_caller_undecided(&self) -> bool {
        match self {
            Self::Rpc {
                data: Some(data), ..
            } => data[paneflow_api::authorize::PLACED_AGAIN_ON_THE_NEXT_CALL] == true,
            Self::Stream(error) => error.is_caller_undecided(),
            _ => false,
        }
    }

    pub fn is_connection_loss(&self) -> bool {
        matches!(
            self,
            Self::Unreachable { .. } | Self::Io(_) | Self::Protocol(_)
        )
    }

    pub fn is_final_refusal(&self) -> bool {
        let Self::Rpc { code, data, .. } = self else {
            return false;
        };
        let reason = data
            .as_ref()
            .and_then(|data| data.get("reason"))
            .and_then(Value::as_str);
        match *code {
            protocol::ERR_INVALID_PARAMS | protocol::ERR_METHOD_NOT_FOUND => true,
            paneflow_api::principal::ERR_PRINCIPAL_REFUSED => {
                reason != Some(paneflow_wire::control::REASON_CONTROL_PENDING)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTextReply {
    pub text: String,
    pub live: bool,
    pub available: bool,
    pub complete: bool,
}

enum Transport {
    Wire(Wire),
    Direct(Box<Control>),
    InProcess(Box<crate::server::in_process::InProcess>),
    Control(paneflow_wire::link::Link),
}

#[derive(Clone, Copy, Debug)]
pub struct ServerClock {
    ms: u64,
    heard_at: Instant,
}

impl ServerClock {
    fn at(&self, instant: Instant) -> u64 {
        let ahead = instant.saturating_duration_since(self.heard_at);
        self.ms
            .saturating_add(u64::try_from(ahead.as_millis()).unwrap_or(u64::MAX))
    }
}

pub struct HostClient {
    transport: Transport,
    next_id: u64,
    identity: HostIdentity,
    stopping: Option<String>,
    until: Option<Instant>,
}

pub(crate) fn last_screen_through<E>(
    session: &str,
    mut call: impl FnMut(&str, Value) -> Result<Value, E>,
) -> Result<Option<String>, E> {
    let whole = json!({"session": session, "replay": true, "max_bytes": MAX_CHUNK_BYTES});
    let first = call("terminal.format", whole)?;
    let Ok(FormattedScreen {
        content: mut screen,
        id,
        eof: mut done,
        ..
    }) = serde_json::from_value(first)
    else {
        return Ok(None);
    };
    loop {
        if screen.len() > crate::runtime::LAST_SCREEN_MAX_BYTES {
            return Ok(None);
        }
        if done {
            return Ok(Some(screen));
        }
        let next = json!({
            "session": session,
            "id": id,
            "offset": screen.len(),
            "max_bytes": MAX_CHUNK_BYTES,
        });
        let Ok(part) = serde_json::from_value::<Blob>(call("terminal.blob_read", next)?) else {
            return Ok(None);
        };
        if part.data.is_empty() {
            return Ok(None);
        }
        screen.push_str(&part.data);
        done = part.eof;
    }
}

impl HostClient {
    pub(crate) fn legacy(endpoint: &Path, patience: Duration) -> Option<Self> {
        let mut wire =
            Wire::connect_with_timeout(endpoint, MAX_CONTROL_FRAME_BYTES, patience).ok()?;
        wire.write_raw_with_timeout(b"GET /api/control HTTP/1.0\r\n\r\n", patience)
            .ok()?;
        let LineRead::Line(line) = wire.read_line(patience).ok()? else {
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
            patience,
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
                return Err(HostClientError::Io(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "the server closed the control connection",
                )));
            }
        };
        Self::greet_control(Transport::Direct(control), hello, handshake_deadline)
    }

    pub fn over_control(
        link: paneflow_wire::link::Link,
        hello: &ClientHello,
    ) -> Result<Self, HostClientError> {
        Self::over_control_within(link, hello, REQUEST_DEADLINE)
    }

    pub fn over_control_within(
        link: paneflow_wire::link::Link,
        hello: &ClientHello,
        deadline: Duration,
    ) -> Result<Self, HostClientError> {
        Self::greet_control(Transport::Control(link), hello, deadline)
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
            until: None,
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
            stopping: None,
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
        client.stopping = offered["stopping"].as_str().map(str::to_string);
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

    pub fn found_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    pub fn revision(&self) -> Option<u32> {
        match &self.transport {
            Transport::Control(link) => link.revision(),
            _ => None,
        }
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, HostClientError> {
        if let (Some(until), Transport::Control(link)) = (self.until, &self.transport) {
            return link
                .call_sent_by(method, params, until, REQUEST_DEADLINE)
                .map_err(|error| control_error(link.endpoint(), error));
        }
        self.call_within(method, params, REQUEST_DEADLINE)
    }

    pub fn type_keys(
        &mut self,
        keys: &mut paneflow_api::methods::host::ClientKeysParams,
        clock: &mut Option<ServerClock>,
    ) -> Result<Option<Vec<Result<Value, HostClientError>>>, HostClientError> {
        if clock.is_none() {
            let typed = std::mem::take(&mut keys.keys);
            let read = self.call_keys(keys, clock);
            keys.keys = typed;
            if read?.is_none() {
                return Ok(None);
            }
        }
        for _ in 0..2 {
            let given_up_at = Instant::now() + REQUEST_DEADLINE;
            keys.run_by = clock.map(|clock| clock.at(given_up_at));
            match self.call_keys(keys, clock)? {
                Some(answers) if answers.is_empty() => {}
                answers => return Ok(answers),
            }
        }
        Ok(Some(Vec::new()))
    }

    fn call_keys(
        &mut self,
        keys: &paneflow_api::methods::host::ClientKeysParams,
        clock: &mut Option<ServerClock>,
    ) -> Result<Option<Vec<Result<Value, HostClientError>>>, HostClientError> {
        const METHOD: &str = "client.keys";
        let params = to_value(keys)?;
        let reply = if let Transport::Control(link) = &self.transport {
            link.call_sent_by_if_supported(METHOD, params, self.until, REQUEST_DEADLINE)
                .map_err(|error| control_error(link.endpoint(), error))?
        } else {
            match self.call(METHOD, params) {
                Err(error) if error.code() == Some(protocol::ERR_METHOD_NOT_FOUND) => None,
                reply => Some(reply?),
            }
        };
        let Some(mut reply) = reply else {
            return Ok(None);
        };
        let heard_at = Instant::now();
        let (Value::Array(answers), Some(ms)) =
            (reply["answers"].take(), reply["clock_ms"].as_u64())
        else {
            return Err(HostClientError::Protocol(format!(
                "{METHOD} answered without its answers or its clock"
            )));
        };
        *clock = Some(ServerClock { ms, heard_at });
        if answers.len() > keys.keys.len() {
            return Err(HostClientError::Protocol(format!(
                "{METHOD} gave {} answers for {} keys",
                answers.len(),
                keys.keys.len()
            )));
        }
        Ok(Some(
            answers
                .into_iter()
                .map(|answer| match answer.get("error") {
                    Some(error) if !error.is_null() => {
                        Err(control_refusal(LinkError::of_response(error)))
                    }
                    _ => Ok(answer),
                })
                .collect(),
        ))
    }

    pub fn shut_down(&mut self, params: Value) -> Result<Value, HostClientError> {
        self.call_within("host.shutdown", params, SHUTDOWN_REPLY_WAIT)
    }

    pub(crate) fn stop_server(&mut self) -> Result<(), HostClientError> {
        match self.call_within(SERVER_STOP, json!({}), SHUTDOWN_REPLY_WAIT) {
            Err(error) if error.code() == Some(protocol::ERR_METHOD_NOT_FOUND) => self
                .shut_down(json!({"force": true, "save": true}))
                .map(drop),
            answered => answered.map(drop),
        }
    }

    pub fn limit_calls_until(&mut self, until: Option<Instant>) {
        self.until = until;
    }

    pub fn call_within(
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
                return ask_until_placed(deadline, HostClientError::is_caller_undecided, |left| {
                    control.set_timeout(left);
                    let mut reply = control.call(method, params.clone())?;
                    if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
                        let error = LinkError::of_response(error);
                        return Err(HostClientError::Rpc {
                            code: legacy_code(&error),
                            message: error.message,
                            data: error.data.map(|data| *data),
                        });
                    }
                    Ok(reply["payload"].take())
                });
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

    pub fn last_screen(&mut self, session: &SessionId) -> Result<Option<String>, HostClientError> {
        last_screen_through(session.as_str(), |method, asked| self.call(method, asked))
    }

    pub fn create(&mut self, request: &CreateSession) -> Result<SessionSummary, HostClientError> {
        self.call_summary("session.create", to_value(request)?)
    }

    pub fn create_in_surface(
        &mut self,
        request: &CreateSession,
        surface: u64,
    ) -> Result<SessionSummary, HostClientError> {
        let mut params = to_value(request)?;
        params["surface_id"] = surface.into();
        self.call_summary("session.create", params)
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
        self.restart_in_surface(session, generation, Some(resume), None)
    }

    pub fn restart_in_surface(
        &mut self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        resume: Option<&crate::host::ResumeRequest>,
        surface: Option<u64>,
    ) -> Result<SessionSummary, HostClientError> {
        self.call_summary(
            "session.restart",
            json!({
                "session": session,
                "generation": generation,
                "resume": resume,
                "surface_id": surface,
            }),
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
        self.input_aimed(session, generation, bytes, origin, None)
    }

    pub fn input_aimed(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        bytes: &[u8],
        origin: InputOrigin,
        remote_generation: Option<u64>,
    ) -> Result<usize, HostClientError> {
        let mut accepted = 0usize;
        for chunk in bytes.chunks(DATA_CHUNK_RAW_BYTES) {
            let mut params =
                json!({"session": session, "generation": generation, "data": encode_data(chunk)});
            if origin == InputOrigin::Program {
                params["origin"] = json!(INPUT_ORIGIN_PROGRAM);
            }
            if let Some(remote_generation) = remote_generation {
                params["remote_generation"] = json!(remote_generation);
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
        self.resize_reporting_owner(session, generation, cols, rows, cell)
            .map(|_| ())
    }

    pub fn resize_reporting_owner(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
    ) -> Result<Option<String>, HostClientError> {
        let method = if self.control_client_id().is_some() {
            "terminal.resize"
        } else {
            "session.resize"
        };
        let reply = self.call(
            method,
            json!({
                "session": session,
                "generation": generation,
                "cols": cols,
                "rows": rows,
                "cell": cell,
            }),
        )?;
        Ok(reply["owner"].as_str().map(str::to_owned))
    }

    pub fn take_ownership(
        &mut self,
        session: &SessionId,
        generation: SessionGeneration,
        cols: u16,
        rows: u16,
        cell: Option<CellSize>,
    ) -> Result<bool, HostClientError> {
        if self.control_client_id().is_none() {
            return Err(HostClientError::Protocol(
                "terminal ownership needs a control connection".into(),
            ));
        }
        let reply = self.call(
            "surface.own",
            json!({
                "session": session, "generation": generation, "mode": "take",
                "preferred_size": {"cols": cols, "rows": rows, "cell": cell},
            }),
        )?;
        let client = self.control_client_id();
        Ok(reply["owner"]
            .as_str()
            .is_some_and(|owner| client.as_deref() == Some(owner)))
    }

    fn control_client_id(&self) -> Option<String> {
        match &self.transport {
            Transport::Control(link) => Some(link.client_id()),
            Transport::Direct(control) => Some(control.client_id().to_owned()),
            _ => None,
        }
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

    pub fn terminal(
        &mut self,
        endpoint: &Path,
        session: &SessionId,
    ) -> Result<TerminalStream, HostClientError> {
        let reply = self.call(
            "data.connect",
            json!({"session":session,"subprotocol":TERMINAL_SUBPROTOCOL}),
        )?;
        let ticket = reply["ticket"]
            .as_str()
            .and_then(Ticket::decode)
            .ok_or_else(|| HostClientError::Protocol("data.connect returned no ticket".into()))?;
        let timeout = Duration::from_secs(30);
        let stream = DataStream::hello(endpoint, TERMINAL_SUBPROTOCOL, ticket, timeout)
            .map_err(StreamOpenError::from)?;
        Ok(TerminalStream::read(stream, timeout)?)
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

pub(crate) fn legacy_code(error: &paneflow_wire::link::LinkError) -> i64 {
    let by_reason = match error.reason() {
        Some("busy") => Some(protocol::ERR_BUSY),
        Some("generation_mismatch") => Some(protocol::ERR_GENERATION_MISMATCH),
        Some("session_not_live") => Some(protocol::ERR_SESSION_NOT_LIVE),
        Some("session_live") => Some(protocol::ERR_SESSION_LIVE),
        Some("launch_pending") => Some(protocol::ERR_LAUNCH_PENDING),
        Some("ownership_unresolved") => Some(protocol::ERR_OWNERSHIP_UNRESOLVED),
        Some("shutting_down") => Some(protocol::ERR_SHUTTING_DOWN),
        Some("output_evicted") => Some(protocol::ERR_OUTPUT_EVICTED),
        Some("surface_taken") => Some(protocol::ERR_SURFACE_TAKEN),
        Some("surface_gone") => Some(protocol::ERR_SURFACE_GONE),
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
        "surface_unavailable" => protocol::ERR_SURFACE_UNAVAILABLE,
        "timeout" => protocol::ERR_DEADLINE,
        _ => protocol::ERR_INTERNAL,
    })
}

fn control_refusal(error: paneflow_wire::link::LinkError) -> HostClientError {
    HostClientError::Rpc {
        code: legacy_code(&error),
        message: error.message,
        data: error.data.map(|data| *data),
    }
}

fn control_error(
    endpoint: &paneflow_wire::Endpoint,
    error: paneflow_wire::link::LinkError,
) -> HostClientError {
    if !error.is_transport() {
        return control_refusal(error);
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

    #[test]
    fn a_long_last_screen_is_read_whole_and_an_endless_one_is_left() {
        let read = |total: usize| {
            let whole: String = "0123456789".chars().cycle().take(total).collect();
            let mut asked = 0;
            let screen = last_screen_through("session", |method, params| {
                asked += 1;
                let from = params["offset"].as_u64().unwrap_or(0) as usize;
                let to = whole.len().min(from + MAX_CHUNK_BYTES);
                let eof = to == whole.len();
                Ok::<_, ()>(match method {
                    "terminal.format" => {
                        json!({"content": whole[..to], "id": 7, "total": total, "eof": eof})
                    }
                    _ => {
                        assert_eq!(params["id"], 7);
                        json!({"data": whole[from..to], "id": 7, "total": total, "eof": eof})
                    }
                })
            });
            (screen.unwrap().is_some_and(|screen| screen == whole), asked)
        };
        assert_eq!(read(MAX_CHUNK_BYTES * 2 + 1), (true, 3));
        assert_eq!(read(MAX_CHUNK_BYTES * 9), (false, 3));
        let at_once = |total: usize| {
            let whole =
                json!({"content": "x".repeat(total), "id": null, "total": total, "eof": true});
            let screen = last_screen_through("session", |_, _| Ok::<_, ()>(whole.clone()));
            screen.unwrap().map(|screen| screen.len())
        };
        let limit = crate::runtime::LAST_SCREEN_MAX_BYTES;
        assert_eq!(at_once(limit), Some(limit));
        assert_eq!(at_once(limit + 1), None);
        let refused = last_screen_through("session", |_, _| Err::<Value, _>("refused"));
        assert_eq!(refused, Err("refused"));
    }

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
    fn a_server_refusal_for_capacity_is_a_capacity_refusal_and_a_principal_refusal_is_not() {
        let endpoint = paneflow_wire::Endpoint::from(Path::new("fixture"));
        let refusal = |data: Value| {
            control_error(
                &endpoint,
                LinkError::of_response(&json!({
                    "code": "refused",
                    "message": "fixture",
                    "data": data,
                })),
            )
        };
        let busy = refusal(json!({"reason": paneflow_wire::control::REASON_BUSY}));
        assert!(busy.is_capacity_refusal(), "{busy:?}");
        assert_eq!(busy.code(), Some(protocol::ERR_BUSY));
        let principal = refusal(Value::Null);
        assert!(!principal.is_capacity_refusal(), "{principal:?}");
        assert_eq!(
            principal.code(),
            Some(paneflow_api::principal::ERR_PRINCIPAL_REFUSED)
        );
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
