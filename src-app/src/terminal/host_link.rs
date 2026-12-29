use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use paneflow_api::methods::facts::{exit_code_text, signed_exit_code};
use paneflow_api::methods::layout::SHUTTING_DOWN;
use paneflow_config::schema::{HostInstanceToken, SessionGeneration, SessionId, WorkspaceId};
use paneflow_host::data_stream::StreamOpenError;
use paneflow_host::protocol::{
    ClientHello, ERR_DEADLINE, ERR_GENERATION_MISMATCH, ERR_LAUNCH_PENDING,
    ERR_OWNERSHIP_UNRESOLVED, ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE,
};
use paneflow_host::{
    BootstrapError, CellSize, CreateSession, HostClient, HostClientError, SessionAppearance,
    SessionReconnection, SessionRow, SessionSummary, SessionTextReply,
};

use super::pty_session::SpawnParams;
use paneflow_wire::link::Link;

pub(crate) const CLIENT_NAME: &str = "paneflow-desktop";
pub(crate) const ACCESS_REMOVED: &str = "This server removed your access. Pair with it again in Settings > Devices, then select Retry in the sidebar.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostEndpoint {
    pub(crate) home: PathBuf,
    pub(crate) endpoint: PathBuf,
}

pub(crate) fn host_endpoint() -> Option<HostEndpoint> {
    let home = paneflow_home::paneflow_home()?;
    let endpoint = paneflow_host::endpoint::host_endpoint_path(&home);
    Some(HostEndpoint { home, endpoint })
}

pub(crate) fn hello() -> ClientHello {
    ClientHello::local(CLIENT_NAME)
}

#[derive(Debug)]
pub(crate) enum HostLinkError {
    NoHome,
    Bootstrap(BootstrapError),
    Client(HostClientError),
    Stream(paneflow_host::data_stream::StreamOpenError),
    Reconnecting(Box<HostLinkError>),
}

impl std::fmt::Display for HostLinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHome => {
                formatter.write_str("no Paneflow state home could be resolved; set PANEFLOW_HOME")
            }
            Self::Bootstrap(error) => write!(formatter, "{error}"),
            Self::Client(error) => write!(formatter, "{error}"),
            Self::Stream(error) => write!(formatter, "{error}"),
            Self::Reconnecting(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for HostLinkError {}

impl From<BootstrapError> for HostLinkError {
    fn from(error: BootstrapError) -> Self {
        Self::Bootstrap(error)
    }
}

impl From<HostClientError> for HostLinkError {
    fn from(error: HostClientError) -> Self {
        Self::Client(error)
    }
}

impl HostLinkError {
    fn is_connection_lost(&self) -> bool {
        match self {
            Self::NoHome | Self::Bootstrap(_) => false,
            Self::Client(error) => error.is_server_leaving(),
            Self::Stream(error) => error.is_connection_lost(),
            Self::Reconnecting(_) => true,
        }
    }

    pub(crate) fn user_message(&self) -> String {
        match self {
            lost if lost.is_connection_lost() => {
                format!("The connection to the local host keeps dropping: {lost}")
            }
            Self::NoHome => self.to_string(),
            Self::Bootstrap(error) => format!("The local host could not be started: {error}"),
            Self::Client(HostClientError::Incompatible(message)) => {
                format!(
                    "The running local host is incompatible with this Paneflow build: {message}"
                )
            }
            Self::Client(HostClientError::Unreachable { .. }) => {
                "The local host is not reachable.".to_string()
            }
            Self::Client(error) => format!("The local host refused the request: {error}"),
            Self::Stream(error) => {
                format!("The local host could not stream this terminal: {error}")
            }
            Self::Reconnecting(error) => error.user_message(),
        }
    }
}

pub(crate) fn connect(endpoint: &Path) -> Result<HostClient, HostClientError> {
    crate::control_link::client(endpoint, &hello())
}

fn connect_or_start(
    target: &HostEndpoint,
    abandoned: &dyn Fn() -> bool,
) -> Result<HostClient, HostLinkError> {
    connect_or(target, || {
        if abandoned() {
            return Err(HostLinkError::Stream(StreamOpenError::Abandoned));
        }
        let controller = std::env::current_exe().map_err(|source| {
            HostLinkError::Client(HostClientError::Unreachable {
                endpoint: target.endpoint.display().to_string(),
                source,
            })
        })?;
        crate::host_bootstrap::ensure(&target.home, &controller, CLIENT_NAME)?;
        Ok(())
    })
}

static STOPPING_EVERYTHING: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct StoppingEverything;

impl StoppingEverything {
    pub(crate) fn begin() -> Self {
        STOPPING_EVERYTHING.fetch_add(1, Ordering::AcqRel);
        Self
    }

    pub(crate) fn until_the_process_ends(self) {
        std::mem::forget(self);
    }

    fn under_way() -> bool {
        STOPPING_EVERYTHING.load(Ordering::Acquire) > 0
    }
}

impl Drop for StoppingEverything {
    fn drop(&mut self) {
        STOPPING_EVERYTHING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn connect_or(
    target: &HostEndpoint,
    start: impl FnOnce() -> Result<(), HostLinkError>,
) -> Result<HostClient, HostLinkError> {
    match connect_to_home(target) {
        Ok(client) => {
            if !client.found_stopping() || StoppingEverything::under_way() {
                return Ok(client);
            }
        }
        Err(HostLinkError::Client(error))
            if error.is_endpoint_absent() && !StoppingEverything::under_way() => {}
        Err(error) => return Err(error),
    }
    start()?;
    connect_to_home(target)
}

fn connect_to_home(target: &HostEndpoint) -> Result<HostClient, HostLinkError> {
    let client = connect(&target.endpoint)?;
    if paneflow_home::home_fingerprint(Path::new(&client.identity().home))
        != paneflow_home::home_fingerprint(&target.home)
    {
        return Err(BootstrapError::EndpointFaulted(
            target.endpoint.clone(),
            "the endpoint belongs to another state home".into(),
        )
        .into());
    }
    Ok(client)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionIntent {
    Create,
    Reattach,
    Restart { expected: Option<SessionGeneration> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaunchedProgram {
    pub(crate) generation: SessionGeneration,
    pub(crate) runs: bool,
}

impl LaunchedProgram {
    pub(crate) fn from_report(report: &serde_json::Value) -> Option<Self> {
        let lifecycle = &report["lifecycle"];
        let state = lifecycle.as_str().or_else(|| lifecycle["state"].as_str())?;
        (state != "starting").then_some(Self {
            generation: serde_json::from_value(report["generation"].clone()).ok()?,
            runs: state == "running",
        })
    }

    pub(crate) fn from_event(event: &serde_json::Value) -> Option<(SessionId, Self)> {
        use paneflow_api::methods::events::{TERMINAL_RESTARTED, TERMINAL_STARTED};
        if !matches!(
            event["type"].as_str(),
            Some(TERMINAL_STARTED | TERMINAL_RESTARTED)
        ) {
            return None;
        }
        let session = SessionId::parse(event["session"].as_str()?).ok()?;
        Some((session, Self::from_report(&event["payload"])?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostLinkEndKind {
    Exited { code: i32, signal: Option<String> },
    Failed,
    Lost,
    HostReplaced,
    Missing,
    Starting,
    Unverified,
    Restarted { generation: SessionGeneration },
    Incompatible,
    AttachRefused,
    AccessRemoved,
}

impl HostLinkEndKind {
    pub(crate) fn lost_by_the_host(&self) -> bool {
        match self {
            Self::Missing | Self::Lost | Self::HostReplaced => true,
            Self::Exited { code, signal } => *code != 0 || signal.is_some(),
            Self::Failed
            | Self::Starting
            | Self::Unverified
            | Self::Restarted { .. }
            | Self::Incompatible
            | Self::AttachRefused
            | Self::AccessRemoved => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostLinkAction {
    NewTerminal,
    Restart,
    Attach,
    Retry,
}

impl HostLinkAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NewTerminal => "New terminal",
            Self::Restart => "Restart",
            Self::Attach => "Attach",
            Self::Retry => "Retry",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostLinkEnd {
    pub(crate) kind: HostLinkEndKind,
    pub(crate) detail: String,
    observed_generation: Option<SessionGeneration>,
    resume_candidate: Option<Box<paneflow_host::host::ResumeCandidate>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FinalText {
    pub(crate) text: String,
    pub(crate) available: bool,
    pub(crate) complete: bool,
}

#[cfg(test)]
thread_local! {
    static RETAINED_CHECKPOINT_BYTES: std::sync::Arc<std::sync::atomic::AtomicUsize> =
        std::sync::Arc::default();
}

#[cfg(test)]
pub(crate) fn retained_checkpoint_bytes() -> usize {
    RETAINED_CHECKPOINT_BYTES.with(|retained| retained.load(std::sync::atomic::Ordering::Acquire))
}

#[derive(Debug)]
pub(crate) struct CheckpointPayload {
    bytes: Vec<u8>,
    #[cfg(test)]
    retained_by_creating_thread: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl CheckpointPayload {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        #[cfg(test)]
        let retained_by_creating_thread = RETAINED_CHECKPOINT_BYTES.with(|retained| {
            retained.fetch_add(bytes.len(), std::sync::atomic::Ordering::AcqRel);
            retained.clone()
        });
        Self {
            bytes,
            #[cfg(test)]
            retained_by_creating_thread,
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
impl Drop for CheckpointPayload {
    fn drop(&mut self) {
        self.retained_by_creating_thread
            .fetch_sub(self.bytes.len(), std::sync::atomic::Ordering::AcqRel);
    }
}

impl HostLinkEnd {
    pub(crate) fn note_final_output(&mut self, final_text: Option<&FinalText>) {
        if !matches!(self.kind, HostLinkEndKind::Exited { .. }) {
            return;
        }
        match final_text {
            Some(text) if !text.available => {
                self.detail = format!("{}. Final output is no longer available.", self.detail);
            }
            Some(text) if !text.complete => {
                self.detail = format!("{}. Some final output could not be collected.", self.detail);
            }
            _ => {}
        }
    }

    pub(crate) fn exited(code: i32, signal: Option<String>) -> Self {
        let detail = match &signal {
            Some(signal) => format!("Session ended ({signal})"),
            None if code != 0 => {
                format!("Session ended (exit {})", exit_code_text(i64::from(code)))
            }
            None => "Session ended".to_string(),
        };
        Self {
            kind: HostLinkEndKind::Exited { code, signal },
            detail,
            observed_generation: None,
            resume_candidate: None,
        }
    }

    pub(crate) fn missing() -> Self {
        Self {
            kind: HostLinkEndKind::Missing,
            observed_generation: None,
            resume_candidate: None,
            detail: "Session ended: the local host has no record of it".to_string(),
        }
    }

    pub(crate) fn incompatible(message: String) -> Self {
        Self {
            kind: HostLinkEndKind::Incompatible,
            observed_generation: None,
            resume_candidate: None,
            detail: format!(
                "The running local host is incompatible with this build and keeps its sessions: {message}"
            ),
        }
    }

    pub(crate) fn starting() -> Self {
        Self {
            kind: HostLinkEndKind::Starting,
            observed_generation: None,
            resume_candidate: None,
            detail: "The local host is still checking the process of this session".to_string(),
        }
    }

    pub(crate) fn unverified(reason: String) -> Self {
        Self {
            kind: HostLinkEndKind::Unverified,
            observed_generation: None,
            resume_candidate: None,
            detail: format!(
                "The local host still owns this process but could not verify it: {reason}"
            ),
        }
    }

    pub(crate) fn attach_refused(message: String) -> Self {
        Self {
            kind: HostLinkEndKind::AttachRefused,
            observed_generation: None,
            resume_candidate: None,
            detail: format!("The local host refused the attachment: {message}"),
        }
    }

    pub(crate) fn access_removed() -> Self {
        Self {
            kind: HostLinkEndKind::AccessRemoved,
            observed_generation: None,
            resume_candidate: None,
            detail: ACCESS_REMOVED.to_string(),
        }
    }

    pub(crate) fn host_replaced() -> Self {
        Self {
            kind: HostLinkEndKind::HostReplaced,
            observed_generation: None,
            resume_candidate: None,
            detail: "A new local host owns this state home; the process of this session did not survive."
                .to_string(),
        }
    }

    pub(crate) fn from_reconnection(
        reconnection: SessionReconnection,
        generation: SessionGeneration,
    ) -> Self {
        let mut end = match reconnection {
            SessionReconnection::Live => Self {
                kind: HostLinkEndKind::Restarted { generation },
                observed_generation: None,
                resume_candidate: None,
                detail: "This session was restarted elsewhere".to_string(),
            },
            SessionReconnection::Starting => Self::starting(),
            SessionReconnection::Unverified { reason } => Self::unverified(reason),
            SessionReconnection::Exited { code, signal } => {
                Self::exited(signed_exit_code(code).unwrap_or(-1), signal)
            }
            SessionReconnection::Failed { reason } => Self {
                kind: HostLinkEndKind::Failed,
                observed_generation: None,
                resume_candidate: None,
                detail: format!("The session failed to start: {reason}"),
            },
            SessionReconnection::HostReplaced { .. } => Self::host_replaced(),
            SessionReconnection::Lost => Self {
                kind: HostLinkEndKind::Lost,
                observed_generation: None,
                resume_candidate: None,
                detail: "Session lost: its process did not survive".to_string(),
            },
        };
        end.observed_generation = Some(generation);
        end
    }

    pub(crate) fn access_was_removed(&self) -> bool {
        self.kind == HostLinkEndKind::AccessRemoved
    }

    pub(crate) fn resume_candidate(&self) -> Option<&paneflow_host::host::ResumeCandidate> {
        self.resume_candidate.as_deref()
    }

    pub(crate) fn with_resume_candidate(
        mut self,
        candidate: Option<paneflow_host::host::ResumeCandidate>,
    ) -> Self {
        self.resume_candidate = candidate.map(Box::new);
        self
    }

    pub(crate) fn exit(&self) -> Option<(i32, Option<String>)> {
        match &self.kind {
            HostLinkEndKind::Exited { code, signal } => Some((*code, signal.clone())),
            _ => None,
        }
    }

    pub(crate) fn ended_generation(&self) -> Option<SessionGeneration> {
        self.observed_generation.filter(|_| self.restartable())
    }

    pub(crate) fn restartable(&self) -> bool {
        matches!(
            self.kind,
            HostLinkEndKind::Exited { .. }
                | HostLinkEndKind::Failed
                | HostLinkEndKind::Lost
                | HostLinkEndKind::HostReplaced
        )
    }

    pub(crate) fn action(&self) -> HostLinkAction {
        match self.kind {
            HostLinkEndKind::Missing => HostLinkAction::NewTerminal,
            HostLinkEndKind::Exited { .. }
            | HostLinkEndKind::Failed
            | HostLinkEndKind::Lost
            | HostLinkEndKind::HostReplaced => HostLinkAction::Restart,
            HostLinkEndKind::Restarted { .. } => HostLinkAction::Attach,
            HostLinkEndKind::Starting
            | HostLinkEndKind::Unverified
            | HostLinkEndKind::Incompatible
            | HostLinkEndKind::AttachRefused
            | HostLinkEndKind::AccessRemoved => HostLinkAction::Retry,
        }
    }

    pub(crate) fn action_label(&self) -> Option<&'static str> {
        Some(self.action().label())
    }

    pub(crate) fn secondary_action_label(&self) -> Option<&'static str> {
        matches!(self.kind, HostLinkEndKind::Incompatible).then_some("Restart server")
    }

    pub(crate) fn intent(&self, observed: Option<SessionGeneration>) -> SessionIntent {
        match self.action() {
            HostLinkAction::NewTerminal => SessionIntent::Create,
            HostLinkAction::Restart => match self.observed_generation.or(observed) {
                Some(expected) => SessionIntent::Restart {
                    expected: Some(expected),
                },
                None => SessionIntent::Reattach,
            },
            HostLinkAction::Attach | HostLinkAction::Retry => SessionIntent::Reattach,
        }
    }

    pub(crate) fn restore_recovery(
        &self,
        observed: Option<SessionGeneration>,
    ) -> Option<(SessionIntent, bool)> {
        if self.kind == HostLinkEndKind::Missing {
            return Some((SessionIntent::Create, true));
        }
        if !self.kind.lost_by_the_host() {
            return None;
        }
        match self.intent(observed) {
            intent @ SessionIntent::Restart { expected: Some(_) } => Some((intent, false)),
            SessionIntent::Create
            | SessionIntent::Reattach
            | SessionIntent::Restart { expected: None } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostLinkState {
    Attaching,
    Attached,
    CatchingUp,
    Reconnecting,
    WaitingForAnotherPane,
    WaitingForTheSavedState(String),
    Ended(HostLinkEnd),
    Unavailable(String),
}

impl HostLinkState {
    pub(crate) fn accepts_input(&self) -> bool {
        matches!(self, Self::Attaching | Self::Attached | Self::CatchingUp)
    }
}

#[derive(Clone)]
pub(crate) enum HostRoute {
    Local(PathBuf),
    Remote(Link),
}

impl HostRoute {
    pub(super) fn client(&self, hello: &ClientHello) -> Result<HostClient, HostClientError> {
        HostClient::over_control(self.link()?, hello)
    }

    pub(super) fn link(&self) -> Result<Link, HostClientError> {
        match self {
            Self::Local(path) => crate::control_link::link(path),
            Self::Remote(link) => Ok(link.latest()),
        }
    }

    pub(super) fn endpoint(&self) -> paneflow_wire::Endpoint {
        match self {
            Self::Local(path) => path.as_path().into(),
            Self::Remote(link) => link.latest().endpoint().clone(),
        }
    }

    pub(super) fn is_cut(&self) -> bool {
        match self {
            Self::Local(_) => false,
            Self::Remote(link) => link.latest().is_closed(),
        }
    }

    fn waits_while_it_reconnects<T>(
        &self,
        resolved: Result<T, HostLinkError>,
    ) -> Result<T, HostLinkError> {
        resolved.map_err(|error| {
            let link = match self {
                Self::Local(path) => crate::control_link::known_link(path),
                Self::Remote(link) => Some(link.latest()),
            };
            let Some(link) =
                link.filter(|link| error.is_connection_lost() && link.is_reconnecting())
            else {
                return error;
            };
            match link.refusal_while_reconnecting() {
                Some(refusal) if refusal.code == paneflow_wire::link::NO_COMMON_REVISION => {
                    HostClientError::Incompatible(refusal.message).into()
                }
                Some(refusal) => HostClientError::Protocol(format!(
                    "the Paneflow server on {} refused its control connection: {refusal}",
                    link.endpoint()
                ))
                .into(),
                None => HostLinkError::Reconnecting(Box::new(error)),
            }
        })
    }

    pub(super) fn access_was_removed(&self) -> bool {
        match self {
            Self::Local(_) => false,
            Self::Remote(link) => {
                let link = link.latest();
                !link.is_connected()
                    && paneflow_wire::client::device_is_unpaired(
                        link.endpoint(),
                        ACCESS_PROBE_DEADLINE,
                    )
            }
        }
    }

    #[cfg(test)]
    pub(super) fn open_stream(
        &self,
        session: &SessionId,
    ) -> Result<HostStream, paneflow_host::data_stream::StreamOpenError> {
        self.open_stream_behind(session, None, &|| false)
    }

    pub(super) fn open_stream_behind(
        &self,
        session: &SessionId,
        behind: Option<paneflow_host::data_stream::Token>,
        abandoned: &dyn Fn() -> bool,
    ) -> Result<HostStream, paneflow_host::data_stream::StreamOpenError> {
        match self {
            Self::Local(path) => open_stream_on(&local_link(path)?, session, behind, abandoned),
            Self::Remote(link) => open_stream_on(&link.latest(), session, behind, abandoned),
        }
    }
}

#[derive(Clone)]
pub(crate) struct HostAttachment {
    pub(crate) route: HostRoute,
    pub(crate) hello: ClientHello,
    pub(crate) session: SessionId,
    pub(crate) generation: SessionGeneration,
    pub(crate) host_instance: HostInstanceToken,
}

const ACCESS_PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
pub(crate) const STREAM_OPEN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) struct HostStream {
    pub(crate) snapshot: CheckpointPayload,
    pub(crate) stream: paneflow_host::data_stream::DataStream,
    pub(crate) pending: Vec<u8>,
}

impl std::fmt::Debug for HostStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostStream")
            .field("snapshot_bytes", &self.snapshot.as_slice().len())
            .field("pending_bytes", &self.pending.len())
            .finish_non_exhaustive()
    }
}

fn local_link(endpoint: &Path) -> Result<Link, paneflow_host::data_stream::StreamOpenError> {
    crate::control_link::link(endpoint)
        .map_err(|e| paneflow_host::data_stream::StreamOpenError::Io(e.to_string()))
}

#[cfg(test)]
pub(crate) fn open_host_stream(
    endpoint: &Path,
    session: &SessionId,
    behind: Option<paneflow_host::data_stream::Token>,
) -> Result<HostStream, paneflow_host::data_stream::StreamOpenError> {
    open_stream_on(&local_link(endpoint)?, session, behind, &|| false)
}

fn open_stream_on(
    link: &Link,
    session: &SessionId,
    behind: Option<paneflow_host::data_stream::Token>,
    abandoned: &dyn Fn() -> bool,
) -> Result<HostStream, StreamOpenError> {
    let connections = link.connections();
    open_stream_over(link, session, behind, abandoned).map_err(|error| {
        let same_connection = link.is_connected() && link.connections() == connections;
        if same_connection || matches!(error, StreamOpenError::Abandoned) {
            error
        } else {
            StreamOpenError::Disconnected(error.to_string())
        }
    })
}

fn open_stream_over(
    link: &Link,
    session: &SessionId,
    behind: Option<paneflow_host::data_stream::Token>,
    abandoned: &dyn Fn() -> bool,
) -> Result<HostStream, paneflow_host::data_stream::StreamOpenError> {
    use paneflow_host::data_stream::{
        CLOSE_STREAM_ENDED, DataStream, StreamOpenError, TERMINAL_SUBPROTOCOL, Ticket,
        read_snapshot,
    };
    use serde_json::json;
    let fail = |e: paneflow_wire::link::LinkError| {
        if e.is_disconnection() || e.reason() == Some(SHUTTING_DOWN) {
            StreamOpenError::Disconnected(e.to_string())
        } else if e.code == "not_found" {
            StreamOpenError::SessionGone(e.to_string())
        } else if e.is_caller_undecided() {
            StreamOpenError::Undecided(e.to_string())
        } else {
            StreamOpenError::Refused(e.to_string())
        }
    };
    let reply = link
        .call(
            "data.connect",
            json!({"session":session,"subprotocol":TERMINAL_SUBPROTOCOL}),
            STREAM_OPEN_DEADLINE,
        )
        .map_err(fail)?;
    if let Some(workspace) = reply["workspace_id"].as_u64() {
        link.call(
            "workspace.attach",
            json!({"workspace_id":workspace}),
            STREAM_OPEN_DEADLINE,
        )
        .map_err(fail)?;
        super::note_ownership_scope_change();
    }
    let ticket = reply["ticket"]
        .as_str()
        .and_then(Ticket::decode)
        .ok_or_else(|| StreamOpenError::Io("data.connect returned no ticket".into()))?;
    let mut stream = DataStream::hello_behind(
        link.endpoint(),
        TERMINAL_SUBPROTOCOL,
        ticket,
        behind,
        STREAM_OPEN_DEADLINE,
    )?;
    let (snapshot, pending) = match read_snapshot(&mut stream, STREAM_OPEN_DEADLINE, abandoned) {
        Ok(read) => read,
        Err(error) => {
            stream.close(CLOSE_STREAM_ENDED);
            return Err(error);
        }
    };
    Ok(HostStream {
        snapshot: CheckpointPayload::new(snapshot),
        stream,
        pending,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct HostedSession {
    pub(crate) endpoint: PathBuf,
    pub(crate) generation: SessionGeneration,
}

#[derive(Clone)]
pub(crate) struct HostedAttachment {
    pub(crate) attachment: HostAttachment,
    pub(crate) pid: u32,
    pub(crate) cwd: String,
    pub(crate) resume_attempt: Option<paneflow_host::host::ResumeAttemptReport>,
}

impl HostedAttachment {
    pub(crate) fn of(attachment: HostAttachment, live: SessionSummary) -> Self {
        Self {
            attachment,
            pid: live.manifest.process.map(|p| p.pid).unwrap_or(0),
            cwd: live.manifest.folder_here(),
            resume_attempt: live.resume_attempt,
        }
    }
}

#[derive(Clone)]
pub(super) struct AttachRequest {
    pub(super) intent: SessionIntent,
    pub(super) session: SessionId,
    pub(super) workspace: Option<WorkspaceId>,
    pub(super) params: SpawnParams,
    pub(super) appearance: SessionAppearance,
    pub(super) cell: Option<CellSize>,
    pub(super) resume: Option<paneflow_host::host::ResumeRequest>,
    pub(super) surface: Option<u64>,
    pub(super) beside: Option<SessionId>,
}

pub(crate) enum ResolveOutcome {
    Attached(Box<HostedAttachment>, Box<HostStream>),
    Ended(HostLinkEnd, Option<FinalText>),
    Starting,
    ShowsAnother(SessionId),
}

const FINAL_TEXT_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
const FINAL_TEXT_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

fn final_text_from(
    mut read: impl FnMut() -> Result<SessionTextReply, HostClientError>,
    patience: std::time::Duration,
    abandoned: &dyn Fn() -> bool,
) -> Result<Option<FinalText>, HostClientError> {
    let deadline = std::time::Instant::now() + patience;
    let mut so_far = None;
    loop {
        match read() {
            Ok(reply) => {
                let still_recorded = reply.live;
                so_far = Some(FinalText {
                    text: reply.text,
                    available: reply.available,
                    complete: reply.complete,
                });
                if !still_recorded {
                    return Ok(so_far);
                }
            }
            Err(error) if error.code() == Some(ERR_DEADLINE) => {}
            Err(error) if error.is_server_leaving() => return Err(error),
            Err(_) => return Ok(so_far),
        }
        if abandoned() || std::time::Instant::now() >= deadline {
            return Ok(so_far);
        }
        std::thread::sleep(FINAL_TEXT_RETRY);
    }
}

fn in_color(
    client: &mut HostClient,
    session: &SessionId,
    ended: SessionTextReply,
) -> Result<SessionTextReply, HostClientError> {
    if ended.live || !ended.available {
        return Ok(ended);
    }
    match client.last_screen(session) {
        Ok(Some(text)) => Ok(SessionTextReply { text, ..ended }),
        Err(error) if error.is_server_leaving() => Err(error),
        Ok(None) | Err(_) => Ok(ended),
    }
}

fn ended_with_final_text(
    client: &mut HostClient,
    session: &SessionId,
    mut end: HostLinkEnd,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let ended = end.observed_generation;
    let started_again = std::cell::Cell::new(false);
    let mut read = || {
        let reply = client
            .text(session)
            .and_then(|text| in_color(client, session, text));
        started_again.set(client.inspect(session).is_ok_and(|now| {
            now.pending_launch || ended.is_some_and(|ended| ended != now.manifest.generation)
        }));
        reply
    };
    let final_text = matches!(end.kind, HostLinkEndKind::Exited { .. })
        .then(|| {
            final_text_from(&mut read, FINAL_TEXT_PATIENCE, &|| {
                started_again.get() || abandoned()
            })
        })
        .transpose()?
        .map(|text| text.unwrap_or_default());
    if started_again.get() {
        return Ok(ResolveOutcome::Starting);
    }
    end.note_final_output(final_text.as_ref());
    Ok(ResolveOutcome::Ended(end, final_text))
}

pub(in crate::terminal) fn create_request(request: &AttachRequest) -> CreateSession {
    CreateSession {
        resume: request.resume.clone(),
        profile: request.params.profile,
        ..paneflow_launch::create_request(
            &request.params.launch(),
            request.session.clone(),
            request.workspace.clone(),
            Some(request.appearance.clone()),
            request.cell,
        )
    }
}

fn refused_start(error: HostClientError) -> Result<ResolveOutcome, HostLinkError> {
    match error.session_in_the_surface() {
        Some(shown) => Ok(ResolveOutcome::ShowsAnother(shown)),
        None => Err(error.into()),
    }
}

fn create_for(
    client: &mut HostClient,
    request: &AttachRequest,
) -> Result<SessionSummary, HostClientError> {
    let create = create_request(request);
    match request.surface {
        Some(surface) => client.create_in_surface(&create, surface),
        None => client.create(&create),
    }
}

fn folder_beside(client: &mut HostClient, source: &SessionId) -> Option<std::path::PathBuf> {
    let there = inspect_optional(client, source)
        .inspect_err(|error| log::warn!("paneflow: the folder beside {source}: {error}"))
        .ok()??
        .manifest
        .folder_there?;
    paneflow_launch::cwd::run_bounded(crate::workspace::CONFINE_TIMEOUT, move || {
        there.existing_here()
    })?
}

fn inspect_optional(
    client: &mut HostClient,
    session: &SessionId,
) -> Result<Option<SessionSummary>, HostClientError> {
    match client.inspect(session) {
        Ok(summary) => Ok(Some(summary)),
        Err(error) if error.code() == Some(ERR_SESSION_NOT_FOUND) => Ok(None),
        Err(error) => Err(error),
    }
}

fn end_of(client: &HostClient, summary: &SessionSummary) -> HostLinkEnd {
    let owner = client.identity().host_instance.clone();
    HostLinkEnd::from_reconnection(summary.reconnection(&owner), summary.manifest.generation)
        .with_resume_candidate(summary.resume_candidate.clone())
}

#[cfg(test)]
pub(crate) static REFUSED_ATTACHES_FOR_TEST: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(crate) static HELD_ATTACH_FOR_TEST: std::sync::Mutex<Option<SessionId>> =
    std::sync::Mutex::new(None);

pub(super) fn resolve(
    request: AttachRequest,
    server: ResolveServer,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    #[cfg(test)]
    if REFUSED_ATTACHES_FOR_TEST
        .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
            left.checked_sub(1)
        })
        .is_ok()
    {
        return Err(HostLinkError::NoHome);
    }
    let target = host_endpoint().ok_or(HostLinkError::NoHome)?;
    #[cfg(test)]
    {
        let session = request.session.clone();
        let resolved = resolve_unless(request, target, server, abandoned);
        while HELD_ATTACH_FOR_TEST
            .lock()
            .is_ok_and(|held| held.as_ref() == Some(&session))
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        resolved
    }
    #[cfg(not(test))]
    resolve_unless(request, target, server, abandoned)
}

#[cfg(test)]
fn resolve_at(
    request: AttachRequest,
    target: HostEndpoint,
) -> Result<ResolveOutcome, HostLinkError> {
    resolve_unless(request, target, ResolveServer::StartIfNeeded, &|| false)
}

fn resolve_unless(
    request: AttachRequest,
    target: HostEndpoint,
    server: ResolveServer,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let resolved = HostRoute::Local(target.endpoint.clone())
        .waits_while_it_reconnects(resolve_at_home(request, target, server, abandoned));
    match resolved {
        Err(
            HostLinkError::Client(HostClientError::Incompatible(message))
            | HostLinkError::Bootstrap(BootstrapError::Incompatible(_, message)),
        ) => Ok(ResolveOutcome::Ended(
            HostLinkEnd::incompatible(message),
            None,
        )),
        resolved => resolved,
    }
}

fn resolve_at_home(
    mut request: AttachRequest,
    target: HostEndpoint,
    server: ResolveServer,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let connected = match server {
        ResolveServer::StartIfNeeded => connect_or_start(&target, abandoned),
        ResolveServer::AlreadyRunning => connect_to_home(&target),
    };
    let mut client = connected?;
    if server == ResolveServer::AlreadyRunning && client.found_stopping() {
        return Ok(ResolveOutcome::Starting);
    }
    let existing = inspect_optional(&mut client, &request.session)?;
    if abandoned() {
        return Err(HostLinkError::Stream(StreamOpenError::Abandoned));
    }
    let live = match (request.intent, existing) {
        (_, Some(summary)) if summary.live && summary.owned => summary,
        (_, Some(summary)) if summary.owned && summary.pending_launch => {
            return Ok(ResolveOutcome::Starting);
        }
        (SessionIntent::Create, None) => {
            let beside = request.beside.take();
            if let Some(folder) = beside.and_then(|source| folder_beside(&mut client, &source)) {
                request.params.cwd = folder;
            }
            match create_for(&mut client, &request) {
                Ok(created) => created,
                Err(error) if error.code() == Some(ERR_LAUNCH_PENDING) => {
                    return Ok(ResolveOutcome::Starting);
                }
                Err(error) => return refused_start(error),
            }
        }
        (SessionIntent::Create, Some(summary)) => {
            let end = end_of(&client, &summary);
            return ended_with_final_text(&mut client, &request.session, end, abandoned);
        }
        (SessionIntent::Reattach, None) => {
            return Ok(ResolveOutcome::Ended(HostLinkEnd::missing(), None));
        }
        (SessionIntent::Reattach, Some(summary)) => {
            let end = end_of(&client, &summary);
            return ended_with_final_text(&mut client, &request.session, end, abandoned);
        }
        (SessionIntent::Restart { .. }, None) => {
            return Ok(ResolveOutcome::Ended(HostLinkEnd::missing(), None));
        }
        (SessionIntent::Restart { expected }, Some(summary)) => {
            let end = end_of(&client, &summary);
            if !end.restartable() || expected.is_none() {
                return ended_with_final_text(&mut client, &request.session, end, abandoned);
            }
            let restarted = client.restart_in_surface(
                &request.session,
                expected,
                request.resume.as_ref(),
                request.surface,
            );
            match restarted {
                Ok(restarted) => restarted,
                Err(error) if error.code() == Some(ERR_GENERATION_MISMATCH) => {
                    match inspect_optional(&mut client, &request.session)? {
                        Some(current) if current.live && current.owned => current,
                        Some(current) if current.owned && current.pending_launch => {
                            return Ok(ResolveOutcome::Starting);
                        }
                        Some(current) => {
                            let end = end_of(&client, &current);
                            return ended_with_final_text(
                                &mut client,
                                &request.session,
                                end,
                                abandoned,
                            );
                        }
                        None => return Ok(ResolveOutcome::Ended(HostLinkEnd::missing(), None)),
                    }
                }
                Err(error) if error.code() == Some(ERR_LAUNCH_PENDING) => {
                    return Ok(ResolveOutcome::Starting);
                }
                Err(error) => return refused_start(error),
            }
        }
    };
    if live.pending_launch && !live.live {
        return Ok(ResolveOutcome::Starting);
    }
    if let Some(workspace) =
        workspace_to_assign(live.manifest.workspace.as_ref(), request.workspace.as_ref())
        && let Err(error) = client.set_workspace(&request.session, workspace)
    {
        log::debug!(
            "paneflow: the host kept session {} in its previous workspace: {error}",
            request.session
        );
    }
    attach_live(
        HostRoute::Local(target.endpoint),
        request.session,
        &mut client,
        live,
        abandoned,
    )
}

pub(crate) fn server_at(link: &Link) -> Option<HostInstanceToken> {
    HostClient::over_control(link.clone(), &hello())
        .ok()
        .map(|client| client.identity().host_instance.clone())
}

pub(super) fn launched_at(link: Link, session: &SessionId) -> Option<LaunchedProgram> {
    HostRoute::Remote(link)
        .client(&hello())
        .ok()
        .and_then(|mut client| inspect_optional(&mut client, session).ok().flatten())
        .map(|summary| LaunchedProgram {
            generation: summary.manifest.generation,
            runs: summary.live && summary.owned,
        })
}

pub(super) fn resolve_remote(
    link: Link,
    session: SessionId,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let route = HostRoute::Remote(link);
    match resolve_on(route.clone(), session, abandoned) {
        Err(error @ HostLinkError::Stream(StreamOpenError::Abandoned)) => Err(error),
        Err(_) if route.access_was_removed() => {
            Ok(ResolveOutcome::Ended(HostLinkEnd::access_removed(), None))
        }
        resolved => route.waits_while_it_reconnects(resolved),
    }
}

fn resolve_on(
    route: HostRoute,
    session: SessionId,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let mut client = route.client(&hello())?;
    match inspect_optional(&mut client, &session) {
        Ok(Some(live)) if live.live && live.owned => {
            attach_live(route, session, &mut client, live, abandoned)
        }
        Ok(Some(summary)) if summary.owned && summary.pending_launch => {
            Ok(ResolveOutcome::Starting)
        }
        Ok(Some(summary)) => {
            let end = end_of(&client, &summary);
            ended_with_final_text(&mut client, &session, end, abandoned)
        }
        Ok(None) => Ok(ResolveOutcome::Ended(HostLinkEnd::missing(), None)),
        Err(error) if error.code() == Some(paneflow_host::worker_lane::ERR_NOT_FOUND) => {
            Ok(ResolveOutcome::Ended(HostLinkEnd::missing(), None))
        }
        Err(error) => Err(error.into()),
    }
}

fn attach_live(
    route: HostRoute,
    session: SessionId,
    client: &mut HostClient,
    live: SessionSummary,
    abandoned: &dyn Fn() -> bool,
) -> Result<ResolveOutcome, HostLinkError> {
    let generation = live.manifest.generation;
    let stream = match route.open_stream_behind(&session, None, abandoned) {
        Ok(stream) => stream,
        Err(error)
            if error.surface_closed()
                || matches!(
                    error,
                    paneflow_host::data_stream::StreamOpenError::SessionGone(_)
                ) =>
        {
            if matches!(route, HostRoute::Local(_))
                && let Some(current) = inspect_optional(client, &session)?
            {
                if current.live && current.owned {
                    return Ok(ResolveOutcome::Starting);
                }
                let end = end_of(client, &current);
                return ended_with_final_text(client, &session, end, abandoned);
            }
            let end = HostLinkEnd::missing();
            return Ok(ResolveOutcome::Ended(end, None));
        }
        Err(error) => return Err(HostLinkError::Stream(error)),
    };
    let attachment = HostAttachment {
        route,
        hello: hello(),
        session,
        generation,
        host_instance: client.identity().host_instance.clone(),
    };
    Ok(ResolveOutcome::Attached(
        Box::new(HostedAttachment::of(attachment, live)),
        Box::new(stream),
    ))
}

pub(crate) const TRANSIENT_RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
pub(crate) const TRANSIENT_QUIET_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);
const TRANSIENT_RETRY_BASE: std::time::Duration = std::time::Duration::from_millis(250);
const TRANSIENT_RETRY_CEILING: std::time::Duration = std::time::Duration::from_secs(4);
const SAVED_STATE_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

pub(crate) fn transient_retry_delay(session: &SessionId, attempt: u32) -> std::time::Duration {
    use std::hash::{Hash, Hasher};
    let ceiling = TRANSIENT_RETRY_BASE
        .saturating_mul(2u32.saturating_pow(attempt.min(31)))
        .min(TRANSIENT_RETRY_CEILING);
    let floor = ceiling / 2;
    let span = u64::try_from((ceiling - floor).as_millis()).unwrap_or(u64::MAX);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    session.as_str().hash(&mut hasher);
    attempt.hash(&mut hasher);
    floor + std::time::Duration::from_millis(hasher.finish() % span.saturating_add(1))
}

pub(crate) fn is_transient(result: &Result<ResolveOutcome, HostLinkError>) -> bool {
    match result {
        Ok(ResolveOutcome::Starting) => true,
        Err(HostLinkError::Client(error)) if error.is_capacity_refusal() => true,
        Err(HostLinkError::Stream(error)) if error.reconnect_required() => true,
        Err(error) if error.is_connection_lost() => true,
        _ => waits_for_another_pane(result),
    }
}

fn waits_for_another_pane(result: &Result<ResolveOutcome, HostLinkError>) -> bool {
    match result {
        Err(HostLinkError::Client(error)) => error.is_caller_undecided(),
        Err(HostLinkError::Stream(error)) => error.is_caller_undecided(),
        _ => false,
    }
}

fn waits_for_the_saved_state(result: &Result<ResolveOutcome, HostLinkError>) -> Option<String> {
    let Err(HostLinkError::Client(error)) = result else {
        return None;
    };
    Some(error.unavailability()?.explanation().to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetryPause {
    pub(crate) quiet: std::time::Duration,
    pub(crate) announce: bool,
    pub(crate) visible: std::time::Duration,
    pub(crate) shown: HostLinkState,
}

pub(crate) struct TransientRetry {
    session: SessionId,
    attempt: u32,
    first: Option<std::time::Instant>,
}

impl TransientRetry {
    pub(crate) fn new(session: SessionId) -> Self {
        Self {
            session,
            attempt: 0,
            first: None,
        }
    }

    fn is_spent(&self, now: std::time::Instant) -> bool {
        self.first
            .is_some_and(|first| now.saturating_duration_since(first) >= TRANSIENT_RETRY_BUDGET)
    }

    fn next_pause_of_a_link_that_reconnects(
        &mut self,
        now: std::time::Instant,
    ) -> Option<RetryPause> {
        self.first = None;
        let pause = self.next_pause(now);
        self.first = None;
        pause.map(|pause| RetryPause {
            quiet: std::time::Duration::ZERO,
            announce: true,
            visible: pause.quiet + pause.visible,
            ..pause
        })
    }

    pub(crate) fn next_pause(&mut self, now: std::time::Instant) -> Option<RetryPause> {
        let first = *self.first.get_or_insert(now);
        let elapsed = now.saturating_duration_since(first);
        if self.is_spent(now) {
            return None;
        }
        let delay = transient_retry_delay(&self.session, self.attempt);
        self.attempt = self.attempt.saturating_add(1);
        let quiet = TRANSIENT_QUIET_PERIOD.saturating_sub(elapsed).min(delay);
        Some(RetryPause {
            quiet,
            announce: elapsed + delay >= TRANSIENT_QUIET_PERIOD,
            visible: delay - quiet,
            shown: HostLinkState::Reconnecting,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResolveServer {
    StartIfNeeded,
    AlreadyRunning,
}

pub(super) async fn resolve_until_settled(
    session: SessionId,
    mut attempt: impl AsyncFnMut(ResolveServer) -> Result<ResolveOutcome, HostLinkError>,
    mut pause: impl AsyncFnMut(RetryPause) -> bool,
) -> Option<Result<ResolveOutcome, HostLinkError>> {
    let mut retry = TransientRetry::new(session);
    let mut server = ResolveServer::StartIfNeeded;
    loop {
        let resolved = attempt(server).await;
        if matches!(&resolved, Ok(ResolveOutcome::Starting)) {
            server = ResolveServer::AlreadyRunning;
        }
        let missing_during_restore = server == ResolveServer::AlreadyRunning
            && matches!(&resolved, Err(HostLinkError::Client(error)) if error.is_endpoint_absent());
        let why = if missing_during_restore {
            Some("The terminal server is stopped. Waiting for it to start.".into())
        } else {
            waits_for_the_saved_state(&resolved)
        };
        if let Some(why) = why {
            server = ResolveServer::AlreadyRunning;
            let until_the_server_tried_again = RetryPause {
                quiet: std::time::Duration::ZERO,
                announce: true,
                visible: SAVED_STATE_RETRY,
                shown: HostLinkState::WaitingForTheSavedState(why),
            };
            if !pause(until_the_server_tried_again).await {
                return None;
            }
            retry = TransientRetry::new(retry.session);
            continue;
        }
        if !is_transient(&resolved) {
            return Some(resolved);
        }
        if matches!(&resolved, Err(error) if error.is_connection_lost()) {
            server = ResolveServer::AlreadyRunning;
        }
        let now = std::time::Instant::now();
        let next = match &resolved {
            Err(HostLinkError::Reconnecting(_)) => retry.next_pause_of_a_link_that_reconnects(now),
            _ => retry.next_pause(now),
        };
        let Some(mut next) = next else {
            return Some(resolved);
        };
        if waits_for_another_pane(&resolved) {
            next.shown = HostLinkState::WaitingForAnotherPane;
        }
        if !pause(next).await {
            return None;
        }
    }
}

pub(crate) fn stop_session(
    endpoint: &Path,
    session: &SessionId,
    generation: SessionGeneration,
) -> Result<SessionSummary, HostClientError> {
    connect(endpoint)?.stop(session, Some(generation))
}

pub(super) fn stop_closed_dock_session(session: SessionId) {
    let stop = || -> Result<(), HostLinkError> {
        let target = host_endpoint().ok_or(HostLinkError::NoHome)?;
        let mut client = connect_to_home(&target)?;
        let Some(summary) = inspect_optional(&mut client, &session)? else {
            return Ok(());
        };
        if !summary.owned {
            return Ok(());
        }
        if summary.owns_process() {
            let ended = stop_session_until(
                &target.endpoint,
                &session,
                summary.manifest.generation,
                std::time::Instant::now() + paneflow_host::protocol::SHUTDOWN_REPLY_WAIT,
            )?;
            if ended.owns_process() {
                log::warn!("the closed dock terminal {session} still owns a process");
                return Ok(());
            }
        }
        client.remove(&session)?;
        Ok(())
    };
    if let Err(error) = stop() {
        log::warn!("the closed dock terminal {session} could not be stopped: {error}");
    }
}

fn stop_session_until(
    endpoint: &Path,
    session: &SessionId,
    generation: SessionGeneration,
    stop_by: std::time::Instant,
) -> Result<SessionSummary, HostClientError> {
    const ASK_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_millis(250);
    loop {
        let answer = stop_session(endpoint, session, generation);
        let still_ending = match &answer {
            Ok(summary) => summary.owns_process(),
            Err(error) => {
                error.is_unanswered()
                    || matches!(
                        error.code(),
                        Some(ERR_OWNERSHIP_UNRESOLVED | ERR_LAUNCH_PENDING)
                    )
            }
        };
        if !still_ending || std::time::Instant::now() >= stop_by {
            return answer;
        }
        std::thread::sleep(ASK_AGAIN_AFTER);
    }
}

fn window_endpoint() -> Result<PathBuf, String> {
    host_endpoint()
        .map(|target| target.endpoint)
        .ok_or_else(|| HostLinkError::NoHome.user_message())
}

pub(crate) fn resume_attempt_of(
    session: &SessionId,
) -> Result<Option<paneflow_host::host::ResumeAttemptReport>, String> {
    resume_attempt_at(&window_endpoint()?, session)
}

pub(crate) fn resume_attempt_at(
    endpoint: &Path,
    session: &SessionId,
) -> Result<Option<paneflow_host::host::ResumeAttemptReport>, String> {
    connect(endpoint)
        .and_then(|mut client| inspect_optional(&mut client, session))
        .map(|summary| summary.and_then(|summary| summary.resume_attempt))
        .map_err(|error| error.to_string())
}

pub(crate) fn shutdown_host(endpoint: &Path) -> Result<(), HostClientError> {
    connect(endpoint)?.shut_down(serde_json::json!({}))?;
    crate::control_link::forget(endpoint);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShutdownOutcome {
    Acknowledged,
    NoHost,
    Unsaved(String),
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct StopAllOutcome {
    pub(crate) stopped: usize,
    pub(crate) unresolved: Vec<(SessionId, String)>,
    pub(crate) unsaved: Vec<(SessionId, String)>,
    pub(crate) shutdown: Option<ShutdownOutcome>,
}

impl StopAllOutcome {
    pub(crate) fn confirmed(&self) -> bool {
        self.unresolved.is_empty()
            && self.unsaved.is_empty()
            && !matches!(
                self.shutdown,
                Some(ShutdownOutcome::Refused(_) | ShutdownOutcome::Unsaved(_))
            )
    }

    pub(crate) fn durability_only(&self) -> bool {
        self.unresolved.is_empty()
            && (!self.unsaved.is_empty()
                || matches!(self.shutdown, Some(ShutdownOutcome::Unsaved(_))))
            && !matches!(self.shutdown, Some(ShutdownOutcome::Refused(_)))
    }

    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.unresolved.is_empty() {
            parts.push(format!(
                "{} could not be confirmed stopped.",
                count_sessions(self.unresolved.len())
            ));
        }
        if !self.unsaved.is_empty() {
            parts.push(format!(
                "Paneflow could not record how {} ended.",
                count_sessions(self.unsaved.len())
            ));
        } else if matches!(self.shutdown, Some(ShutdownOutcome::Unsaved(_))) {
            parts.push("Paneflow could not record how your sessions ended.".to_string());
        }
        if matches!(self.shutdown, Some(ShutdownOutcome::Refused(_))) {
            parts.push("The session host did not shut down.".to_string());
        }
        parts.join(" ")
    }

    pub(crate) fn detail_lines(&self) -> Vec<String> {
        let unresolved = self.unresolved.iter().map(|(session, reason)| {
            format!("session {session} could not be confirmed stopped: {reason}")
        });
        let unsaved = self.unsaved.iter().map(|(session, reason)| {
            format!("session {session} stopped but its final state could not be saved: {reason}")
        });
        let host = match &self.shutdown {
            Some(ShutdownOutcome::Refused(reason)) => {
                Some(format!("the local host refused to shut down: {reason}"))
            }
            Some(ShutdownOutcome::Unsaved(reason)) => Some(format!(
                "the local host still owns unsaved final state: {reason}"
            )),
            _ => None,
        };
        unresolved.chain(unsaved).chain(host).collect()
    }

    fn step(&self) -> Option<String> {
        (!self.unresolved.is_empty()).then(|| {
            format!(
                "Waiting for {} to end.",
                count_sessions(self.unresolved.len())
            )
        })
    }

    pub(crate) fn detail(&self) -> String {
        self.detail_lines().join("; ")
    }
}

fn count_sessions(n: usize) -> String {
    if n == 1 {
        "1 session".to_string()
    } else {
        format!("{n} sessions")
    }
}

pub(crate) fn stop_sessions_and_shutdown(
    targets: Vec<(PathBuf, SessionId, SessionGeneration)>,
    host: Option<PathBuf>,
    report: impl Fn(String) + Send + Sync + 'static,
) -> StopAllOutcome {
    use std::time::Instant;
    let report = std::sync::Arc::new(report);
    let (_stopping, still_stopping) = std::sync::mpsc::channel();
    if let Some(endpoint) = host.clone() {
        let report = std::sync::Arc::clone(&report);
        let reporter = std::thread::Builder::new()
            .name("paneflow-stop-steps".into())
            .spawn(move || {
                paneflow_host::bootstrap::report_stop_steps(&endpoint, &still_stopping, |step| {
                    report(format!("The server is {step}."));
                });
            });
        if let Err(error) = reporter {
            log::warn!("paneflow: the steps of this stop are not shown: {error}");
        }
    }
    let deadline = Instant::now() + paneflow_host::protocol::SHUTDOWN_REPLY_WAIT;
    let mut last = StopAllOutcome {
        unresolved: targets
            .iter()
            .map(|(_, session, _)| (session.clone(), "stop acknowledgement pending".into()))
            .collect(),
        shutdown: host
            .as_ref()
            .map(|_| ShutdownOutcome::Refused("shutdown acknowledgement pending".into())),
        ..StopAllOutcome::default()
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("paneflow-stop-all".into())
        .spawn(move || {
            let outcome = stop_sessions_until(targets, host, deadline, &sender);
            let _ = sender.send((true, outcome));
        });
    if let Err(error) = spawned {
        last.shutdown = Some(ShutdownOutcome::Refused(error.to_string()));
        return last;
    }
    while let Ok((complete, outcome)) =
        receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        last = outcome;
        if complete {
            return last;
        }
        last.step().into_iter().for_each(|step| report(step));
    }
    last.shutdown = Some(ShutdownOutcome::Refused(format!(
        "the server did not confirm the stop within {:?}; it is still running and keeps what is pending",
        paneflow_host::protocol::SHUTDOWN_REPLY_WAIT
    )));
    last
}

fn stop_sessions_until(
    mut targets: Vec<(PathBuf, SessionId, SessionGeneration)>,
    host: Option<PathBuf>,
    deadline: std::time::Instant,
    progress: &std::sync::mpsc::Sender<(bool, StopAllOutcome)>,
) -> StopAllOutcome {
    let mut outcome = StopAllOutcome::default();
    if let Some(endpoint) = host.as_ref() {
        match connect(endpoint).and_then(|mut client| client.list(None)) {
            Ok(sessions) => {
                for row in sessions {
                    if row.owned
                        && !targets
                            .iter()
                            .any(|(_, session, _)| *session == row.session)
                    {
                        targets.push((endpoint.clone(), row.session, row.generation));
                    }
                }
            }
            Err(error) if error.is_endpoint_absent() => {}
            Err(error) => {
                outcome.shutdown = Some(ShutdownOutcome::Refused(error.to_string()));
                return outcome;
            }
        }
    }
    outcome.unresolved = targets
        .iter()
        .map(|(_, session, _)| (session.clone(), "stop acknowledgement pending".into()))
        .collect();
    outcome.shutdown = host
        .as_ref()
        .map(|_| ShutdownOutcome::Refused("shutdown acknowledgement pending".into()));
    let _ = progress.send((false, outcome.clone()));
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut pending = 0;
    let stop_by = deadline
        .min(std::time::Instant::now() + paneflow_host::HostTimings::DEFAULT.shutdown_budget);
    for (endpoint, session, generation) in targets {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let sender = sender.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-stop-session".into())
            .spawn(move || {
                let result = stop_session_until(&endpoint, &session, generation, stop_by);
                let _ = sender.send((endpoint, session, result));
            });
        if spawned.is_ok() {
            pending += 1;
        }
    }
    drop(sender);
    let mut stopped = Vec::new();
    while pending > 0 {
        let Ok((endpoint, session, result)) =
            receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        else {
            break;
        };
        pending -= 1;
        outcome.unresolved.retain(|(id, _)| *id != session);
        match result {
            Ok(summary) if summary.owns_process() => {
                log::warn!(
                    "paneflow: hosted session {session} is still owned by the host after the stop"
                );
                outcome.unresolved.push((
                    session,
                    format!(
                        "{} descendant process(es) are unresolved",
                        summary.descendants_unresolved
                    ),
                ));
            }
            Ok(summary) => {
                log::info!(
                    "paneflow: hosted session {session} stopped at quit ({})",
                    summary.manifest.lifecycle.label()
                );
                outcome.stopped += 1;
                match summary.durability_error {
                    Some(reason) => outcome.unsaved.push((session, reason)),
                    None => stopped.push((endpoint, session)),
                }
            }
            Err(error)
                if matches!(
                    error.code(),
                    Some(ERR_SESSION_NOT_FOUND) | Some(ERR_SESSION_NOT_LIVE)
                ) =>
            {
                log::info!("paneflow: hosted session {session} was already gone at quit");
                outcome.stopped += 1;
            }
            Err(error) => {
                log::warn!("paneflow: hosted session {session} stop at quit failed: {error}");
                outcome.unresolved.push((session, error.to_string()));
            }
        }
        let _ = progress.send((false, outcome.clone()));
    }
    if outcome.unresolved.is_empty() && outcome.unsaved.is_empty() {
        remove_stopped_sessions(&stopped, deadline);
    }
    if let Some(endpoint) = host
        && outcome.unresolved.is_empty()
        && std::time::Instant::now() < deadline
    {
        outcome.shutdown = Some(match shutdown_host(&endpoint) {
            Ok(()) => {
                log::info!("paneflow: host shutdown acknowledged at quit");
                ShutdownOutcome::Acknowledged
            }
            Err(error) if error.is_endpoint_absent() => ShutdownOutcome::NoHost,
            Err(error) if error.code() == Some(paneflow_host::protocol::ERR_DURABILITY) => {
                ShutdownOutcome::Unsaved(error.to_string())
            }
            Err(error) => {
                log::warn!("paneflow: host shutdown at quit refused: {error}");
                ShutdownOutcome::Refused(error.to_string())
            }
        });
    }
    outcome
}

fn remove_stopped_sessions(stopped: &[(PathBuf, SessionId)], deadline: std::time::Instant) {
    for (endpoint, session) in stopped {
        if std::time::Instant::now() >= deadline {
            break;
        }
        if let Err(error) = remove_session(endpoint, session) {
            log::warn!("paneflow: stopped session {session} kept its host record at quit: {error}");
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveSession {
    pub(crate) session: SessionId,
    pub(crate) title: String,
    pub(crate) cwd: PathBuf,
}

pub(crate) enum LiveSessionProbe {
    Sessions(Vec<LiveSession>),
    NoHost,
    Unknown(String),
}

fn live_session_here(row: SessionRow) -> Option<LiveSession> {
    let cwd = PathBuf::from(row.folder.here()?);
    let title = row
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| row.agent.clone())
        .unwrap_or_else(|| row.session.to_string());
    Some(LiveSession {
        session: row.session,
        title,
        cwd,
    })
}

pub(crate) fn live_sessions() -> LiveSessionProbe {
    match list_sessions(None) {
        Ok(sessions) => LiveSessionProbe::Sessions(
            sessions
                .into_iter()
                .filter(|row| row.live)
                .filter_map(live_session_here)
                .collect(),
        ),
        Err(HostLinkError::NoHome) => LiveSessionProbe::NoHost,
        Err(HostLinkError::Client(error)) if error.is_endpoint_absent() => LiveSessionProbe::NoHost,
        Err(error) => LiveSessionProbe::Unknown(error.to_string()),
    }
}

pub(crate) fn list_sessions(
    workspace: Option<&WorkspaceId>,
) -> Result<Vec<SessionRow>, HostLinkError> {
    let target = host_endpoint().ok_or(HostLinkError::NoHome)?;
    list_sessions_at(&target.endpoint, workspace)
}

fn list_sessions_at(
    endpoint: &Path,
    workspace: Option<&WorkspaceId>,
) -> Result<Vec<SessionRow>, HostLinkError> {
    crate::work_counters::count(&crate::work_counters::SESSION_LIST_CALLS);
    let listed =
        connect(endpoint)?.call("session.list", serde_json::json!({"workspace": workspace}))?;
    Ok(parse_session_rows(&listed))
}

pub(crate) fn parse_session_rows(listed: &serde_json::Value) -> Vec<SessionRow> {
    listed["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| match serde_json::from_value(row.clone()) {
            Ok(summary) => Some(summary),
            Err(error) => {
                log::warn!(
                    "paneflow: skipping a session record this build cannot read ({}): {error}",
                    row["session"].as_str().unwrap_or("unknown id")
                );
                None
            }
        })
        .collect()
}

pub(crate) fn remove_session(endpoint: &Path, session: &SessionId) -> Result<(), HostClientError> {
    connect(endpoint)?.remove(session)
}

fn workspace_to_assign<'a>(
    current: Option<&WorkspaceId>,
    requested: Option<&'a WorkspaceId>,
) -> Option<&'a WorkspaceId> {
    requested.filter(|requested| current != Some(*requested))
}

pub(crate) fn assign_workspace(sessions: &[SessionId], workspace: &WorkspaceId) {
    let Some(target) = host_endpoint() else {
        return;
    };
    let mut client = match connect(&target.endpoint) {
        Ok(client) => client,
        Err(error) => {
            log::debug!("paneflow: cannot tell the host about moved sessions: {error}");
            return;
        }
    };
    for session in sessions {
        if let Err(error) = client.set_workspace(session, workspace) {
            log::debug!(
                "paneflow: the host kept session {session} in its previous workspace: {error}"
            );
        }
    }
}

#[cfg(all(test, unix))]
#[path = "host_link_resume_tests.rs"]
mod resume_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attach_reassigns_only_a_session_the_host_files_under_another_workspace() {
        let (layout, stale) = (WorkspaceId::new(), WorkspaceId::new());
        assert_eq!(
            workspace_to_assign(Some(&stale), Some(&layout)),
            Some(&layout)
        );
        assert_eq!(workspace_to_assign(None, Some(&layout)), Some(&layout));
        assert_eq!(workspace_to_assign(Some(&layout), Some(&layout)), None);
        assert_eq!(workspace_to_assign(Some(&stale), None), None);
    }

    #[test]
    fn a_program_that_crashed_on_windows_ends_with_the_code_windows_gave_it() {
        let end = |code| {
            HostLinkEnd::from_reconnection(
                SessionReconnection::Exited { code, signal: None },
                SessionGeneration::FIRST,
            )
            .detail
        };
        assert_eq!(end(0xC000_0005), "Session ended (exit 0xC0000005)");
        assert_eq!(end(0xC000_013A), "Session ended (exit 0xC000013A)");
        assert_eq!(end(0xFFFF_FFFF), "Session ended (exit -1)");
        assert_eq!(end(3), "Session ended (exit 3)");
    }

    fn read_of(text: &str, live: bool) -> Result<SessionTextReply, HostClientError> {
        Ok(SessionTextReply {
            text: text.to_owned(),
            live,
            available: true,
            complete: !live,
        })
    }

    #[test]
    fn a_window_waits_for_the_last_lines_the_server_still_records() {
        let late = Err(HostClientError::Rpc {
            code: ERR_DEADLINE,
            message: "still recording".to_owned(),
            data: None,
        });
        let mut answers = vec![late, read_of("cut", true), read_of("whole", false)].into_iter();
        let shown = final_text_from(
            || answers.next().expect("no read after the recorded text"),
            std::time::Duration::from_secs(30),
            &|| false,
        );
        assert_eq!(
            shown.unwrap().map(|shown| shown.text).as_deref(),
            Some("whole")
        );
        assert_eq!(answers.count(), 0);
    }

    #[test]
    fn a_window_closed_while_it_waits_for_the_last_lines_asks_no_more() {
        let mut asked = 0;
        let shown = final_text_from(
            || {
                asked += 1;
                read_of("cut", true)
            },
            std::time::Duration::from_secs(30),
            &|| true,
        );
        assert_eq!(
            shown.unwrap().map(|shown| shown.text).as_deref(),
            Some("cut")
        );
        assert_eq!(asked, 1);
    }

    #[test]
    fn a_program_restarted_before_its_last_lines_are_read_is_looked_at_again() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let session = host
            .create(CreateSession {
                shell: Some(TEST_SHELL.into()),
                cwd: Some(home.path().display().to_string()),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let mut client = connect_to_home(&HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        })
        .map_err(|error| error.to_string())
        .unwrap();
        host.stop(&session, None).unwrap();
        let summary = inspect_optional(&mut client, &session).unwrap().unwrap();
        let end = end_of(&client, &summary);
        assert!(matches!(end.kind, HostLinkEndKind::Exited { .. }));
        host.restart(&session, None).unwrap();
        let while_it_runs = ended_with_final_text(&mut client, &session, end.clone(), &|| false);
        host.stop(&session, None).unwrap();
        let once_it_ended = ended_with_final_text(&mut client, &session, end, &|| false);
        server.stop().unwrap();
        assert!(matches!(while_it_runs, Ok(ResolveOutcome::Starting)));
        assert!(matches!(once_it_ended, Ok(ResolveOutcome::Starting)));
    }

    #[test]
    fn end_states_carry_their_exit_and_restartability() {
        let exited = HostLinkEnd::exited(3, None);
        assert_eq!(exited.exit(), Some((3, None)));
        assert!(exited.restartable());
        assert_eq!(exited.detail, "Session ended (exit 3)");
        assert_eq!(HostLinkEnd::exited(0, None).detail, "Session ended");
        assert_eq!(exited.action_label(), Some("Restart"));
        assert_eq!(
            exited.intent(Some(SessionGeneration::FIRST)),
            SessionIntent::Restart {
                expected: Some(SessionGeneration::FIRST)
            }
        );

        let incompatible = HostLinkEnd::incompatible("source_sha".into());
        assert!(!incompatible.restartable());
        assert_eq!(incompatible.exit(), None);
        assert_eq!(incompatible.action_label(), Some("Retry"));
        assert_eq!(
            incompatible.secondary_action_label(),
            Some("Restart server")
        );
        assert_eq!(incompatible.intent(None), SessionIntent::Reattach);

        let missing = HostLinkEnd::missing();
        assert_eq!(missing.action_label(), Some("New terminal"));
        assert_eq!(missing.intent(None), SessionIntent::Create);
        assert!(!missing.restartable());

        let unverified = HostLinkEnd::from_reconnection(
            SessionReconnection::Unverified {
                reason: "wait failed".into(),
            },
            SessionGeneration::FIRST,
        );
        assert_eq!(unverified.kind, HostLinkEndKind::Unverified);
        assert_eq!(unverified.action_label(), Some("Retry"));
        assert!(!unverified.restartable());
        let starting =
            HostLinkEnd::from_reconnection(SessionReconnection::Starting, SessionGeneration::FIRST);
        assert_eq!(starting.kind, HostLinkEndKind::Starting);
        assert_eq!(starting.intent(None), SessionIntent::Reattach);

        let restarted = HostLinkEnd::from_reconnection(
            SessionReconnection::Live,
            SessionGeneration::FIRST.next(),
        );
        assert!(matches!(
            restarted.kind,
            HostLinkEndKind::Restarted { generation } if generation == SessionGeneration::FIRST.next()
        ));
        assert_eq!(restarted.action_label(), Some("Attach"));
        assert_eq!(restarted.intent(None), SessionIntent::Reattach);

        let lost =
            HostLinkEnd::from_reconnection(SessionReconnection::Lost, SessionGeneration::FIRST);
        assert_eq!(lost.kind, HostLinkEndKind::Lost);
        assert!(!HostLinkState::Ended(lost).accepts_input());
        assert!(HostLinkState::CatchingUp.accepts_input());
        assert!(!HostLinkState::Reconnecting.accepts_input());
        assert!(HostLinkState::Attaching.accepts_input());
    }

    #[test]
    fn a_restored_end_keeps_its_observed_generation_for_explicit_restart() {
        let generation = SessionGeneration::FIRST.next();
        let end = HostLinkEnd::from_reconnection(
            SessionReconnection::Exited {
                code: 0,
                signal: None,
            },
            generation,
        );
        assert_eq!(
            end.intent(None),
            SessionIntent::Restart {
                expected: Some(generation)
            }
        );
        assert_eq!(
            end.intent(Some(SessionGeneration::FIRST)),
            SessionIntent::Restart {
                expected: Some(generation)
            }
        );
        assert_eq!(
            HostLinkEnd::exited(0, None).intent(None),
            SessionIntent::Reattach
        );
    }

    #[test]
    fn a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures() {
        let confirmed = StopAllOutcome {
            stopped: 2,
            shutdown: Some(ShutdownOutcome::Acknowledged),
            ..StopAllOutcome::default()
        };
        assert!(confirmed.confirmed());
        assert!(!confirmed.durability_only());

        let unsaved = StopAllOutcome {
            stopped: 1,
            unsaved: vec![(SessionId::new(), "disk full".into())],
            shutdown: Some(ShutdownOutcome::Acknowledged),
            ..StopAllOutcome::default()
        };
        assert!(!unsaved.confirmed());
        assert!(unsaved.durability_only());
        assert!(unsaved.detail().contains("final state could not be saved"));

        let unresolved = StopAllOutcome {
            unresolved: vec![(SessionId::new(), "wait handle lost".into())],
            unsaved: vec![(SessionId::new(), "disk full".into())],
            shutdown: Some(ShutdownOutcome::Refused("2 unresolved".into())),
            ..StopAllOutcome::default()
        };
        assert!(!unresolved.confirmed());
        assert!(!unresolved.durability_only());
        let message = unresolved.detail();
        assert!(message.contains("could not be confirmed stopped"));
        assert!(message.contains("refused to shut down"));
    }

    #[test]
    fn the_stop_all_summary_counts_sessions_and_leaves_raw_errors_to_the_detail() {
        let session = SessionId::new();
        let reason = "hook seed: the session data directory C:\\x is gone";
        let unsaved_twice = StopAllOutcome {
            stopped: 1,
            unsaved: vec![(session.clone(), reason.into())],
            shutdown: Some(ShutdownOutcome::Unsaved(format!(
                "host error -32035: session {session} generation 4 revision 168 is not durable: {reason}"
            ))),
            ..StopAllOutcome::default()
        };
        assert_eq!(
            unsaved_twice.summary(),
            "Paneflow could not record how 1 session ended."
        );
        let lines = unsaved_twice.detail_lines();
        assert_eq!(lines.len(), 2, "one line per session and one for the host");
        assert!(lines[0].contains(&session.to_string()));
        assert!(lines[0].ends_with(reason));
        assert!(lines[1].contains("-32035"));

        let host_only = StopAllOutcome {
            shutdown: Some(ShutdownOutcome::Unsaved("revision 3 is not durable".into())),
            ..StopAllOutcome::default()
        };
        assert_eq!(
            host_only.summary(),
            "Paneflow could not record how your sessions ended."
        );

        let everything = StopAllOutcome {
            unresolved: vec![
                (SessionId::new(), "wait handle lost".into()),
                (SessionId::new(), "wait handle lost".into()),
            ],
            unsaved: vec![(SessionId::new(), "disk full".into())],
            shutdown: Some(ShutdownOutcome::Refused("2 unresolved".into())),
            ..StopAllOutcome::default()
        };
        assert_eq!(
            everything.summary(),
            "2 sessions could not be confirmed stopped. \
             Paneflow could not record how 1 session ended. \
             The session host did not shut down."
        );
    }

    #[test]
    fn an_unreadable_record_is_skipped_and_the_rest_of_the_listing_survives() {
        let good = serde_json::json!({
            "session": SessionId::new(),
            "generation": 1,
            "cwd": "/repo",
            "shell": "/bin/zsh",
            "lifecycle": {"state": "running"},
            "reconnection": {"state": "live"},
            "live": true,
            "owned": true,
            "updated_at_ms": 2,
        });
        let mut broken = good.clone();
        broken["lifecycle"] = serde_json::json!({"state": "teleported"});
        let listed = serde_json::json!({"sessions": [broken, good]});
        let rows = parse_session_rows(&listed);
        assert_eq!(rows.len(), 1, "one unreadable record never hides the rest");
        assert_eq!(rows[0].folder.here(), Some("/repo"));
        assert!(parse_session_rows(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn create_requests_carry_the_desktop_launch_parameters() {
        let session = SessionId::new();
        let workspace = WorkspaceId::new();
        let mut env = std::collections::HashMap::new();
        env.insert("PANEFLOW_SURFACE_ID".to_string(), "42".to_string());
        let request = AttachRequest {
            intent: SessionIntent::Create,
            session: session.clone(),
            workspace: Some(workspace.clone()),
            params: SpawnParams {
                shell: "/bin/zsh".to_string(),
                shell_quoting: super::super::types::ShellQuoting::default_for_platform(),
                extra_args: vec!["-l".to_string()],
                env,
                cwd: PathBuf::from("/tmp"),
                cols: 132,
                rows: 43,
                profile: paneflow_config::schema::TerminalSurfaceProfile::Agent,
            },
            appearance: crate::terminal::ghostty_session::current_host_appearance(),
            cell: Some(CellSize {
                width: 9,
                height: 19,
            }),
            resume: None,
            surface: None,
            beside: None,
        };
        let created = create_request(&request);
        assert_eq!(created.session, Some(session));
        assert_eq!(created.workspace, Some(workspace));
        assert_eq!(
            created.profile,
            paneflow_config::schema::TerminalSurfaceProfile::Agent
        );
        assert_eq!(created.shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(created.args, vec!["-l".to_string()]);
        assert_eq!(
            created.env.get("PANEFLOW_SURFACE_ID").map(String::as_str),
            Some("42")
        );
        assert_eq!((created.cols, created.rows), (Some(132), Some(43)));
        assert_eq!(created.cwd.as_deref(), Some("/tmp"));
        let appearance = created.appearance.expect("the theme reaches the host");
        assert_eq!(appearance.palette.len(), 256);
        assert_eq!(appearance, request.appearance);
        assert_eq!(
            created.cell,
            Some(CellSize {
                width: 9,
                height: 19,
            })
        );
    }
    #[test]
    fn restoration_and_stale_restart_do_not_launch_through_host_ipc() {
        use std::sync::Arc;
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let failed = SessionId::new();
        assert!(
            host.create(CreateSession {
                session: Some(failed.clone()),
                shell: Some(home.path().join("missing-shell").display().to_string()),
                ..CreateSession::default()
            })
            .is_err()
        );
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        for (session, intent) in [
            (SessionId::new(), SessionIntent::Reattach),
            (failed.clone(), SessionIntent::Reattach),
            (failed.clone(), SessionIntent::Restart { expected: None }),
            (
                failed.clone(),
                SessionIntent::Restart {
                    expected: Some(SessionGeneration::FIRST.next()),
                },
            ),
        ] {
            let outcome = resolve_at(
                AttachRequest {
                    intent,
                    session,
                    workspace: None,
                    params: SpawnParams {
                        shell: "missing-shell".into(),
                        shell_quoting: super::super::types::ShellQuoting::default_for_platform(),
                        extra_args: Vec::new(),
                        env: Default::default(),
                        cwd: home.path().to_path_buf(),
                        cols: 80,
                        rows: 24,
                        profile: paneflow_config::schema::TerminalSurfaceProfile::Normal,
                    },
                    appearance: crate::terminal::ghostty_session::current_host_appearance(),
                    cell: None,
                    resume: None,
                    surface: None,
                    beside: None,
                },
                target.clone(),
            )
            .unwrap();
            assert!(matches!(outcome, ResolveOutcome::Ended(..)));
            assert_eq!(host.list(None).len(), 1);
            assert_eq!(
                host.inspect(&failed).unwrap().manifest.generation,
                SessionGeneration::FIRST
            );
        }
        server.stop().unwrap();
    }

    #[test]
    fn every_retained_end_state_restores_without_creating_a_process() {
        use paneflow_host::manifest::{SessionLifecycle, write_manifest};
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let failed = SessionId::new();
        assert!(
            host.create(CreateSession {
                session: Some(failed.clone()),
                shell: Some(home.path().join("absent").display().to_string()),
                ..CreateSession::default()
            })
            .is_err()
        );
        let template = host.inspect(&failed).unwrap().manifest;
        drop(host);
        let mut records = vec![failed];
        for lifecycle in [
            SessionLifecycle::Exited {
                code: 7,
                signal: None,
            },
            SessionLifecycle::Lost,
            SessionLifecycle::Running,
            SessionLifecycle::Unverified {
                reason: "observation failed".into(),
            },
        ] {
            let mut manifest = template.clone();
            manifest.session = SessionId::new();
            manifest.lifecycle = lifecycle;
            manifest.host_instance = HostInstanceToken::new();
            records.push(manifest.session.clone());
            write_manifest(home.path(), &manifest).unwrap();
        }
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        for session in &records {
            for _ in 0..2 {
                let result = resolve_at(
                    AttachRequest {
                        intent: SessionIntent::Reattach,
                        session: session.clone(),
                        workspace: None,
                        params: SpawnParams {
                            shell: "must-not-launch".into(),
                            shell_quoting: super::super::types::ShellQuoting::default_for_platform(
                            ),
                            extra_args: Vec::new(),
                            env: Default::default(),
                            cwd: home.path().into(),
                            cols: 80,
                            rows: 24,
                            profile: paneflow_config::schema::TerminalSurfaceProfile::Normal,
                        },
                        appearance: crate::terminal::ghostty_session::current_host_appearance(),
                        cell: None,
                        resume: None,
                        surface: None,
                        beside: None,
                    },
                    HostEndpoint {
                        home: home.path().into(),
                        endpoint: endpoint.clone(),
                    },
                )
                .unwrap();
                assert!(matches!(result, ResolveOutcome::Ended(..)));
                assert_eq!(
                    host.inspect(session).unwrap().manifest.generation,
                    SessionGeneration::FIRST
                );
                assert_eq!(host.list(None).len(), records.len());
                assert_eq!(host.live_sessions().len(), 0);
            }
        }
        server.stop().unwrap();
    }

    #[test]
    fn a_confirmed_stop_everything_removes_the_records_it_stopped() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        assert!(
            host.create(CreateSession {
                session: Some(SessionId::new()),
                shell: Some(home.path().join("absent").display().to_string()),
                ..CreateSession::default()
            })
            .is_err()
        );
        assert_eq!(host.list(None).len(), 1);
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();

        let outcome = stop_sessions_and_shutdown(Vec::new(), Some(endpoint.clone()), |_| {});

        assert!(outcome.confirmed(), "{}", outcome.detail());
        assert_eq!(outcome.stopped, 1);
        assert!(host.list(None).is_empty());
        server.stop().unwrap();
        drop(host);
        let reopened = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                owner_lock_wait: std::time::Duration::from_secs(30),
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        assert!(reopened.list(None).is_empty(), "no record survives on disk");
    }

    #[test]
    fn a_pane_opened_while_the_server_stops_joins_the_next_server() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let serve = || {
            let host = paneflow_host::SessionHost::open(
                home.path(),
                &endpoint,
                paneflow_host::HostTimings {
                    owner_lock_wait: std::time::Duration::from_secs(30),
                    ..paneflow_host::HostTimings::default()
                },
            )
            .unwrap();
            let server =
                paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                    .unwrap();
            (host, server)
        };
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint: endpoint.clone(),
        };
        let mut serving = Some(serve());
        let connected = connect_or(&target, || panic!("a server runs")).unwrap();
        let (host, _) = serving.as_ref().unwrap();
        assert_eq!(connected.identity().host_instance, *host.instance());
        host.request_shutdown(true).unwrap();
        drop(connected);

        let joined = connect_or(&target, || {
            let (host, server) = serving.take().unwrap();
            server.stop().unwrap();
            host.retire();
            drop(host);
            serving = Some(serve());
            Ok(())
        })
        .unwrap();

        let (host, server) = serving.unwrap();
        assert!(!host.is_shutting_down(), "the pane joined the stopping one");
        assert_eq!(joined.identity().host_instance, *host.instance());
        server.stop().unwrap();
    }

    #[test]
    fn an_app_that_is_quitting_never_starts_a_server_for_a_pane() {
        let home = tempfile::tempdir().unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint: paneflow_host::endpoint::host_endpoint_path(home.path()),
        };
        let started = std::cell::Cell::new(false);
        let connect_now = || {
            connect_or(&target, || {
                started.set(true);
                Ok(())
            })
        };
        let quitting = StoppingEverything::begin();
        assert!(connect_now().is_err());
        assert!(!started.get(), "the quitting app started a server");
        drop(quitting);
        assert!(connect_now().is_err());
        assert!(started.get(), "an app that stays starts its server");
    }

    #[test]
    fn stop_everything_outlasts_panes_slower_to_end_than_a_single_stop_waits() {
        const NO_STOP_ENDS_THIS_FAST: std::time::Duration = std::time::Duration::from_millis(1);
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                stop_action_budget: NO_STOP_ENDS_THIS_FAST,
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        for _ in 0..2 {
            host.create(CreateSession {
                shell: Some(TEST_SHELL.into()),
                cwd: Some(home.path().display().to_string()),
                ..CreateSession::default()
            })
            .unwrap();
        }
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();

        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let steps = std::sync::Arc::clone(&shown);
        let outcome = stop_sessions_and_shutdown(Vec::new(), Some(endpoint.clone()), move |step| {
            steps.lock().unwrap().push(step);
        });
        let left = host.list(None);
        if !outcome.confirmed() {
            let _ = host.request_shutdown(true);
        }
        let _ = server.stop();

        assert!(outcome.confirmed(), "{}", outcome.detail());
        assert_eq!(outcome.stopped, 2);
        assert_eq!(outcome.shutdown, Some(ShutdownOutcome::Acknowledged));
        assert!(left.is_empty(), "{left:?}");
        let shown = shown.lock().unwrap();
        assert_eq!(shown[0], "Waiting for 2 sessions to end.");
        assert!(
            shown.contains(&"Waiting for 1 session to end.".to_string()),
            "{shown:?}"
        );
    }

    #[test]
    fn each_session_list_call_counts_exactly_once() {
        use crate::work_counters::{SESSION_LIST_CALLS, counted_on_this_thread};
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let before = counted_on_this_thread(&SESSION_LIST_CALLS);
        assert!(list_sessions_at(&endpoint, None).unwrap().is_empty());
        assert_eq!(counted_on_this_thread(&SESSION_LIST_CALLS) - before, 1);
        list_sessions_at(&endpoint, None).unwrap();
        assert_eq!(counted_on_this_thread(&SESSION_LIST_CALLS) - before, 2);
        server.stop().unwrap();
    }

    #[cfg(windows)]
    const TEST_SHELL: &str = "cmd.exe";
    #[cfg(unix)]
    const TEST_SHELL: &str = "/bin/sh";

    fn shell_request(intent: SessionIntent, session: SessionId) -> AttachRequest {
        AttachRequest {
            intent,
            session,
            workspace: None,
            params: SpawnParams {
                shell: TEST_SHELL.into(),
                shell_quoting: super::super::types::ShellQuoting::default_for_platform(),
                extra_args: Vec::new(),
                env: Default::default(),
                cwd: std::env::temp_dir(),
                cols: 80,
                rows: 24,
                profile: paneflow_config::schema::TerminalSurfaceProfile::Normal,
            },
            appearance: crate::terminal::ghostty_session::current_host_appearance(),
            cell: None,
            resume: None,
            surface: None,
            beside: None,
        }
    }

    #[test]
    fn a_pane_beside_another_host_starts_in_the_folder_announced_there_when_it_exists_here() {
        use paneflow_host::manifest::{SessionManifest, write_manifest};
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let open = || {
            paneflow_host::SessionHost::open(
                home.path(),
                &endpoint,
                paneflow_host::HostTimings::default(),
            )
            .unwrap()
        };
        let host = open();
        let failed = SessionId::new();
        assert!(
            host.create(CreateSession {
                session: Some(failed.clone()),
                shell: Some(home.path().join("absent").display().to_string()),
                ..CreateSession::default()
            })
            .is_err()
        );
        let template = serde_json::to_value(host.inspect(&failed).unwrap().manifest).unwrap();
        drop(host);
        let both = tempfile::tempdir().unwrap();
        let both = both.path().display().to_string();
        let usual = std::env::temp_dir().display().to_string();
        let absent = home.path().join("absent").display().to_string();
        let share = if cfg!(windows) {
            r"\\192.0.2.1\share"
        } else {
            "/net/192.0.2.1"
        };
        let cases = [
            (Some(both.as_str()), &both),
            (Some(absent.as_str()), &usual),
            (Some(share), &usual),
            (Some("//192.0.2.1/share"), &usual),
            (None, &usual),
        ]
        .map(|(announced, expected)| {
            let source = SessionId::new();
            let mut manifest = template.clone();
            manifest["session"] = serde_json::json!(source);
            manifest["launch"]["host"] = "lab".into();
            manifest["folder_there"] = announced.into();
            let manifest: SessionManifest = serde_json::from_value(manifest).unwrap();
            write_manifest(home.path(), &manifest).unwrap();
            (source, announced, expected)
        });
        let host = open();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        for (source, announced, expected) in cases {
            let session = SessionId::new();
            let outcome = resolve_at(
                AttachRequest {
                    beside: Some(source),
                    ..shell_request(SessionIntent::Create, session.clone())
                },
                HostEndpoint {
                    home: home.path().into(),
                    endpoint: endpoint.clone(),
                },
            )
            .unwrap();
            assert!(matches!(outcome, ResolveOutcome::Attached(..)));
            let folder = host.inspect(&session).unwrap().manifest.folder_here();
            assert_eq!(
                std::fs::canonicalize(folder).unwrap(),
                std::fs::canonicalize(expected).unwrap(),
                "{announced:?}"
            );
            drop(outcome);
            host.stop(&session, None).unwrap();
        }
        server.stop().unwrap();
    }

    #[test]
    fn a_pane_whose_program_outlasts_the_answer_waits_for_it_then_attaches() {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                launch_response_budget: std::time::Duration::ZERO,
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        let session = SessionId::new();
        let gate = home.path().join("slow-program");
        let until = |what: &str, reached: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + PATIENCE;
            while !reached() {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let live = || host.inspect(&session).is_ok_and(|known| known.live);
        let held = |intent| {
            let mut request = shell_request(intent, session.clone());
            request.params.env.insert(
                "PANEFLOW_TEST_CHILD_START_GATE".into(),
                gate.display().to_string(),
            );
            let waits = matches!(
                resolve_at(request, target.clone()),
                Ok(ResolveOutcome::Starting)
            );
            until("the program is never held", &|| gate.exists());
            std::fs::remove_file(&gate).unwrap();
            until("the program never starts", &live);
            waits
        };
        assert!(held(SessionIntent::Create), "a new pane waits");
        host.stop(&session, None).unwrap();
        let expected = Some(SessionGeneration::FIRST);
        assert!(
            held(SessionIntent::Restart { expected }),
            "a restarted pane waits"
        );
        let request = shell_request(SessionIntent::Reattach, session.clone());
        assert!(matches!(
            resolve_at(request, target),
            Ok(ResolveOutcome::Attached(..))
        ));
        assert_eq!(host.list(None).len(), 1);
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_replayed_create_attaches_to_the_session_its_first_attempt_already_launched() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        let session = SessionId::new();
        let request = shell_request(SessionIntent::Create, session.clone());
        let Ok(ResolveOutcome::Attached(first, _)) = resolve_at(request.clone(), target.clone())
        else {
            panic!("the first create launches and attaches");
        };
        let Ok(ResolveOutcome::Attached(replayed, _)) = resolve_at(request, target) else {
            panic!("the replayed create attaches instead of reporting the session");
        };
        assert_eq!(replayed.attachment.session, session);
        assert_eq!(replayed.attachment.generation, first.attachment.generation);
        assert_eq!(replayed.pid, first.pid, "no second process was launched");
        assert_eq!(host.list(None).len(), 1);
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    fn busy() -> Result<ResolveOutcome, HostLinkError> {
        Err(HostLinkError::Client(HostClientError::Rpc {
            code: paneflow_host::protocol::ERR_BUSY,
            message: "the host is at capacity".into(),
            data: None,
        }))
    }

    fn failed_launch() -> Result<ResolveOutcome, HostLinkError> {
        Ok(ResolveOutcome::Ended(
            HostLinkEnd::from_reconnection(
                SessionReconnection::Failed {
                    reason: "fixture".into(),
                },
                SessionGeneration::FIRST,
            ),
            None,
        ))
    }

    #[test]
    fn a_transient_retry_delay_is_drawn_deterministically_between_half_and_full_backoff() {
        use std::time::Duration;
        let sessions: Vec<SessionId> = (0..24).map(|_| SessionId::new()).collect();
        for attempt in 0..12u32 {
            let ceiling = (Duration::from_millis(250) * 2u32.pow(attempt.min(10)))
                .min(Duration::from_secs(4));
            for session in &sessions {
                let delay = transient_retry_delay(session, attempt);
                assert!(
                    delay >= ceiling / 2 && delay <= ceiling,
                    "attempt {attempt}: {delay:?} outside [{:?}, {ceiling:?}]",
                    ceiling / 2
                );
                assert_eq!(delay, transient_retry_delay(session, attempt));
            }
        }
        let saturated = transient_retry_delay(&sessions[0], u32::MAX);
        assert!(saturated >= Duration::from_secs(2) && saturated <= Duration::from_secs(4));
        let spread: std::collections::BTreeSet<_> = sessions
            .iter()
            .map(|session| transient_retry_delay(session, 3))
            .collect();
        assert!(spread.len() > 1, "sessions are jittered apart: {spread:?}");
    }

    #[test]
    fn a_transient_wait_stays_quiet_for_one_second_then_announces_until_the_sixty_second_budget() {
        use std::time::Duration;
        let mut retry = TransientRetry::new(SessionId::new());
        let first = std::time::Instant::now();
        let mut now = first;
        let mut pauses = 0;
        while let Some(pause) = retry.next_pause(now) {
            pauses += 1;
            let elapsed = now - first;
            let woken = elapsed + pause.quiet + pause.visible;
            assert!(elapsed < TRANSIENT_RETRY_BUDGET);
            if woken < TRANSIENT_QUIET_PERIOD {
                assert!(!pause.announce, "still Attaching at {woken:?}");
                assert!(pause.visible.is_zero());
            } else {
                assert!(pause.announce, "Reconnecting once {woken:?} have passed");
                assert_eq!(
                    elapsed + pause.quiet,
                    elapsed.max(TRANSIENT_QUIET_PERIOD),
                    "the announcement lands on the one second mark"
                );
            }
            now += pause.quiet + pause.visible + Duration::from_millis(30);
        }
        assert!(now - first >= TRANSIENT_RETRY_BUDGET);
        assert!(
            now - first < TRANSIENT_RETRY_BUDGET + Duration::from_secs(5),
            "the budget is not overshot by more than one capped delay"
        );
        assert!(pauses > 10, "{pauses}");
        assert_eq!(retry.next_pause(now), None);
    }

    #[test]
    fn waiting_for_a_link_leaves_the_whole_budget_to_the_server_that_comes_back() {
        let start = std::time::Instant::now();
        let mut retry = TransientRetry::new(SessionId::new());
        for second in [0, 30, 59, 61] {
            let now = start + std::time::Duration::from_secs(second);
            assert!(retry.next_pause_of_a_link_that_reconnects(now).is_some());
        }
        let back = start + std::time::Duration::from_secs(130);
        assert!(retry.next_pause(back).is_some());
        assert_eq!(retry.next_pause(back + TRANSIENT_RETRY_BUDGET), None);
    }

    #[test]
    fn a_closed_pane_starts_no_server_and_creates_or_restarts_no_program() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint: endpoint.clone(),
        };
        let closed = |intent, session: &SessionId| {
            let request = shell_request(intent, session.clone());
            let server = ResolveServer::StartIfNeeded;
            resolve_unless(request, target.clone(), server, &|| true).err()
        };
        let abandoned = |refused: &Option<HostLinkError>| {
            matches!(
                refused,
                Some(HostLinkError::Stream(StreamOpenError::Abandoned))
            )
        };
        let session = SessionId::new();
        let without_a_server = closed(SessionIntent::Create, &session);
        assert!(abandoned(&without_a_server), "{without_a_server:?}");

        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let created = closed(SessionIntent::Create, &session);
        assert_eq!(host.list(None).len(), 0, "{created:?}");
        assert!(abandoned(&created), "{created:?}");

        let request = shell_request(SessionIntent::Create, session.clone());
        assert!(resolve_at(request, target.clone()).is_ok());
        host.stop(&session, None).unwrap();
        let expected = Some(SessionGeneration::FIRST);
        let restarted = closed(SessionIntent::Restart { expected }, &session);
        let known = host.inspect(&session).unwrap();
        assert!(!known.live, "{restarted:?}");
        assert_eq!(known.manifest.generation, SessionGeneration::FIRST);
        assert!(abandoned(&restarted), "{restarted:?}");
        crate::control_link::forget(&endpoint);
        server.stop().unwrap();
    }

    #[test]
    fn a_pane_waits_past_the_budget_only_while_its_link_reconnects() {
        let start = std::time::Instant::now();
        let later = start + 10 * TRANSIENT_RETRY_BUDGET;
        let mut retry = TransientRetry::new(SessionId::new());
        for now in [start, later] {
            let pause = retry.next_pause_of_a_link_that_reconnects(now).unwrap();
            assert!(pause.announce && pause.quiet.is_zero() && !pause.visible.is_zero());
            assert_eq!(pause.shown, HostLinkState::Reconnecting);
        }
        let mut retry = TransientRetry::new(SessionId::new());
        assert!(retry.next_pause(start).is_some());
        assert_eq!(retry.next_pause(later), None);
    }

    #[test]
    fn only_lost_connections_capacity_refusals_undecided_callers_and_pending_launches_are_transient()
     {
        let unverified = |data: serde_json::Value| {
            Err(HostLinkError::Client(HostClientError::Rpc {
                code: paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
                message: "fixture".into(),
                data: Some(data),
            }))
        };
        assert!(is_transient(&unverified(serde_json::json!({
            "reason": "unverified_caller", "placed_again_on_the_next_call": true
        }))));
        assert!(!is_transient(&unverified(
            serde_json::json!({"reason": "unverified_caller"})
        )));
        let stream = |error| Err(HostLinkError::Stream(error));
        use paneflow_host::data_stream::{Reject, StreamOpenError};
        assert!(!is_transient(&stream(StreamOpenError::Rejected(
            Reject::Unknown
        ))));
        assert!(!is_transient(&stream(StreamOpenError::Refused(
            "fixture".into()
        ))));
        assert!(is_transient(&stream(StreamOpenError::Rejected(
            Reject::Undecided
        ))));
        assert!(is_transient(&stream(StreamOpenError::Undecided(
            "fixture".into()
        ))));
        assert!(is_transient(&busy()));
        assert!(is_transient(&Ok(ResolveOutcome::Starting)));
        for lost in [
            stream(StreamOpenError::Disconnected("fixture".into())),
            stream(StreamOpenError::Closed(None)),
            stream(StreamOpenError::Closed(Some((
                1001,
                "server stopped".into(),
            )))),
            Err(HostLinkError::Client(HostClientError::Io(
                std::io::ErrorKind::ConnectionReset.into(),
            ))),
            Err(HostLinkError::Client(HostClientError::Rpc {
                code: paneflow_host::protocol::ERR_SHUTTING_DOWN,
                message: "fixture".into(),
                data: None,
            })),
        ] {
            assert!(is_transient(&lost));
        }
        assert!(!is_transient(&stream(StreamOpenError::Closed(Some((
            1011,
            "data provider failed".into()
        ))))));
        assert!(!is_transient(&Err(HostLinkError::Client(
            HostClientError::Protocol("fixture".into())
        ))));
        assert!(!is_transient(&failed_launch()));
        for error in [
            HostLinkError::NoHome,
            HostLinkError::Client(HostClientError::Incompatible("fixture".into())),
            HostLinkError::Client(HostClientError::Unreachable {
                endpoint: "fixture".into(),
                source: std::io::Error::from(std::io::ErrorKind::ConnectionRefused),
            }),
            HostLinkError::Client(HostClientError::Rpc {
                code: paneflow_host::protocol::ERR_CHECKPOINT_TOO_LARGE,
                message: "fixture".into(),
                data: None,
            }),
        ] {
            assert!(!is_transient(&Err(error)));
        }
    }

    #[test]
    fn a_transient_resolution_retries_with_the_same_request_until_it_settles() {
        let mut script = vec![busy(), Ok(ResolveOutcome::Starting), failed_launch()].into_iter();
        let mut attempts = 0;
        let mut pauses = Vec::new();
        let settled = smol::block_on(resolve_until_settled(
            SessionId::new(),
            async |_| {
                attempts += 1;
                script.next().unwrap_or_else(busy)
            },
            async |pause| {
                pauses.push(pause);
                true
            },
        ));
        assert!(matches!(
            settled,
            Some(Ok(ResolveOutcome::Ended(
                HostLinkEnd {
                    kind: HostLinkEndKind::Failed,
                    ..
                },
                _
            )))
        ));
        assert_eq!((attempts, pauses.len()), (3, 2));
        assert!(pauses.iter().all(|pause| !pause.announce));
    }

    #[test]
    fn a_settled_or_permanent_resolution_never_retries_and_a_canceled_wait_stops_calling_the_host()
    {
        for permanent in [
            Err(HostLinkError::Client(HostClientError::Incompatible(
                "fixture".into(),
            ))),
            failed_launch(),
        ] {
            let mut first = Some(permanent);
            let mut attempts = 0;
            let settled = smol::block_on(resolve_until_settled(
                SessionId::new(),
                async |_| {
                    attempts += 1;
                    first.take().unwrap_or_else(busy)
                },
                async |_| panic!("a permanent outcome never waits"),
            ));
            assert!(settled.is_some_and(|resolved| !is_transient(&resolved)));
            assert_eq!(attempts, 1);
        }
        let mut attempts = 0;
        let canceled = smol::block_on(resolve_until_settled(
            SessionId::new(),
            async |_| {
                attempts += 1;
                busy()
            },
            async |_| false,
        ));
        assert!(canceled.is_none());
        assert_eq!(attempts, 1, "no host call follows a canceled wait");
    }

    #[test]
    fn a_resolve_refused_by_full_checkpoint_staging_retries_until_it_attaches() {
        use std::sync::Arc;
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                checkpoint_admission_deadline: std::time::Duration::from_millis(50),
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        let session = host
            .create(CreateSession {
                shell: Some(TEST_SHELL.into()),
                cwd: Some(std::env::temp_dir().display().to_string()),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        let held = [
            host.checkpoint(&session, None).unwrap(),
            host.checkpoint(&session, None).unwrap(),
        ];
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let watched = Arc::clone(&host);
        let release = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while watched.resource_report().checkpoints.refused == 0
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(held);
        });
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        let request = shell_request(SessionIntent::Reattach, session.clone());
        let mut refusals = 0;
        let settled = smol::block_on(resolve_until_settled(
            session.clone(),
            async |_| {
                let resolved = resolve_at(request.clone(), target.clone());
                if is_transient(&resolved) {
                    refusals += 1;
                }
                resolved
            },
            async |pause| {
                std::thread::sleep(pause.quiet + pause.visible);
                true
            },
        ));
        release.join().unwrap();
        let Some(Ok(ResolveOutcome::Attached(hosted, _))) = settled else {
            panic!("the resolve attaches once a staging slot frees");
        };
        assert!(refusals >= 1, "the first attach met a full staging");
        assert_eq!(hosted.attachment.session, session);
        assert_eq!(host.list(None).len(), 1, "no second session was created");
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn restore_recovery_restarts_lost_and_replaced_ends_and_recreates_missing_ones() {
        let generation = SessionGeneration::FIRST.next();
        for reconnection in [
            SessionReconnection::Lost,
            SessionReconnection::HostReplaced {
                previous_owner: HostInstanceToken::new(),
                current_owner: HostInstanceToken::new(),
            },
        ] {
            let end = HostLinkEnd::from_reconnection(reconnection, generation);
            assert_eq!(
                end.restore_recovery(None),
                Some((
                    SessionIntent::Restart {
                        expected: Some(generation)
                    },
                    false
                )),
                "{:?} restarts the observed generation under the same id",
                end.kind
            );
        }
        assert_eq!(
            HostLinkEnd::missing().restore_recovery(None),
            Some((SessionIntent::Create, true))
        );
        let unobserved = HostLinkEnd {
            kind: HostLinkEndKind::Lost,
            detail: String::new(),
            observed_generation: None,
            resume_candidate: None,
        };
        assert_eq!(unobserved.restore_recovery(None), None);
        for (code, signal) in [
            (0xC000_013A, None),
            (1, None),
            (-1, None),
            (0, Some("SIGHUP".to_string())),
        ] {
            let end = HostLinkEnd::from_reconnection(
                SessionReconnection::Exited { code, signal },
                generation,
            );
            assert_eq!(
                end.restore_recovery(None),
                Some((
                    SessionIntent::Restart {
                        expected: Some(generation)
                    },
                    false
                )),
                "a shell ended by a shutdown or a stopped host ({:?}) restarts",
                end.kind
            );
        }
        for end in [
            HostLinkEnd::exited(0, None),
            HostLinkEnd::from_reconnection(
                SessionReconnection::Exited {
                    code: 0,
                    signal: None,
                },
                generation,
            ),
            HostLinkEnd::from_reconnection(
                SessionReconnection::Failed {
                    reason: "spawn failed".into(),
                },
                generation,
            ),
            HostLinkEnd::starting(),
            HostLinkEnd::unverified("wait failed".into()),
            HostLinkEnd::incompatible("protocol".into()),
            HostLinkEnd::attach_refused("too large".into()),
            HostLinkEnd::from_reconnection(SessionReconnection::Live, generation),
        ] {
            assert_eq!(
                end.restore_recovery(Some(generation)),
                None,
                "{:?} keeps its button",
                end.kind
            );
        }
    }

    #[test]
    fn a_restored_pane_recovers_once_into_a_live_shell_without_replaying_its_launch() {
        use paneflow_host::manifest::{SessionLifecycle, write_manifest};
        use std::sync::Arc;
        let home = tempfile::tempdir().unwrap();
        let workdir = tempfile::tempdir().unwrap();
        let removed = workdir.path().join("removed");
        std::fs::create_dir(&removed).unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let recorded = host
            .create(CreateSession {
                shell: Some(TEST_SHELL.into()),
                cwd: Some(workdir.path().display().to_string()),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session;
        host.stop(&recorded, None).unwrap();
        let template = host.inspect(&recorded).unwrap().manifest;
        host.remove(&recorded).unwrap();
        drop(host);
        let mut restored = Vec::new();
        for (lifecycle, cwd) in [
            (SessionLifecycle::Running, workdir.path().to_path_buf()),
            (SessionLifecycle::Lost, removed.clone()),
            (
                SessionLifecycle::Exited {
                    code: 0xC000_013A,
                    signal: None,
                },
                workdir.path().to_path_buf(),
            ),
            (
                SessionLifecycle::Exited {
                    code: 1,
                    signal: None,
                },
                workdir.path().to_path_buf(),
            ),
        ] {
            let mut manifest = template.clone();
            manifest.session = SessionId::new();
            manifest.lifecycle = lifecycle;
            manifest.process = None;
            manifest.cwd = cwd.display().to_string();
            manifest.current_cwd = None;
            manifest.launch.shell = TEST_SHELL.into();
            manifest.launch.args = vec!["-recorded-command".into()];
            manifest.host_instance = HostInstanceToken::new();
            write_manifest(home.path(), &manifest).unwrap();
            restored.push(manifest.session.clone());
        }
        std::fs::remove_dir(&removed).unwrap();
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        for session in &restored {
            let Ok(ResolveOutcome::Ended(end, _)) = resolve_at(
                shell_request(SessionIntent::Reattach, session.clone()),
                target.clone(),
            ) else {
                panic!("a restored record of a dead host ends the pane");
            };
            assert!(
                matches!(
                    end.kind,
                    HostLinkEndKind::Lost
                        | HostLinkEndKind::HostReplaced
                        | HostLinkEndKind::Exited { .. }
                ),
                "{:?}",
                end.kind
            );
            let Some((intent, false)) = end.restore_recovery(None) else {
                panic!("{:?} is recovered under the same id", end.kind);
            };
            let racing: Vec<_> = (0..2)
                .map(|_| {
                    let request = shell_request(intent, session.clone());
                    let target = target.clone();
                    let session = session.clone();
                    std::thread::spawn(move || {
                        smol::block_on(resolve_until_settled(
                            session,
                            async |_| resolve_at(request.clone(), target.clone()),
                            async |_| {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                                true
                            },
                        ))
                    })
                })
                .collect();
            for race in racing {
                let settled = race.join().unwrap();
                let Some(Ok(ResolveOutcome::Attached(hosted, _))) = settled else {
                    let seen = match &settled {
                        Some(Ok(ResolveOutcome::Ended(end, _))) => format!("ended {:?}", end.kind),
                        Some(Ok(ResolveOutcome::Starting)) => "starting".to_string(),
                        Some(Ok(ResolveOutcome::ShowsAnother(shown))) => format!("shows {shown}"),
                        Some(Err(error)) => format!("error {error}"),
                        Some(Ok(ResolveOutcome::Attached(..))) | None => "canceled".to_string(),
                    };
                    panic!("both concurrent restarts attach to the committed generation: {seen}");
                };
                assert_eq!(hosted.attachment.session, *session);
                assert_eq!(
                    hosted.attachment.generation,
                    SessionGeneration::FIRST.next()
                );
            }
            let manifest = host.inspect(session).unwrap().manifest;
            assert_eq!(manifest.generation, SessionGeneration::FIRST.next());
            assert!(
                manifest.launch.args.is_empty(),
                "the recorded command is not replayed"
            );
        }
        let lost_cwd = host.inspect(&restored[1]).unwrap().manifest.cwd;
        assert_ne!(
            std::path::Path::new(&lost_cwd),
            removed.as_path(),
            "a removed cwd falls back to the home directory"
        );

        let unknown = SessionId::new();
        let Ok(ResolveOutcome::Ended(end, _)) = resolve_at(
            shell_request(SessionIntent::Reattach, unknown.clone()),
            target.clone(),
        ) else {
            panic!("an unknown id ends the pane as missing");
        };
        assert_eq!(end.kind, HostLinkEndKind::Missing);
        let Some((SessionIntent::Create, true)) = end.restore_recovery(None) else {
            panic!("a missing pane is recreated under a fresh identity");
        };
        let fresh = SessionId::new();
        let Ok(ResolveOutcome::Attached(hosted, _)) =
            resolve_at(shell_request(SessionIntent::Create, fresh.clone()), target)
        else {
            panic!("the fresh shell attaches");
        };
        assert_eq!(hosted.attachment.session, fresh);
        assert!(matches!(
            host.inspect(&unknown),
            Err(paneflow_host::HostError::SessionNotFound(_))
        ));
        for session in restored.iter().chain([&fresh]) {
            host.stop(session, None).unwrap();
        }
        assert!(host.live_sessions().is_empty());
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_quit_cut_between_the_stops_and_the_unbind_restores_a_fresh_shell_per_pane() {
        use paneflow_host::{HostClient, protocol::ClientHello};
        use std::sync::Arc;
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            serde_json::to_vec(
                &serde_json::json!({"default_shell": TEST_SHELL, "shell_integration": false}),
            )
            .unwrap(),
        )
        .unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                follow_keepalive: std::time::Duration::from_millis(50),
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        let worker =
            paneflow_serve::open_with(&host, paneflow_serve::Launching::default()).unwrap();
        host.serve_worker_lane(worker.control_lane());
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let mut control =
            HostClient::connect(&endpoint, &ClientHello::control("quit-cut-test")).unwrap();
        let cwd = tempfile::tempdir().unwrap();
        control
            .call(
                "workspace.up",
                serde_json::json!({"panes": [{"cwd": cwd.path()}, {"cwd": cwd.path()}]}),
            )
            .expect("the worker starts two terminals");
        let view = control.call("layout.view", serde_json::json!({})).unwrap();
        let state: paneflow_layout::State =
            serde_json::from_value(view["view"]["state"].clone()).unwrap();
        let bound = |state: &paneflow_layout::State| -> Vec<SessionId> {
            state
                .workspaces
                .iter()
                .flat_map(|ws| ws.tabs.iter())
                .flat_map(paneflow_layout::Tab::panes)
                .map(|pane| &pane.surface)
                .filter_map(|surface| surface.definition.session.clone())
                .collect()
        };
        let sessions = bound(&state);
        drop(control);
        assert_eq!(sessions.len(), 2);

        let outcome = stop_sessions_and_shutdown(Vec::new(), Some(endpoint.clone()), |_| {});
        assert!(outcome.confirmed(), "{}", outcome.detail());
        assert_eq!(outcome.stopped, 2);
        server.stop().unwrap();
        worker.stop();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while Arc::strong_count(&host) > 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "a host connection outlived the shutdown"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(host);
        let saved = paneflow_serve::state_store::open(home.path())
            .expect("the server saved its layout")
            .model;
        assert_eq!(
            bound(saved.state()),
            sessions,
            "the quit was cut before the window unbound its terminals"
        );

        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                owner_lock_wait: std::time::Duration::from_secs(30),
                ..paneflow_host::HostTimings::default()
            },
        )
        .unwrap();
        assert!(host.list(None).is_empty(), "stop everything left no record");
        let server =
            paneflow_host::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint,
        };
        for session in &sessions {
            let Ok(ResolveOutcome::Ended(end, _)) = resolve_at(
                shell_request(SessionIntent::Reattach, session.clone()),
                target.clone(),
            ) else {
                panic!("a stopped or removed session ends its restored pane");
            };
            let Some((intent, fresh_identity)) = end.restore_recovery(None) else {
                panic!("{:?} recovers on the next start", end.kind);
            };
            let recovered = if fresh_identity {
                SessionId::new()
            } else {
                session.clone()
            };
            let settled = smol::block_on(resolve_until_settled(
                recovered.clone(),
                async |_| resolve_at(shell_request(intent, recovered.clone()), target.clone()),
                async |pause| {
                    std::thread::sleep(pause.quiet + pause.visible);
                    true
                },
            ));
            let Some(Ok(ResolveOutcome::Attached(hosted, _))) = settled else {
                panic!("{:?} recovers into a live shell", end.kind);
            };
            assert_eq!(hosted.attachment.session, recovered);
            assert!(
                host.inspect(&recovered).unwrap().live,
                "the pane runs a fresh shell"
            );
        }

        for summary in host.list(None) {
            host.stop(&summary.manifest.session, None).unwrap();
        }
        server.stop().unwrap();
    }

    fn request_count(host: &paneflow_host::SessionHost, name: &str) -> u64 {
        host.work_counters()[name]
            .as_u64()
            .unwrap_or_else(|| panic!("{name}: {}", host.work_counters()))
    }

    #[test]
    fn restored_and_new_panes_read_api_data_streams_and_never_attach_or_follow_output() {
        use super::super::ghostty_session::GhosttySession;
        use super::super::types::TerminalWindowSize;

        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(home.path());
        let host = paneflow_host::SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server =
            paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone())
                .unwrap();
        let target = HostEndpoint {
            home: home.path().to_path_buf(),
            endpoint: endpoint.clone(),
        };
        let corpus = home.path().join("corpus.bin");
        let mut bytes: Vec<u8> = crate::terminal::bench_corpus::deterministic_streams().concat();
        bytes.extend_from_slice(b"\x1b[?1049l\x1b[0m\r\nPANE_DONE\r\n");
        std::fs::write(&corpus, bytes).unwrap();
        #[cfg(windows)]
        let print = format!("type \"{}\"\r\n", corpus.display());
        #[cfg(unix)]
        let print = format!("cat '{}'\r\n", corpus.display());

        let mut client = connect(&endpoint).unwrap();
        let restored: Vec<SessionId> = (0..4)
            .map(|_| {
                let session = SessionId::new();
                client
                    .create(&create_request(&shell_request(
                        SessionIntent::Create,
                        session.clone(),
                    )))
                    .unwrap();
                session
            })
            .collect();
        let before = (
            request_count(&host, "session_attach_requests"),
            request_count(&host, "session_output_requests"),
        );

        let mut panes = Vec::new();
        let opened = restored
            .iter()
            .map(|session| (SessionIntent::Reattach, session.clone()))
            .chain(std::iter::once((SessionIntent::Create, SessionId::new())));
        for (intent, session) in opened {
            let Ok(ResolveOutcome::Attached(hosted, stream)) =
                resolve_at(shell_request(intent, session.clone()), target.clone())
            else {
                panic!("{session} attaches");
            };
            let (mirror, pending, _events) =
                GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
            mirror
                .start_attached(pending, hosted.attachment.clone(), *stream)
                .expect("the pane reads its data stream");
            mirror.promote();
            panes.push((session, hosted.attachment.generation, mirror));
        }
        for (session, generation, _) in &panes {
            client
                .input(session, *generation, print.as_bytes())
                .expect("the pane prints the corpus");
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        for (session, _, mirror) in &panes {
            while !mirror
                .screen_text()
                .is_some_and(|text| text.contains("PANE_DONE"))
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "pane {session} never rendered the corpus: {:?}",
                    mirror.screen_text()
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        assert_eq!(
            (
                request_count(&host, "session_attach_requests"),
                request_count(&host, "session_output_requests"),
            ),
            before,
            "no pane asked for a checkpoint or followed session.output"
        );
        assert_eq!(before, (0, 0));

        for (_, _, mirror) in panes {
            mirror.shutdown();
        }
        for summary in host.list(None) {
            host.stop(&summary.manifest.session, None).unwrap();
        }
        server.stop().unwrap();
    }
}
