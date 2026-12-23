use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(unix)]
use interprocess::local_socket::ListenerNonblockingMode;
use interprocess::local_socket::{GenericFilePath, Listener, ListenerOptions, Stream, prelude::*};
use paneflow_config::schema::{SessionGeneration, SessionId, WorkspaceId};
use serde_json::{Value, json};

use crate::agent::AgentEvent;
use crate::agent_write::{METHOD_APPROVAL_DECIDE, METHOD_APPROVAL_FOLLOW, METHOD_TRUST_FOLDER};
use crate::control::{ConnectionAliases, ControlError};
use crate::host::{
    Acquaintance, CellSize, CreateSession, HostError, PEER_LAUNCH_SETTLE_DEADLINE, Placement,
    ResumeRequest, SessionAppearance, SessionHost, WriteTarget,
};
use crate::manifest::now_ms;
use crate::owner_watch::OwnerWatch;
use crate::peer::{ClassifiedBy, METHOD_PEER_CLASSIFY};
use crate::protocol::{
    self, ClientHello, ERR_BUSY, ERR_CHECKPOINT_TOO_LARGE, ERR_DEADLINE, ERR_ENGINE_REQUIRED,
    ERR_FRAME_TOO_LARGE, ERR_GENERATION_MISMATCH, ERR_INCOMPATIBLE, ERR_INTERNAL,
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_LAUNCH_PENDING, ERR_METHOD_NOT_FOUND,
    ERR_NO_CONTROLLER, ERR_OUTPUT_EVICTED, ERR_OWNERSHIP_UNRESOLVED, ERR_PROCESS_UNVERIFIED,
    ERR_SESSION_LIVE, ERR_SESSION_NOT_FOUND, ERR_SESSION_NOT_LIVE, ERR_SHUTTING_DOWN,
    ERR_SPAWN_FAILED, ERR_SURFACE_GONE, ERR_SURFACE_TAKEN, HOST_PROTOCOL_VERSION,
    METHOD_AGENT_EVENT, METHOD_AGENT_FOLLOW, METHOD_AGENT_SNAPSHOT, error_envelope,
    result_envelope,
};
use crate::runtime::RuntimeError;
use paneflow_api::methods::host::PeerClassifyParams;
use paneflow_api::{Decision, Principal, Refusal, Scope, ScopeRule};
use paneflow_peer::{Membership, PeerRead};

pub(crate) mod api_lane;
pub use api_lane::{RemoteAccess, remote_front_door};
pub(crate) mod in_process;
#[cfg(windows)]
pub(crate) mod open_pipes;
#[cfg(windows)]
pub(crate) mod pipe_accept;
mod tcp;

const METHOD_WHOAMI: &str =
    <paneflow_api::methods::system::WhoAmI as paneflow_api::Method>::SPEC.name;

const CONTROL_CONNECTIONS_PER_PANE: usize = 2;
const PANES_A_HEAVY_WORKSPACE_ATTACHES: usize = 48;
const CONTROL_CALLS_IN_FLIGHT: usize = 8;

pub const MAX_CONNECTIONS: usize = 128;
pub const RESERVED_CONTROL_CONNECTIONS: usize = 8;
const MAX_STREAMING_CONNECTIONS: usize = MAX_CONNECTIONS - RESERVED_CONTROL_CONNECTIONS;

#[cfg(windows)]
const WINDOWS_PIPE_SDDL: &str = "D:P(A;;GA;;;OW)";

const _: () = assert!(
    MAX_CONNECTIONS
        >= PANES_A_HEAVY_WORKSPACE_ATTACHES * CONTROL_CONNECTIONS_PER_PANE
            + CONTROL_CALLS_IN_FLIGHT
);
#[cfg(unix)]
const ENDPOINT_PROBE_DEADLINE: Duration = protocol::REQUEST_DEADLINE;
#[cfg(unix)]
const RETIREMENT_QUIET_WINDOW: Duration = Duration::from_millis(5);
#[cfg(unix)]
const RETIREMENT_POLL: Duration = Duration::from_millis(1);
#[cfg(unix)]
const RETIREMENT_DRAIN_LIMIT: Duration = Duration::from_millis(250);

#[cfg(test)]
static DROP_CONNECTION_AFTER_INPUT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn drops_the_connection_after_this_input(params: &Value) -> bool {
    let mut armed = DROP_CONNECTION_AFTER_INPUT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let targeted = armed
        .as_deref()
        .is_some_and(|session| params["session"].as_str() == Some(session));
    if targeted {
        *armed = None;
    }
    targeted
}

pub struct ServerHandle {
    control: Arc<api_lane::ControlShared>,
    endpoint: PathBuf,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl ServerHandle {
    pub fn spawn(host: Arc<SessionHost>, endpoint: PathBuf) -> io::Result<Self> {
        let listener = bind_owner_only(&endpoint, "paneflow-host")?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&shutdown);
        let counter = Arc::clone(&active);
        let retired = endpoint.clone();
        let control = host.control_shared();
        let thread = std::thread::Builder::new()
            .name("paneflow-host-accept".into())
            .spawn(move || {
                #[cfg(windows)]
                let mut open_pipes = open_pipes::OpenPipes::default();
                accept_loop(
                    listener,
                    &retired,
                    host,
                    flag,
                    counter,
                    #[cfg(windows)]
                    &mut open_pipes,
                )?;
                #[cfg(windows)]
                open_pipes.close();
                Ok(())
            })?;
        Ok(Self {
            control,
            endpoint,
            shutdown,
            active,
            thread: Some(thread),
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn stop(mut self) -> io::Result<()> {
        self.shutdown.store(true, Ordering::Release);
        self.control.close_clients();
        wake_accept_loop(&self.control, &self.endpoint);
        match self.thread.take() {
            Some(thread) => thread
                .join()
                .map_err(|_| io::Error::other("the host accept thread panicked"))?,
            None => Ok(()),
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.shutdown.store(true, Ordering::Release);
            self.control.close_clients();
            wake_accept_loop(&self.control, &self.endpoint);
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
fn wake_accept_loop(control: &api_lane::ControlShared, _endpoint: &Path) {
    control.pipe_accept.stop_after_shutdown_is_raised();
}

#[cfg(unix)]
fn wake_accept_loop(_control: &api_lane::ControlShared, endpoint: &Path) {
    if let Ok(name) = endpoint.to_fs_name::<GenericFilePath>() {
        let _ = Stream::connect(name);
    }
}

fn stop_serving(host: &SessionHost, shutdown: &AtomicBool) {
    shutdown.store(true, Ordering::Release);
    host.wake_followers();
    let control = host.control_shared();
    let endpoint = PathBuf::from(&host.identity().endpoint);
    #[cfg(unix)]
    wake_accept_loop(&control, &endpoint);
    #[cfg(windows)]
    wake_accept_loop_in_background(control, endpoint);
}

#[cfg(windows)]
fn wake_accept_loop_in_background(control: Arc<api_lane::ControlShared>, endpoint: PathBuf) {
    let (stopping, stopped) = (Arc::clone(&control), endpoint.clone());
    let spawned = std::thread::Builder::new()
        .name("paneflow-host-stop".into())
        .spawn(move || wake_accept_loop(&stopping, &stopped));
    if let Err(error) = spawned {
        log::warn!("paneflow-host: cannot start the thread that stops the accept loop: {error}");
        wake_accept_loop(&control, &endpoint);
    }
}

pub fn end_with_owner(
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    owner: OwnerWatch,
) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("paneflow-host-owner-watch".into())
        .spawn(move || {
            owner.wait_for_exit();
            log::info!(
                "paneflow-host: owner pid={} exited; ending every session and stopping",
                owner.owner()
            );
            match host.request_shutdown(true) {
                Ok(report) => log::info!(
                    "paneflow-host: ended {} session(s) after the owner exited",
                    report.ended.len()
                ),
                Err(error) => log::warn!(
                    "paneflow-host: the shutdown that follows the owner's exit is incomplete: {error}"
                ),
            }
            stop_serving(&host, &shutdown);
        })
}

pub fn serve(
    host: Arc<SessionHost>,
    endpoint: &Path,
    shutdown: Arc<AtomicBool>,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let listener = bind_owner_only(endpoint, "paneflow-host")?;
    ready()?;
    let shared = host.control_shared();
    if let Err(error) = shared
        .pairing
        .configure(host.home(), Some((Arc::downgrade(&host), shutdown.clone())))
        && error.code != paneflow_wire::ErrorCode::NotSupported
    {
        log::warn!("Could not start server.pairing.listen");
    }
    let tcp = tcp::start(&host, &shutdown);
    let result = accept_loop(
        listener,
        endpoint,
        host,
        shutdown.clone(),
        Arc::new(AtomicUsize::new(0)),
        #[cfg(windows)]
        &mut open_pipes::OpenPipes::default(),
    );
    shutdown.store(true, Ordering::Release);
    shared.pairing.stop();
    for (_, handle) in tcp {
        handle.thread().unpark();
        let _ = handle.join();
    }
    result
}

#[cfg(windows)]
pub fn bind_owner_only(endpoint: &Path, label: &str) -> io::Result<Listener> {
    bind_with_sddl(endpoint, label, WINDOWS_PIPE_SDDL)
}

#[cfg(windows)]
pub fn bind_with_sddl(endpoint: &Path, label: &str, sddl: &str) -> io::Result<Listener> {
    use interprocess::os::windows::{
        local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
    };
    let name = endpoint.to_fs_name::<GenericFilePath>()?;
    let sddl = widestring::U16CString::from_str(sddl)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let descriptor = SecurityDescriptor::deserialize(sddl.as_ucstr())?;
    let listener = ListenerOptions::new()
        .name(name)
        .security_descriptor(descriptor)
        .create_sync()
        .map_err(|error| held_pipe(endpoint, error))?;
    log::info!("{label}: listening on {}", endpoint.display());
    Ok(listener)
}

#[cfg(windows)]
fn held_pipe(endpoint: &Path, error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED as i32) {
        io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "{} is already held by another process; it is left untouched",
                endpoint.display()
            ),
        )
    } else {
        io::Error::new(
            error.kind(),
            format!("cannot serve {}: {error}", endpoint.display()),
        )
    }
}

#[cfg(unix)]
pub fn bind_owner_only(endpoint: &Path, label: &str) -> io::Result<Listener> {
    {
        if let Some(parent) = endpoint.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::symlink_metadata(endpoint) {
            Ok(metadata) => {
                use std::os::unix::fs::FileTypeExt;
                if !metadata.file_type().is_socket() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} exists and is not a socket", endpoint.display()),
                    ));
                }
                ensure_unserved(endpoint)?;
                std::fs::remove_file(endpoint)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let name = endpoint.to_fs_name::<GenericFilePath>()?;
    let listener = ListenerOptions::new().name(name).create_sync()?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
    }
    log::info!("{label}: listening on {}", endpoint.display());
    Ok(listener)
}

#[cfg(unix)]
fn ensure_unserved(endpoint: &Path) -> io::Result<()> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let target = endpoint.to_path_buf();
    std::thread::Builder::new()
        .name("paneflow-host-endpoint-probe".into())
        .spawn(move || {
            let _ = sender.send(std::os::unix::net::UnixStream::connect(target).map(drop));
        })?;
    match receiver.recv_timeout(ENDPOINT_PROBE_DEADLINE) {
        Err(_) | Ok(Ok(())) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "{} is served by another live process; it is left untouched",
                endpoint.display()
            ),
        )),
        Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => Ok(()),
        Ok(Err(error)) => Err(io::Error::new(
            error.kind(),
            format!(
                "{} could not be probed ({error}); it is left untouched",
                endpoint.display()
            ),
        )),
    }
}

fn accept_loop(
    listener: Listener,
    endpoint: &Path,
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    #[cfg(windows)] open_pipes: &mut open_pipes::OpenPipes,
) -> io::Result<()> {
    #[cfg(windows)]
    let control = host.control_shared();
    #[cfg(windows)]
    let _running = control.pipe_accept.enter();
    serve_connections(
        &listener,
        host,
        shutdown,
        active,
        #[cfg(windows)]
        open_pipes,
    );
    retire_listener(listener, endpoint);
    Ok(())
}

pub fn retire_listener(mut listener: Listener, endpoint: &Path) {
    listener.do_not_reclaim_name_on_drop();
    unlink_then_drain(&listener, endpoint);
    drop(listener);
}

#[cfg(unix)]
fn unlink_then_drain(listener: &Listener, endpoint: &Path) {
    match std::fs::remove_file(endpoint) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "paneflow: cannot unlink {} before closing its listener: {error}",
            endpoint.display()
        ),
    }
    if let Err(error) = listener.set_nonblocking(ListenerNonblockingMode::Accept) {
        log::warn!(
            "paneflow: cannot drain {} before closing it: {error}",
            endpoint.display()
        );
        return;
    }
    let started = Instant::now();
    let mut quiet_since = started;
    let mut drained = 0_usize;
    while quiet_since.elapsed() < RETIREMENT_QUIET_WINDOW
        && started.elapsed() < RETIREMENT_DRAIN_LIMIT
    {
        match listener.accept() {
            Ok(stream) => {
                drop(stream);
                drained += 1;
                quiet_since = Instant::now();
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => std::thread::sleep(RETIREMENT_POLL),
        }
    }
    if drained > 0 {
        log::debug!(
            "paneflow: closed {drained} connection(s) that reached {} while it retired",
            endpoint.display()
        );
    }
}

#[cfg(not(unix))]
fn unlink_then_drain(_listener: &Listener, _endpoint: &Path) {}

fn serve_connections(
    listener: &Listener,
    host: Arc<SessionHost>,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    #[cfg(windows)] open_pipes: &mut open_pipes::OpenPipes,
) {
    if shutdown.load(Ordering::Acquire) {
        return;
    }
    let front_door = api_lane::front_door(Arc::clone(&host), Arc::clone(&shutdown));
    #[cfg(windows)]
    let control = host.control_shared();
    loop {
        #[cfg(windows)]
        let connection = control.pipe_accept.accept(listener);
        #[cfg(unix)]
        let connection = listener.accept();
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                log::warn!("paneflow-host: accept failed: {error}");
                continue;
            }
        };
        let Some(guard) = ConnectionGuard::try_acquire(Arc::clone(&active), MAX_CONNECTIONS) else {
            reject_busy(stream);
            continue;
        };
        let duplex = match paneflow_wire::Duplex::accepted(stream, Vec::new()) {
            Ok(duplex) => duplex,
            Err(error) => {
                log::debug!("paneflow-host: API connection setup failed: {error}");
                continue;
            }
        };
        #[cfg(windows)]
        open_pipes.track(&duplex);
        let front_door = front_door.clone();
        let spawned = std::thread::Builder::new()
            .name("paneflow-host-conn".into())
            .spawn(move || {
                let _guard = guard;
                front_door.serve(duplex);
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-host: cannot start a connection thread: {error}");
        }
    }
}

pub struct ConnectionGuard(Arc<AtomicUsize>);

impl ConnectionGuard {
    pub fn try_acquire(counter: Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        loop {
            let current = counter.load(Ordering::Acquire);
            if current >= limit {
                return None;
            }
            if counter
                .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(Self(counter));
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn streaming_slot(host: &SessionHost) -> Option<ConnectionGuard> {
    ConnectionGuard::try_acquire(
        Arc::clone(host.streaming_connections()),
        MAX_STREAMING_CONNECTIONS,
    )
}

fn reject_busy(stream: Stream) {
    if let Ok(duplex) = paneflow_wire::Duplex::accepted(stream, Vec::new()) {
        let (mut recv, mut send) = duplex.split();
        let limit = Duration::from_millis(50);
        let _ = paneflow_wire::http::read_head(&mut recv, 4096, Instant::now() + limit);
        let _ = paneflow_wire::http::write_response(
            &mut send,
            503,
            &[],
            b"host busy: too many concurrent connections",
            limit,
        );
    }
}

pub fn serve_pane_connection(
    host: Arc<SessionHost>,
    connection: paneflow_wire::Duplex,
    principal: Principal,
) {
    api_lane::pane_front_door(host, principal).serve(connection);
}

fn shutdown_envelope(host: &SessionHost, id: &Value, params: &Value) -> Value {
    let force = params
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let save_first = force && params.get("save").and_then(Value::as_bool) == Some(true);
    match host.shut_down(force, save_first) {
        Ok(report) => result_envelope(
            id,
            json!({
                "stopping": true,
                "host_instance": host.instance(),
                "ended_sessions": report.ended.len(),
                "unresolved": report.unresolved,
            }),
        ),
        Err(HostError::SessionsUnresolved { sessions }) => error_envelope(
            id,
            ERR_OWNERSHIP_UNRESOLVED,
            HostError::SessionsUnresolved {
                sessions: sessions.clone(),
            }
            .to_string(),
            Some(json!({"unresolved": sessions, "owned_sessions": host.owned_sessions()})),
        ),
        Err(HostError::Storage(reason)) => error_envelope(
            id,
            protocol::ERR_DURABILITY,
            reason,
            Some(json!({"owned_sessions": host.owned_sessions()})),
        ),
        Err(error) => {
            let live = host.live_sessions();
            error_envelope(
                id,
                ERR_SESSION_LIVE,
                error.to_string(),
                Some(json!({"live_sessions": live})),
            )
        }
    }
}

fn agent_event_envelope(host: &SessionHost, id: &Value, params: &Value) -> Value {
    if params.get("kind").and_then(Value::as_str)
        == Some(paneflow_ipc_client::ai_hook::KIND_STATUS_LINE)
    {
        return match host.publish_plan_limits(params) {
            Ok(ack) => result_envelope(id, ack),
            Err(error) => error_to_envelope(id, DispatchError::Host(error)),
        };
    }
    let ingested = match host.attribute_agent_tool(params) {
        Err(reason) => Ok(json!({"accepted": false, "reason": reason})),
        Ok(params) => AgentEvent::from_params(&params)
            .map_err(DispatchError::Params)
            .and_then(|mut event| {
                event.received_at_ms = Some(now_ms());
                host.ingest_agent_event(&event).map_err(DispatchError::Host)
            }),
    };
    match ingested {
        Ok(ack) => result_envelope(id, ack),
        Err(error) => error_to_envelope(id, error),
    }
}

fn answer_request(
    host: &SessionHost,
    aliases: &std::sync::Mutex<ConnectionAliases>,
    permissions: crate::control::ControlPermissions,
    (id, method, params): (&Value, &str, &Value),
    caller: &Principal,
    typed_input: bool,
    client: &str,
) -> Result<Value, Value> {
    crate::control::authorize_session_write(host, caller, permissions, method, params)
        .map_err(|error| control_error_to_envelope(id, error))?;
    let answered = {
        let mut aliases = aliases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::control::dispatch(
            host,
            caller,
            &mut aliases,
            permissions,
            method,
            params,
            now_ms(),
        )
    };
    match answered {
        Some(Ok(result)) => Ok(result),
        Some(Err(error)) => Err(control_error_to_envelope(id, error)),
        None => match dispatch(host, caller, method, params, typed_input) {
            Ok(result) => {
                if method == "session.input" && !typed_input {
                    audit_control_input(client, params, &result);
                }
                Ok(result)
            }
            Err(error) => Err(error_to_envelope(id, error)),
        },
    }
}

const METHOD_RESUME_ATTEMPT: &str = "session.resume_attempt";

fn refuse_window_params_from_outside(
    id: &Value,
    method: &str,
    principal: &Principal,
    params: &Value,
) -> Option<Value> {
    let reserved: &[&str] = match method {
        "session.create" => &["resume", "surface_id"],
        "session.restart" => &["resume", "surface_id"],
        _ => &[],
    };
    let carried = reserved
        .iter()
        .find(|key| params.get(**key).is_some_and(|value| !value.is_null()))
        .filter(|_| !matches!(principal, Principal::Window | Principal::Worker));
    carried.map(|key| {
        error_envelope(
            id,
            paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
            format!(
                "{method} with {key} belongs to the Paneflow window; this caller is identified as {}",
                principal.kind()
            ),
            Some(json!({"reason": "principal_refused", "principal": principal.kind()})),
        )
    })
}

fn resume_attempt(
    host: &SessionHost,
    principal: &Principal,
    params: &Value,
) -> Result<Value, DispatchError> {
    let Principal::Pane { session, .. } = principal else {
        return Err(DispatchError::Params(
            "session.resume_attempt is reported by the resume launcher of a pane".to_string(),
        ));
    };
    let session = SessionId::parse(session).map_err(|e| DispatchError::Params(e.to_string()))?;
    if let Some(named) = params.get("session").and_then(Value::as_str)
        && named != session.as_str()
    {
        return Err(DispatchError::Params(
            "session.resume_attempt names another session than the calling pane's".to_string(),
        ));
    }
    let (attempt, outcome) = reported_attempt(params)?;
    let report = host.resume_attempt(&session, &attempt, outcome)?;
    Ok(to_value(&report))
}

fn resume_start_from_unplaced_caller(
    host: &SessionHost,
    principal: &Principal,
    peer: Option<&paneflow_peer::PeerIdentity>,
    params: &Value,
) -> Option<Value> {
    if !matches!(principal, Principal::Unverified { .. }) {
        return None;
    }
    let caller = paneflow_program_resume::ProcessStamp {
        pid: peer?.pid(),
        started_at: peer?.started_at(),
    };
    let session = SessionId::parse(params.get("session")?.as_str()?).ok()?;
    let (attempt, crate::host::ReportedAttempt::Started { pid }) = reported_attempt(params).ok()?
    else {
        return None;
    };
    host.resume_start_from_unplaced_caller(&session, &attempt, pid, caller)
        .map(|report| to_value(&report))
}

fn reported_attempt(
    params: &Value,
) -> Result<
    (
        paneflow_program_resume::AttemptId,
        crate::host::ReportedAttempt,
    ),
    DispatchError,
> {
    let attempt = params
        .get("attempt")
        .and_then(Value::as_str)
        .and_then(|raw| paneflow_program_resume::AttemptId::parse(raw).ok())
        .ok_or_else(|| DispatchError::Params("missing or invalid attempt".to_string()))?;
    let outcome = match params.get("outcome").and_then(Value::as_str) {
        Some("started") => {
            let pid = params
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok())
                .ok_or_else(|| {
                    DispatchError::Params("a started attempt needs its pid".to_string())
                })?;
            crate::host::ReportedAttempt::Started { pid }
        }
        Some("failed") => {
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .and_then(crate::host::parse_attempt_failure)
                .ok_or_else(|| DispatchError::Params("unknown failure reason".to_string()))?;
            crate::host::ReportedAttempt::Failed(reason)
        }
        _ => {
            return Err(DispatchError::Params(
                "outcome must be started or failed".to_string(),
            ));
        }
    };
    Ok((attempt, outcome))
}

fn param_resume(params: &Value, key: Option<&str>) -> Result<Option<ResumeRequest>, DispatchError> {
    let value = match key {
        Some(key) => match params.get(key) {
            None | Some(Value::Null) => return Ok(None),
            Some(value) => value.clone(),
        },
        None => params.clone(),
    };
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| DispatchError::Params(format!("invalid resume request: {e}")))
}

static CATALOG: std::sync::LazyLock<Option<paneflow_api::Catalog>> =
    std::sync::LazyLock::new(|| paneflow_api::host_catalog().ok());

fn refusal_envelope(id: &Value, method: &str, principal: &Principal, refusal: Refusal) -> Value {
    let data = paneflow_api::authorize::refusal_data(principal, refusal);
    match refusal {
        Refusal::PrincipalRefused
            if method == METHOD_APPROVAL_FOLLOW || method == METHOD_APPROVAL_DECIDE =>
        {
            error_envelope(
                id,
                ERR_ENGINE_REQUIRED,
                format!(
                    "{method} belongs to the Paneflow window: only the window sees or decides write approvals; this caller is identified as {}",
                    principal.kind()
                ),
                Some(data),
            )
        }
        Refusal::PrincipalRefused => {
            let (code, message, data) = principal.refusal(method);
            error_envelope(id, code, message, Some(data))
        }
        Refusal::UnverifiedCaller => error_envelope(
            id,
            paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
            paneflow_api::authorize::unverified_message(method, principal),
            Some(data),
        ),
        Refusal::SourceMismatch => error_envelope(
            id,
            ERR_INVALID_PARAMS,
            paneflow_api::authorize::source_mismatch_message(method),
            Some(data),
        ),
        Refusal::GrantsUnsynced => error_envelope(
            id,
            ERR_METHOD_NOT_FOUND,
            paneflow_api::grants::GRANTS_UNSYNCED_MESSAGE.to_string(),
            Some(data),
        ),
        Refusal::ScopeRefused | Refusal::GateClosed { .. } => error_envelope(
            id,
            ERR_INVALID_PARAMS,
            format!("{method} refused: {}", refusal.reason()),
            Some(data),
        ),
    }
}

fn check_target_scope(
    host: &SessionHost,
    (scope, gates): (&Scope, &paneflow_api::Gates),
    id: &Value,
    method: &str,
    principal: &Principal,
    params: &Value,
) -> Result<(), Value> {
    if matches!(method, "surface.own" | "terminal.resize")
        && let Scope::Pane {
            session: source, ..
        }
        | Scope::Claimed { session: source } = scope
        && let Some(target) = params["session"].as_str()
        && let Some(in_scope) = host
            .worker_lane()
            .and_then(|lane| lane.terminals_share_workspace(source, target))
    {
        return if in_scope {
            Ok(())
        } else {
            Err(refusal_envelope(
                id,
                method,
                principal,
                paneflow_api::authorize::scope_refusal(gates),
            ))
        };
    }
    let claimed;
    let scope = match scope {
        Scope::Instance => return Ok(()),
        Scope::Claimed { .. } if method == "session.input" => return Ok(()),
        Scope::Pane { .. } => scope,
        Scope::Claimed { session } => {
            let workspace = SessionId::parse(session).ok().and_then(|claimed| {
                host.list(None)
                    .into_iter()
                    .find(|summary| summary.manifest.session == claimed)
                    .map(|summary| summary.manifest.workspace.map(|w| w.to_string()))
            });
            let Some(workspace) = workspace else {
                return Ok(());
            };
            claimed = Scope::Pane {
                session: session.clone(),
                workspace,
            };
            &claimed
        }
    };
    let Some(target) = params
        .get("session")
        .and_then(Value::as_str)
        .and_then(|raw| SessionId::parse(raw).ok())
    else {
        return Ok(());
    };
    let Ok(summary) = host.inspect(&target) else {
        return Ok(());
    };
    let workspace = summary
        .manifest
        .workspace
        .map(|workspace| workspace.to_string());
    scope
        .check(target.as_str(), workspace.as_deref())
        .map_err(|_| match paneflow_api::authorize::scope_refusal(gates) {
            Refusal::GrantsUnsynced => {
                refusal_envelope(id, method, principal, Refusal::GrantsUnsynced)
            }
            refusal => error_envelope(
                id,
                ERR_INVALID_PARAMS,
                paneflow_api::authorize::scope_refusal_message(
                    method,
                    target.as_str(),
                    workspace.as_deref(),
                ),
                Some(paneflow_api::authorize::refusal_data(principal, refusal)),
            ),
        })
}

fn caller_grants(
    host: &SessionHost,
    principal: &Principal,
) -> (Vec<paneflow_api::grants::PaneGrant>, Option<u64>) {
    let generation = match principal {
        Principal::Pane { session, .. } => host.session_generation(session),
        _ => None,
    };
    (host.pane_grants(), generation)
}

pub(crate) fn closed_gate_refusal(
    host: &SessionHost,
    principal: &Principal,
    method: &str,
    params: &Value,
) -> Option<Value> {
    let descriptor = CATALOG.as_ref()?.get(method)?;
    let policy = host.policy();
    let (grants, generation) = caller_grants(host, principal);
    let view = paneflow_api::grants::GrantView {
        grants: &grants,
        now_ms: crate::manifest::now_ms(),
        generation,
        synced: true,
    };
    match paneflow_api::authorize_with(principal, descriptor, params, &policy, &view) {
        Decision::Refused {
            reason: reason @ Refusal::GateClosed { .. },
        } => Some(refusal_envelope(&Value::Null, method, principal, reason)),
        _ => None,
    }
}

pub(crate) fn authorize_request(
    host: &SessionHost,
    principal: &Principal,
    id: &Value,
    method: &str,
    params: &mut Value,
) -> Result<crate::control::ControlPermissions, Value> {
    let policy = host.policy();
    let Some(descriptor) = CATALOG.as_ref().and_then(|catalog| catalog.get(method)) else {
        return Ok(host.permissions_for(policy.gates_for(principal)));
    };
    let (grants, generation) = caller_grants(host, principal);
    let view = paneflow_api::grants::GrantView {
        grants: &grants,
        now_ms: crate::manifest::now_ms(),
        generation,
        synced: true,
    };
    let ungated = paneflow_api::grants::pane_gates(
        principal,
        &descriptor.spec,
        policy.gates_for(principal),
        &view,
    );
    match paneflow_api::authorize_with(principal, descriptor, params, &policy, &view) {
        Decision::Refused {
            reason: Refusal::GateClosed { .. },
        } => Ok(host.permissions_for(ungated)),
        Decision::Refused { reason } => {
            if method == METHOD_AGENT_EVENT && reason == Refusal::SourceMismatch {
                host.report_foreign_agent_event(principal, params);
            }
            Err(refusal_envelope(id, method, principal, reason))
        }
        Decision::Allowed { scope, gates } => {
            if let Some(notice) = paneflow_api::policy::deprecation_notice(&policy, &gates) {
                log::warn!("paneflow-host: {notice}");
            }
            scope.bind(principal, params);
            if descriptor.spec.scope == ScopeRule::Workspace {
                check_target_scope(host, (&scope, &gates), id, method, principal, params)?;
            }
            Ok(host.permissions_for(gates))
        }
    }
}

fn classify_read(
    host: &SessionHost,
    read: &PeerRead,
    hello: &ClientHello,
    started: std::time::Instant,
) -> Placed {
    classify_read_known_as(host, read, hello, started, Acquaintance::Stranger)
}

struct Placed {
    principal: Principal,
    undecided: bool,
}

fn classify_read_known_as(
    host: &SessionHost,
    read: &PeerRead,
    hello: &ClientHello,
    started: std::time::Instant,
    acquaintance: Acquaintance,
) -> Placed {
    let Placement {
        membership,
        undecided,
    } = match read {
        PeerRead::Identified(identity) => host.place_peer(
            identity.pid(),
            identity.started_at(),
            PEER_LAUNCH_SETTLE_DEADLINE,
            acquaintance,
        ),
        PeerRead::Unverified { reason } => Membership::Unverified {
            reason: reason.clone(),
        }
        .into(),
    };
    let principal =
        crate::peer::host_principal(membership, hello, host.genuine_callers(), read.identity());
    crate::peer::log_classification(
        "host",
        read,
        &principal,
        ClassifiedBy::Local,
        started.elapsed(),
    );
    Placed {
        principal,
        undecided,
    }
}

fn classify_for(host: &SessionHost, caller: &Principal, id: &Value, params: &Value) -> Value {
    if matches!(caller, Principal::Unverified { .. }) {
        return refusal_envelope(id, METHOD_PEER_CLASSIFY, caller, Refusal::UnverifiedCaller);
    }
    if !caller.is_outside_every_pane() {
        let (code, message, data) = caller.refusal(METHOD_PEER_CLASSIFY);
        return error_envelope(id, code, message, Some(data));
    }
    let asked: PeerClassifyParams = match serde_json::from_value(params.clone()) {
        Ok(asked) => asked,
        Err(error) => {
            return error_envelope(
                id,
                ERR_INVALID_PARAMS,
                format!("invalid peer.classify params: {error}"),
                None,
            );
        }
    };
    let membership = host.classify_peer(asked.pid, asked.started_at);
    result_envelope(id, to_value(&crate::peer::membership_reply(&membership)))
}

fn audit_control_input(client: &str, params: &Value, result: &Value) {
    let Ok(session) = param_session(params) else {
        return;
    };
    let bytes = result["accepted_bytes"].as_u64().unwrap_or_default();
    log::info!(
        "paneflow-host: {}",
        crate::control::control_input_audit(client, &session, bytes)
    );
}

fn handshake(host: &SessionHost, params: &Value) -> Result<(Value, ClientHello), String> {
    let hello: ClientHello = serde_json::from_value(params.clone())
        .map_err(|error| format!("host.hello params are invalid: {error}"))?;
    let identity = host.identity();
    protocol::check_compatibility(
        HOST_PROTOCOL_VERSION,
        &identity.engine,
        hello.protocol,
        hello.engine.as_ref(),
    )
    .map_err(|incompatibility| {
        format!(
            "client {} is incompatible with this host: {incompatibility}",
            hello.client
        )
    })?;
    if let Some(drift) = protocol::build_drift(&identity.version, hello.build.as_deref()) {
        log::info!(
            "paneflow-host: client {} was built from another Paneflow release ({drift}); protocol and engine decide compatibility",
            hello.client
        );
    }
    let mut identity = serde_json::to_value(identity).map_err(|error| error.to_string())?;
    if let Some(step) = host.shutdown_step() {
        identity["stopping"] = Value::String(step);
    }
    Ok((identity, hello))
}

fn control_error_to_envelope(id: &Value, error: ControlError) -> Value {
    match error {
        ControlError::Params(message) => error_envelope(id, ERR_INVALID_PARAMS, message, None),
        ControlError::Disabled(message) => error_envelope(
            id,
            ERR_METHOD_NOT_FOUND,
            message,
            Some(json!({"reason": paneflow_api::authorize::REASON_GATE_CLOSED})),
        ),
        ControlError::NoController(message) => error_envelope(id, ERR_NO_CONTROLLER, message, None),
        ControlError::Host(error) => error_to_envelope(id, DispatchError::Host(error)),
    }
}

#[derive(Debug)]
enum DispatchError {
    Params(String),
    MethodNotFound(String),
    Host(HostError),
}

impl From<HostError> for DispatchError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

fn error_to_envelope(id: &Value, error: DispatchError) -> Value {
    match error {
        DispatchError::Params(message) => error_envelope(id, ERR_INVALID_PARAMS, message, None),
        DispatchError::MethodNotFound(method) => error_envelope(
            id,
            ERR_METHOD_NOT_FOUND,
            format!("method not found: {method}"),
            None,
        ),
        DispatchError::Host(error) => {
            let code = match &error {
                HostError::WiderSandbox(_) => {
                    return error_envelope(
                        id,
                        paneflow_api::principal::ERR_PRINCIPAL_REFUSED,
                        error.to_string(),
                        Some(json!({
                            "reason": paneflow_api::principal::REASON_PRINCIPAL_REFUSED,
                            "principal": "pane",
                        })),
                    );
                }
                HostError::SessionNotFound(_) => ERR_SESSION_NOT_FOUND,
                HostError::SessionExists { .. } | HostError::InvalidRequest(_) => {
                    ERR_INVALID_PARAMS
                }
                HostError::GenerationMismatch { .. } => ERR_GENERATION_MISMATCH,
                HostError::SessionNotLive(_) => ERR_SESSION_NOT_LIVE,
                HostError::SessionLive(_) | HostError::SessionsLive { .. } => ERR_SESSION_LIVE,
                HostError::SessionsUnresolved { .. } | HostError::OwnershipUnresolved { .. } => {
                    ERR_OWNERSHIP_UNRESOLVED
                }
                HostError::LaunchPending(_) => ERR_LAUNCH_PENDING,
                HostError::Busy(_) => ERR_BUSY,
                HostError::ShuttingDown => ERR_SHUTTING_DOWN,
                HostError::OwnerBusy(_) => ERR_INTERNAL,
                HostError::ProcessUnverified(_) => ERR_PROCESS_UNVERIFIED,
                HostError::SpawnFailed { .. } => ERR_SPAWN_FAILED,
                HostError::Runtime(RuntimeError::NotLive) => ERR_SESSION_NOT_LIVE,
                HostError::Runtime(RuntimeError::CheckpointTooLarge { .. }) => {
                    ERR_CHECKPOINT_TOO_LARGE
                }
                HostError::Runtime(RuntimeError::OutputEvicted { .. }) => ERR_OUTPUT_EVICTED,
                HostError::Runtime(RuntimeError::Deadline(_)) => ERR_DEADLINE,
                HostError::Durability(_) => protocol::ERR_DURABILITY,
                HostError::Runtime(_) | HostError::Storage(_) => ERR_INTERNAL,
                HostError::ResumeRefused(refusal) => {
                    return error_envelope(
                        id,
                        ERR_INVALID_PARAMS,
                        error.to_string(),
                        Some(json!({"reason": refusal.reason()})),
                    );
                }
                HostError::SurfaceTaken { session, .. } => {
                    return error_envelope(
                        id,
                        ERR_SURFACE_TAKEN,
                        error.to_string(),
                        Some(json!({"reason": "surface_taken", "session": session})),
                    );
                }
                HostError::SurfaceGone(_) => ERR_SURFACE_GONE,
            };
            error_envelope(id, code, error.to_string(), None)
        }
    }
}

fn param_session(params: &Value) -> Result<SessionId, DispatchError> {
    let raw = params
        .get("session")
        .and_then(Value::as_str)
        .ok_or_else(|| DispatchError::Params("missing session".to_string()))?;
    SessionId::parse(raw).map_err(|e| DispatchError::Params(e.to_string()))
}

fn param_generation(params: &Value) -> Result<Option<SessionGeneration>, DispatchError> {
    match params.get("generation") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|e| DispatchError::Params(format!("invalid generation: {e}"))),
    }
}

fn param_u64(params: &Value, key: &str) -> Result<Option<u64>, DispatchError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| DispatchError::Params(format!("{key} must be an unsigned integer"))),
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

const TEXT_FRAME_BUDGET_BYTES: usize = 48 * 1024;
const TEXT_FRAME_ENCODED_BUDGET_BYTES: usize = 56 * 1024;
const _: () = assert!(TEXT_FRAME_ENCODED_BUDGET_BYTES + 4096 <= protocol::MAX_CONTROL_FRAME_BYTES);

fn text_frame(text: &str, from: u64) -> (&str, Option<u64>) {
    let mut start = usize::try_from(from).unwrap_or(text.len()).min(text.len());
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + TEXT_FRAME_BUDGET_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    loop {
        let chunk = &text[start..end];
        let encoded = serde_json::to_string(chunk).map_or(usize::MAX, |json| json.len());
        if encoded <= TEXT_FRAME_ENCODED_BUDGET_BYTES || chunk.is_empty() {
            let next = (end < text.len()).then_some(end as u64);
            return (chunk, next);
        }
        end = start + (end - start) / 2;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
    }
}

fn dispatch(
    host: &SessionHost,
    caller: &Principal,
    method: &str,
    params: &Value,
    attaches: bool,
) -> Result<Value, DispatchError> {
    match method {
        "host.hello" => Ok(to_value(host.identity())),
        "host.status" => {
            let resources = host.resource_report();
            Ok(json!({
                "stopping": host.shutdown_step(),
                "helpers": {
                    "ai_hook_dir": host.helper_dir().map(|dir| dir.display().to_string()),
                },
                "resources": {
                    "persistence": resources.persistence,
                    "checkpoints": resources.checkpoints,
                    "live_runtimes": resources.live_runtimes,
                    "pending_launches": resources.pending_launches,
                    "connections": {
                        "streaming": host.streaming_connections().load(Ordering::Acquire),
                        "streaming_limit": MAX_STREAMING_CONNECTIONS,
                        "limit": MAX_CONNECTIONS,
                        "reserved_control": RESERVED_CONTROL_CONNECTIONS,
                    },
                    "sessions": resources.sessions,
                    "sessions_omitted": resources.sessions_omitted,
                },
                "counters": host.work_counters(),
            }))
        }
        "session.list" => {
            let workspace = match params.get("workspace").and_then(Value::as_str) {
                Some(raw) => Some(
                    WorkspaceId::parse(raw).map_err(|e| DispatchError::Params(e.to_string()))?,
                ),
                None => None,
            };
            Ok(json!({
                "sessions": host.rows(
                    workspace.as_ref(),
                    crate::host::INACTIVE_ROWS_PER_WORKSPACE,
                )
            }))
        }
        "session.create" => {
            let mut request: CreateSession = serde_json::from_value(params.clone())
                .map_err(|e| DispatchError::Params(format!("invalid create request: {e}")))?;
            let placed = param_u64(params, "surface_id")?.zip(host.worker_lane());
            let Some((surface, lane)) = placed else {
                return Ok(to_value(&host.create_for(caller, request)?));
            };
            let session = request.session.get_or_insert_default().clone();
            let started = lane.start_in_surface(surface, &session, &mut || {
                host.create_for(caller, request.clone())
            })?;
            Ok(to_value(&started))
        }
        "session.inspect" => {
            let session = param_session(params)?;
            Ok(to_value(&host.inspect(&session)?))
        }
        "session.resume_records" => {
            let session = match params.get("session") {
                None | Some(Value::Null) => None,
                Some(_) => Some(param_session(params)?),
            };
            Ok(serde_json::json!({
                "records": host.resume_records(session.as_ref())?,
            }))
        }
        "session.stop" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            Ok(to_value(&host.stop(&session, generation)?))
        }
        "session.restart" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            let resume = param_resume(params, Some("resume"))?;
            let mut restart = || host.restart_for(caller, &session, generation, resume.as_ref());
            let asked = param_u64(params, "surface_id")?;
            let placed = host.worker_lane().and_then(|lane| {
                let shown = || Some(lane.terminal_address(session.as_str())?.1);
                asked.or_else(shown).map(|surface| (surface, lane))
            });
            let restarted = match placed {
                Some((surface, lane)) => lane.start_in_surface(surface, &session, &mut restart)?,
                None => restart()?,
            };
            Ok(to_value(&restarted))
        }
        "session.prepare_resume" => {
            let session = param_session(params)?;
            let request = param_resume(params, None)?.unwrap_or_default();
            Ok(to_value(&host.prepare_resume(&session, &request)?))
        }
        "session.discard_resume" => {
            let session = param_session(params)?;
            let record = params
                .get("record")
                .and_then(Value::as_u64)
                .map(paneflow_program_resume::RecordId::from)
                .ok_or_else(|| DispatchError::Params("missing record".to_string()))?;
            Ok(to_value(&host.discard_resume(&session, record)?))
        }
        "session.remove" => {
            let session = param_session(params)?;
            Ok(json!({"removed": to_value(&host.remove(&session)?)}))
        }
        "session.input" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            let data = params
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| DispatchError::Params("missing data".to_string()))?;
            let bytes = protocol::decode_data(data).map_err(DispatchError::Params)?;
            let origin = protocol::InputOrigin::of_session_input(attaches, params);
            let target = WriteTarget {
                writer: caller,
                session: &session,
                generation,
            };
            let accepted = host.input_from(target, bytes, origin)?;
            Ok(json!({"accepted_bytes": accepted}))
        }
        "session.runtime.bind" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            let runtime_id = params
                .get("runtime_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty());
            Ok(host.bind_runtime(&session, generation, runtime_id)?)
        }
        "session.resize" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            let cols = param_u64(params, "cols")?
                .and_then(|c| u16::try_from(c).ok())
                .filter(|c| *c > 0)
                .ok_or_else(|| DispatchError::Params("cols must be 1..=65535".to_string()))?;
            let rows = param_u64(params, "rows")?
                .and_then(|r| u16::try_from(r).ok())
                .filter(|r| *r > 0)
                .ok_or_else(|| DispatchError::Params("rows must be 1..=65535".to_string()))?;
            let cell = match params.get("cell") {
                None | Some(Value::Null) => None,
                Some(raw) => Some(
                    serde_json::from_value::<CellSize>(raw.clone())
                        .map_err(|e| DispatchError::Params(format!("invalid cell size: {e}")))?,
                ),
            };
            host.control_shared()
                .resize_unowned(host, &session, generation, cols, rows, cell)?;
            Ok(json!({"cols": cols, "rows": rows}))
        }
        "session.appearance" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            let appearance: SessionAppearance = params
                .get("appearance")
                .cloned()
                .ok_or_else(|| DispatchError::Params("missing appearance".to_string()))
                .and_then(|raw| {
                    serde_json::from_value(raw)
                        .map_err(|e| DispatchError::Params(format!("invalid appearance: {e}")))
                })?;
            host.set_appearance(&session, generation, appearance)?;
            Ok(json!({}))
        }
        "session.workspace" => {
            let session = param_session(params)?;
            let workspace: WorkspaceId = params
                .get("workspace")
                .cloned()
                .ok_or_else(|| DispatchError::Params("missing workspace".to_string()))
                .and_then(|raw| {
                    serde_json::from_value(raw)
                        .map_err(|e| DispatchError::Params(format!("invalid workspace: {e}")))
                })?;
            host.set_workspace(&session, workspace)?;
            Ok(json!({}))
        }
        "session.clear_history" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            host.clear_history(&session, generation)?;
            Ok(json!({}))
        }
        "session.reset" => {
            let session = param_session(params)?;
            let generation = param_generation(params)?;
            host.reset_terminal(&session, generation)?;
            Ok(json!({}))
        }
        "session.text" => {
            let session = param_session(params)?;
            let from = params["from"].as_u64().unwrap_or(0);
            let text = host.text(&session)?;
            let (chunk, next_offset) = text_frame(&text.text, from);
            Ok(json!({
                "session": session,
                "text": chunk,
                "live": text.live,
                "available": text.available,
                "complete": text.complete,
                "total_bytes": text.text.len(),
                "next_offset": next_offset,
            }))
        }
        METHOD_AGENT_SNAPSHOT => Ok(json!({"sessions": host.agent_snapshot()})),
        _ => Err(DispatchError::MethodNotFound(method.to_string())),
    }
}

fn decide_approval(host: &SessionHost, client: &str, params: &Value) -> Result<Value, String> {
    let request = params
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| "approval.decide needs the numeric id of a pending request".to_string())?;
    let decision = params
        .get("decision")
        .and_then(Value::as_str)
        .and_then(crate::agent_write::Decision::parse)
        .ok_or_else(|| "'decision' must be \"allow\" or \"deny\"".to_string())?;
    host.write_approvals()
        .decide(request, decision, std::time::Instant::now())?;
    log::info!("paneflow-host: client {client} decided write request {request}");
    Ok(json!({"decided": true, "id": request}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionLifecycle;
    use crate::client::{HostClient, HostClientError};
    use crate::data_stream::{
        CLOSE_STREAM_ENDED, Reject, StreamOpenError, TerminalOutput, resume_terminal,
    };
    use crate::host::SessionSummary;
    use crate::protocol::{ERR_SESSION_LIVE, MAX_CONTROL_FRAME_BYTES};
    use paneflow_ipc_client::line_wire::WRITE_DEADLINE;

    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;
    use std::time::Instant;

    static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(0);

    pub(super) fn test_endpoint(home: &Path) -> PathBuf {
        let unique = format!(
            "{}-{}",
            std::process::id(),
            NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed)
        );
        #[cfg(windows)]
        {
            let _ = home;
            PathBuf::from(format!(r"\\.\pipe\paneflow-host-test-{unique}"))
        }
        #[cfg(unix)]
        {
            home.join(format!("h{unique}.sock"))
        }
    }

    fn shell_create_params() -> Value {
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q", "/D"]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<&str>::new());
        json!({
            "shell": shell,
            "args": args,
            "cwd": std::env::temp_dir().display().to_string(),
            "cols": 80,
            "rows": 24,
        })
    }

    fn start() -> (tempfile::TempDir, Arc<SessionHost>, ServerHandle) {
        start_with(crate::HostTimings::default())
    }

    fn start_with(
        timings: crate::HostTimings,
    ) -> (tempfile::TempDir, Arc<SessionHost>, ServerHandle) {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host = SessionHost::open(home.path(), &endpoint, timings).unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        (home, host, server)
    }

    #[test]
    fn host_client_controls_a_server_with_only_the_public_front_door() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let listener = bind_owner_only(&endpoint, "public-only").unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let door = api_lane::front_door(Arc::clone(&host), Arc::clone(&stopped));
        let serving = std::thread::spawn(move || {
            let stream = listener.accept().unwrap();
            drop(listener);
            door.serve(paneflow_wire::Duplex::accepted(stream, Vec::new()).unwrap());
        });
        let mut client =
            HostClient::connect(&endpoint, &ClientHello::local("public-only")).unwrap();
        assert_eq!(&client.identity().host_instance, host.instance());
        assert_eq!(
            client.call("system.whoami", json!({})).unwrap()["principal"],
            "window"
        );
        assert_eq!(
            client.call("host.shutdown", json!({})).unwrap()["stopping"],
            true
        );
        drop(client);
        serving.join().unwrap();
        assert!(stopped.load(Ordering::Acquire));
    }

    pub(super) const DECISION_TABLE: &str =
        include_str!("../../paneflow-api/tests/decision_table.txt");

    pub(super) fn table_principal(kind: &str) -> Option<Principal> {
        match kind {
            "window" => Some(Principal::Window),
            "worker" => Some(Principal::Worker),
            "pane" => Some(Principal::Pane {
                session: "s-caller".into(),
                workspace: Some("w-caller".into()),
            }),
            "external" => Some(Principal::External),
            "unverified" => Some(Principal::Unverified {
                reason: "the peer exited".into(),
            }),
            _ => None,
        }
    }

    fn served_decision(host: &SessionHost, principal: &Principal, method: &str) -> String {
        let mut params = json!({"scope_session": "s-claimed"});
        match authorize_request(host, principal, &json!(1), method, &mut params) {
            Err(envelope) => format!(
                "refused:{}",
                envelope["error"]["data"]["reason"]
                    .as_str()
                    .unwrap_or("none")
            ),
            Ok(permissions) => {
                let descriptor = CATALOG.as_ref().unwrap().get(method).unwrap();
                match descriptor.spec.gate {
                    paneflow_api::Gate::Scripting { .. } if !permissions.scripting => {
                        "refused:gate_closed".to_string()
                    }
                    _ => "allowed".to_string(),
                }
            }
        }
    }

    #[test]
    fn every_host_and_window_method_is_authorized_as_the_checked_in_decision_table_says() {
        let (_home, host, server) = start();
        let mut checked = 0;
        for (column, open) in [(3, false), (4, true)] {
            host.override_permissions(granted(open, open));
            let method_table = DECISION_TABLE
                .lines()
                .skip(1)
                .take_while(|row| !row.starts_with('#'));
            for row in method_table {
                let fields: Vec<&str> = row.split_whitespace().collect();
                let [method, owner, kind, ..] = fields[..] else {
                    continue;
                };
                if !matches!(owner, "host" | "window") {
                    continue;
                }
                let principal = table_principal(kind).expect("a known principal");
                let expected = fields[column];
                let expected = if expected.starts_with("allowed") {
                    "allowed"
                } else {
                    expected
                };
                assert_eq!(
                    served_decision(&host, &principal, method),
                    expected,
                    "{method} as {kind} with every gate {}",
                    if open { "open" } else { "closed" }
                );
                checked += 1;
            }
        }
        assert!(checked >= 2 * 5 * 35, "{checked}");
        server.stop().unwrap();
    }

    #[test]
    fn a_text_frame_stops_at_its_budget_on_a_char_boundary_and_resumes_at_the_next_offset() {
        let text = "é".repeat(TEXT_FRAME_BUDGET_BYTES);
        let (first, next) = text_frame(&text, 0);
        assert!(first.len() <= TEXT_FRAME_BUDGET_BYTES);
        assert!(first.chars().all(|c| c == 'é'));
        let next = next.expect("more text follows");
        let (second, rest) = text_frame(&text, next);
        assert_eq!(first.len() + second.len(), text.len());
        assert_eq!(rest, None);
        let escapes = "\u{1b}".repeat(TEXT_FRAME_BUDGET_BYTES);
        let (chunk, _) = text_frame(&escapes, 0);
        assert!(serde_json::to_string(chunk).unwrap().len() <= TEXT_FRAME_ENCODED_BUDGET_BYTES);
        assert!(!chunk.is_empty());
        let (past_end, none) = text_frame("abc", 10);
        assert_eq!((past_end, none), ("", None));
    }

    #[test]
    fn host_status_reports_named_work_counters_with_the_process_identity() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let before = client.call("host.status", json!({})).unwrap()["counters"].clone();
        assert_eq!(
            before[crate::work_counters::PROCESS_IDENTITY_KEY],
            json!(crate::process::ProcessIdentity::capture(std::process::id()))
        );
        HostClient::in_process(host, &hello)
            .unwrap()
            .call(METHOD_AGENT_SNAPSHOT, json!({}))
            .unwrap();
        let after = client.call("host.status", json!({})).unwrap()["counters"].clone();
        let count = |counters: &Value, name: &str| counters[name].as_u64().expect(name);
        assert_eq!(
            count(&after, "agent_bus_snapshot_broadcasts")
                - count(&before, "agent_bus_snapshot_broadcasts"),
            1
        );
        for name in crate::work_counters::HOST_COUNTERS {
            assert!(count(&after, name) >= count(&before, name), "{name}");
        }
    }

    #[test]
    fn host_status_reports_queue_capacities_and_reserved_control_slots() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let session = created.manifest.session;
        let status = client.call("host.status", json!({})).unwrap();
        let resources = &status["resources"];
        assert_eq!(
            resources["persistence"]["budget_bytes"],
            crate::persistence::QUEUE_BUDGET_BYTES
        );
        assert_eq!(resources["checkpoints"]["max_concurrent"], 2);
        assert_eq!(resources["connections"]["limit"], MAX_CONNECTIONS);
        assert_eq!(
            resources["connections"]["reserved_control"],
            RESERVED_CONTROL_CONNECTIONS
        );
        assert_eq!(resources["live_runtimes"], 1);
        let entry = resources["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["session"] == json!(session))
            .unwrap()
            .clone();
        assert!(entry["runtime"]["tail_allocated_bytes"].is_u64());
        assert!(entry["runtime"]["tail_retained_bytes"].is_u64());
        assert_eq!(entry["runtime"]["inbox_budget_bytes"], 2 * 1024 * 1024);
        let memory = &entry["memory"];
        assert!(memory["resident_bytes"].as_u64().unwrap() > 0, "{entry}");
        assert!(
            memory["virtual_bytes"].as_u64().unwrap() >= memory["resident_bytes"].as_u64().unwrap()
        );
        assert!(memory["compressed_bytes"].is_u64());
        assert!(memory["image_bytes"].is_u64());
        assert!(memory["compression_supported"].is_boolean());
        assert!(entry["memory_unavailable"].is_null(), "{entry}");
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn an_attach_whose_checkpoint_cannot_fit_is_refused_as_too_large_without_waiting_for_staging() {
        let (_home, host, server) = start();
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let first = host.checkpoint(&session, None).unwrap();
        let second = host.checkpoint(&session, None).unwrap();
        let hello = ClientHello::local("oversized-attach");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        for estimate in [
            protocol::MAX_CHECKPOINT_BYTES + 1,
            crate::host::CHECKPOINT_STAGING_BUDGET_BYTES + 1,
        ] {
            host.set_checkpoint_estimate_floor(estimate);
            let started = Instant::now();
            let refused = client.terminal(server.endpoint(), &session);
            assert!(matches!(
                refused,
                Err(HostClientError::Stream(StreamOpenError::Closed(Some((
                    paneflow_wire::data::CLOSE_TOO_LARGE,
                    _
                )))))
            ));
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "the refusal precedes the staging admission"
            );
        }
        assert_eq!(host.resource_report().checkpoints.active, 2);
        drop((first, second));
        host.set_checkpoint_estimate_floor(0);
        client
            .terminal(server.endpoint(), &session)
            .unwrap()
            .stream
            .close(CLOSE_STREAM_ENDED);
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_of_a_host_with_every_connection_slot_taken_reports_busy() {
        let (home, _host, server) = start();
        let held: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| std::os::unix::net::UnixStream::connect(server.endpoint()).unwrap())
            .collect();
        let saturated = Instant::now() + Duration::from_secs(20);
        while server.active_connections() < MAX_CONNECTIONS {
            assert!(
                Instant::now() < saturated,
                "every held connection is accepted"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let outcome = crate::bootstrap::probe_within(
            home.path(),
            server.endpoint(),
            &ClientHello::local("busy-probe"),
            Instant::now() + Duration::from_secs(5),
        );
        match outcome {
            crate::bootstrap::Probe::Busy(message) => {
                assert!(message.contains("host busy"), "{message}");
            }
            other => panic!("a full host must probe as busy, got {other:?}"),
        }
        drop(held);
        server.stop().unwrap();
    }

    #[test]
    fn streaming_followers_leave_reserved_slots_for_control_requests() {
        let (_home, host, server) = start();
        let created = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let session = created.manifest.session;
        let endpoint = server.endpoint().to_owned();
        let followed = session.clone();
        let registering = std::thread::spawn(move || {
            let mut issuer = HostClient::connect(&endpoint, &ClientHello::local("issuer")).unwrap();
            let followers: Vec<_> = (0..MAX_STREAMING_CONNECTIONS)
                .map(|_| issuer.terminal(&endpoint, &followed).unwrap().stream)
                .collect();
            (issuer, followers)
        });
        assert!(
            wait_until(Duration::from_secs(20), || registering.is_finished()),
            "every follower registers"
        );
        let (_issuer, followers) = registering.join().unwrap();
        let mut control =
            HostClient::connect(server.endpoint(), &ClientHello::local("control")).unwrap();
        assert_eq!(server.active_connections(), MAX_STREAMING_CONNECTIONS + 2);
        let refused = control.terminal(server.endpoint(), &session);
        assert!(matches!(
            refused,
            Err(HostClientError::Stream(StreamOpenError::Rejected(
                Reject::Limit
            )))
        ));
        let summary = control.inspect(&session).unwrap();
        assert!(summary.live, "control keeps working at the streaming limit");
        let status = control.call("host.status", json!({})).unwrap();
        assert_eq!(
            status["resources"]["connections"]["streaming"],
            MAX_STREAMING_CONNECTIONS
        );
        for follower in followers {
            follower.close(CLOSE_STREAM_ENDED);
        }
        host.stop(&session, None).unwrap();
        let drained = Instant::now() + Duration::from_secs(20);
        while host.streaming_connections().load(Ordering::Acquire) != 0 {
            assert!(Instant::now() < drained, "every streaming slot is released");
            std::thread::sleep(Duration::from_millis(20));
        }
        server.stop().unwrap();
    }

    #[test]
    fn an_agent_frame_for_an_unknown_session_gets_the_session_not_found_code() {
        let (_home, _host, server) = start();
        let hello = ClientHello::control("agent-ingress-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let error = client
            .call(
                "agent.event",
                json!({
                    "session": SessionId::new(),
                    "runtime_generation": 1,
                    "kind": "ai.stop",
                    "tool": "claude",
                    "hook_payload": {"hook_event_name": "Stop"}
                }),
            )
            .unwrap_err();
        assert_eq!(error.code(), Some(crate::protocol::ERR_SESSION_NOT_FOUND));
        server.stop().unwrap();
    }

    #[test]
    fn a_hook_without_a_tool_in_a_pane_without_an_agent_runtime_is_dropped_not_given_to_claude() {
        let (_home, host, server) = start();
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::control("untooled-hook")).unwrap();
        let reply = client
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": session,
                    "runtime_generation": 1,
                    "kind": "ai.prompt_submit",
                    "hook_payload": {"hook_event_name": "UserPromptSubmit"},
                }),
            )
            .unwrap();
        assert_eq!(reply["accepted"], false);
        assert_eq!(reply["reason"], crate::agent::UNIDENTIFIED_TOOL);
        let manifest = host.inspect(&session).unwrap().manifest;
        assert!(
            manifest.last_hook.is_none(),
            "no agent row exists for a hook nobody can attribute"
        );
        assert_eq!(manifest.hook_revision, 0);
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn the_host_status_names_the_live_hook_and_the_real_output_counter() {
        let (_home, host, server) = start();
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::control("status-truth")).unwrap();
        let ack = client
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": session,
                    "runtime_generation": 1,
                    "kind": "ai.prompt_submit",
                    "tool": "claude",
                    "hook_payload": {"hook_event_name": "UserPromptSubmit"},
                }),
            )
            .unwrap();
        assert_eq!(ack["accepted"], true);
        let status = client
            .call("surface.status", json!({"session": session}))
            .unwrap();
        assert_eq!(status["hooked"], true);
        assert!(status.get("state").is_none(), "{status}");
        assert!(!status.to_string().contains("unknown"), "{status}");
        let first = status["output_generation"]
            .as_u64()
            .expect("a real counter");

        host.input(
            &session,
            None,
            b"echo PANEFLOW_STATUS_\"\"COUNTER\r\n".to_vec(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut later = first;
        while later == first && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            later = client
                .call("surface.status", json!({"session": session}))
                .unwrap()["output_generation"]
                .as_u64()
                .expect("a real counter");
        }
        assert!(
            later > first,
            "the counter follows the output: {first} then {later}"
        );

        host.stop(&session, None).unwrap();
        host.restart(&session, None).unwrap();
        let relaunched = client
            .call("surface.status", json!({"session": session}))
            .unwrap();
        assert_eq!(
            relaunched["hooked"], false,
            "a hook of the previous generation never speaks for the relaunched agent"
        );
        let fleet = client.call("fleet.list", json!({})).unwrap();
        assert!(!fleet.to_string().contains("unknown"), "{fleet}");
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_unix_socket_is_owner_read_write_only() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let listener = bind_owner_only(&endpoint, "paneflow-host").unwrap();
        assert_eq!(
            std::fs::metadata(&endpoint).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(listener);
    }

    #[cfg(unix)]
    #[test]
    fn a_client_racing_the_listener_retirement_reads_an_end_of_stream_instead_of_hanging() {
        use paneflow_ipc_client::line_wire::{LineRead, Wire};
        const RACES: u32 = 1000;
        const ALIGNMENTS: u32 = 50;
        const SPINS_PER_STEP: u32 = 20;
        const ANSWER_DEADLINE: Duration = Duration::from_secs(5);
        fn spin(steps: u32) {
            for _ in 0..steps * SPINS_PER_STEP {
                std::hint::spin_loop();
            }
        }
        let home = tempfile::tempdir().unwrap();
        let mut hung = Vec::new();
        for race in 0..RACES {
            let endpoint = test_endpoint(home.path());
            let listener = bind_owner_only(&endpoint, "paneflow-host").unwrap();
            let start = Arc::new(std::sync::Barrier::new(2));
            let client_start = Arc::clone(&start);
            let target = endpoint.clone();
            let alignment = race % ALIGNMENTS;
            let client = std::thread::spawn(move || {
                client_start.wait();
                spin(alignment);
                let mut wire = match Wire::connect_with_timeout(
                    &target,
                    MAX_CONTROL_FRAME_BYTES,
                    ANSWER_DEADLINE,
                ) {
                    Ok(wire) => wire,
                    Err(error) => return error.kind() == io::ErrorKind::TimedOut,
                };
                let _ = wire.write_json(&json!({"id": 1, "method": "host.hello"}));
                matches!(wire.read_line(ANSWER_DEADLINE), Ok(LineRead::Idle))
            });
            start.wait();
            spin(ALIGNMENTS - 1 - alignment);
            retire_listener(listener, &endpoint);
            if client.join().unwrap() {
                hung.push(race);
            }
        }
        assert!(
            hung.is_empty(),
            "connections that raced the retirement never saw an end of stream: {hung:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_served_endpoint_is_never_taken_over_while_a_stale_one_is_reclaimed() {
        let (_home, _host, server) = start();
        let refused = bind_owner_only(server.endpoint(), "paneflow-host")
            .expect_err("a served endpoint is refused");
        assert_eq!(refused.kind(), io::ErrorKind::AddrInUse, "{refused}");
        let hello = ClientHello::local("paneflow-host-test");
        assert!(
            HostClient::connect(server.endpoint(), &hello).is_ok(),
            "the serving host keeps its endpoint"
        );

        let stale_home = tempfile::tempdir().unwrap();
        let stale = test_endpoint(stale_home.path());
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        assert!(
            stale.exists(),
            "a listener that exits leaves its socket file"
        );
        drop(
            bind_owner_only(&stale, "paneflow-host").expect("a socket nobody serves is reclaimed"),
        );
    }

    #[test]
    fn an_unread_agent_ack_cannot_delay_notifications_or_reorder_parallel_connections() {
        let (_home, host, server) = start();
        let created = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let session = created.manifest.session;
        let subscription = host.subscribe_agents();
        let mut first = open_control(server.endpoint());
        let mut second =
            HostClient::connect(server.endpoint(), &ClientHello::control("next-ack")).unwrap();
        let params = json!({
            "session": session,
            "runtime_generation": 1,
            "kind": "ai.prompt_submit",
            "tool": "claude",
            "emitted_at_ms": 10,
            "hook_payload": {"hook_event_name": "UserPromptSubmit"},
        });
        first
            .send_request(METHOD_AGENT_EVENT, params.clone())
            .unwrap();
        let initial = subscription
            .frames
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(initial["revision"], 1);
        let mut next = params.clone();
        next["emitted_at_ms"] = json!(11);
        next["kind"] = json!("ai.stop");
        next["hook_payload"]["hook_event_name"] = json!("Stop");
        let ack = second.call(METHOD_AGENT_EVENT, next).unwrap();
        assert_eq!(ack["revision"], 2);
        assert_eq!(
            subscription
                .frames
                .recv_timeout(Duration::from_secs(5))
                .unwrap()["revision"],
            2
        );
        drop(first);
        let duplicate = second.call(METHOD_AGENT_EVENT, params).unwrap();
        assert_eq!(duplicate["duplicate"], true);
        assert_eq!(duplicate["revision"], 1);
        assert!(subscription.frames.try_recv().is_err());
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_client_handshakes_creates_attaches_streams_and_stops_over_the_endpoint() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        assert_eq!(client.identity().host_instance, *host.instance());
        assert_eq!(client.identity().protocol, HOST_PROTOCOL_VERSION);

        let status = client.call("host.status", json!({})).unwrap();
        assert_eq!(status["resources"]["live_runtimes"], 0);

        let created = client
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let generation: SessionGeneration =
            serde_json::from_value(created["generation"].clone()).unwrap();
        assert_eq!(generation, SessionGeneration::FIRST);
        assert_eq!(created["live"], true);
        assert_eq!(created["host_instance"], json!(host.instance()));

        let listed = client.call("session.list", json!({})).unwrap();
        assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);

        let mut output = client
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        client
            .call(
                "session.input",
                json!({
                    "session": session,
                    "generation": generation,
                    "data": protocol::encode_data(b"echo HOST_WIRE_MARKER\r\n"),
                }),
            )
            .unwrap();

        let before = output.received();
        let collected = read_until_marker(&mut output, "HOST_WIRE_MARKER", Duration::from_secs(15));
        assert!(
            collected.contains("HOST_WIRE_MARKER"),
            "streamed output carries the echoed marker"
        );
        assert!(output.received() >= before + collected.len() as u64);
        let checkpoint = client.terminal(server.endpoint(), &session).unwrap();
        assert_eq!(client.identity().host_instance, *host.instance());
        assert_eq!(
            client.inspect(&session).unwrap().manifest.generation,
            generation
        );
        assert!(!checkpoint.snapshot.is_empty());
        assert!(
            paneflow_terminal_ghostty::SnapshotDecoder::from_bytes(&checkpoint.snapshot).is_ok(),
            "the streamed checkpoint is a decodable native snapshot"
        );
        let token = checkpoint.stream.token();
        let count = checkpoint.stream.received();
        assert!(count >= checkpoint.snapshot.len() as u64);
        checkpoint.stream.drop_without_close();

        let stale = client.call(
            "session.input",
            json!({"session": session, "generation": 2, "data": protocol::encode_data(b"x")}),
        );
        assert_eq!(
            stale.err().and_then(|e| e.code()),
            Some(ERR_GENERATION_MISMATCH)
        );
        let beyond_sent = resume_after_drop(server.endpoint(), token, u64::MAX / 2);
        assert!(matches!(
            beyond_sent,
            Err(StreamOpenError::Rejected(Reject::Malformed))
        ));
        let resumed = resume_after_drop(server.endpoint(), token, count).unwrap();
        assert_eq!(resumed.received(), count);
        resumed.close(CLOSE_STREAM_ENDED);
        drop(client);

        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let stopped = client
            .call(
                "session.stop",
                json!({"session": session, "generation": generation}),
            )
            .unwrap();
        assert_eq!(stopped["live"], false);
        assert_eq!(stopped["lifecycle"]["state"], "exited");
        let missing = client.call("session.inspect", json!({"session": SessionId::new()}));
        assert_eq!(
            missing.err().and_then(|e| e.code()),
            Some(ERR_SESSION_NOT_FOUND)
        );
        let unknown = client.call("session.explode", json!({}));
        assert_eq!(
            unknown.err().and_then(|e| e.code()),
            Some(ERR_METHOD_NOT_FOUND)
        );
        server.stop().unwrap();
    }

    fn resume_after_drop(
        endpoint: &Path,
        token: crate::data_stream::Token,
        count: u64,
    ) -> Result<crate::data_stream::DataStream, StreamOpenError> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match resume_terminal(endpoint, token, count, Duration::from_secs(10)) {
                Err(StreamOpenError::Rejected(Reject::AlreadyConnected))
                    if Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20))
                }
                other => return other,
            }
        }
    }

    #[test]
    fn a_follower_resumes_after_the_checkpoint_survives_idle_keepalives_and_sees_the_exit() {
        let timings = crate::HostTimings {
            follow_keepalive: Duration::from_millis(200),
            ..crate::HostTimings::DEFAULT
        };
        let (_home, _host, server) = start_with(timings);
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = control
            .create(&serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        control
            .input(
                &session,
                generation,
                &shell_line("echo FOLLOW_BEF^ORE", "echo FOLLOW_BEF''ORE"),
            )
            .unwrap();
        let mut echoed_before = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let attachment = control.terminal(server.endpoint(), &session).unwrap();
            let before = attachment.snapshot;
            attachment.stream.close(CLOSE_STREAM_ENDED);
            let mut decoder =
                paneflow_terminal_ghostty::SnapshotDecoder::from_bytes(&before).unwrap();
            let terminal = decoder
                .decode(paneflow_terminal_ghostty::SnapshotRestore {
                    cell_width: 8,
                    cell_height: 16,
                    max_scrollback: 500,
                    appearance: paneflow_terminal_ghostty::TerminalAppearance::default(),
                })
                .unwrap();
            let text: String = terminal
                .snapshot()
                .unwrap()
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect();
            if text.contains("FOLLOW_BEFORE") {
                echoed_before = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(echoed_before, "the checkpoint captured the first echo");
        let mut attachment = control.terminal(server.endpoint(), &session).unwrap();
        let count = attachment.stream.received();
        let token = attachment.stream.token();
        attachment.stream.drop_without_close();
        attachment.stream = resume_after_drop(server.endpoint(), token, count).unwrap();
        let mut output = attachment.into_output();
        let resume_from = output.received();
        let (echoed, after_echoed) = mpsc::channel();
        let follower = std::thread::spawn(move || {
            let mut streamed = Vec::new();
            let mut offsets = Vec::new();
            loop {
                let offset = output.received();
                let Some(bytes) = output.read(Duration::from_millis(250)).unwrap() else {
                    break;
                };
                if output.received() > offset {
                    offsets.push(offset);
                }
                streamed.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&streamed).contains("FOLLOW_AFTER") {
                    let _ = echoed.send(());
                }
            }
            (output.received(), streamed, offsets)
        });

        std::thread::sleep(timings.follow_keepalive * 3);
        control
            .input(&session, generation, b"echo FOLLOW_AFTER\r\n")
            .unwrap();
        after_echoed
            .recv_timeout(Duration::from_secs(15))
            .expect("the follower streams the echo typed after the idle keepalives");
        let stopped = control.stop(&session, Some(generation)).unwrap();
        assert!(!stopped.live);

        let (end, streamed, offsets) = follower.join().unwrap();

        assert_eq!(offsets.first().copied(), Some(resume_from));
        for pair in offsets.windows(2) {
            assert!(pair[0] < pair[1], "offsets are strictly increasing");
        }
        let text = String::from_utf8_lossy(&streamed);
        assert!(
            text.contains("FOLLOW_AFTER"),
            "bytes after the checkpoint reach the follower: {text:?}"
        );
        assert!(
            !text.contains("FOLLOW_BEF"),
            "bytes before the checkpoint are never replayed: {text:?}"
        );
        assert!(end >= resume_from + streamed.len() as u64);
        server.stop().unwrap();
    }

    #[test]
    fn host_shutdown_refuses_while_a_session_lives_and_ends_the_server_afterwards() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = client
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();

        let refused = client.call("host.shutdown", json!({})).unwrap_err();
        assert_eq!(refused.code(), Some(ERR_SESSION_LIVE));
        let HostClientError::Rpc {
            data: Some(data), ..
        } = refused
        else {
            panic!("the refusal lists the live sessions");
        };
        assert_eq!(data["live_sessions"].as_array().unwrap().len(), 1);
        assert_eq!(data["live_sessions"][0]["session"], json!(session));
        assert!(host.live_sessions().len() == 1, "nothing was stopped");

        let restarted = client.call("session.restart", json!({"session": session}));
        assert_eq!(
            restarted.err().and_then(|e| e.code()),
            Some(ERR_SESSION_LIVE)
        );
        client
            .call("session.stop", json!({"session": session}))
            .unwrap();
        let restarted = client
            .call("session.restart", json!({"session": session}))
            .unwrap();
        assert_eq!(restarted["generation"], 2);
        assert_eq!(restarted["live"], true);
        client
            .call("session.stop", json!({"session": session, "generation": 2}))
            .unwrap();

        let stopping = client.call("host.shutdown", json!({})).unwrap();
        assert_eq!(stopping["stopping"], true);
        assert_eq!(stopping["host_instance"], json!(host.instance()));
        drop(client);
        let endpoint = server.endpoint().to_path_buf();
        server.stop().unwrap();
        assert!(
            HostClient::connect(&endpoint, &hello).is_err(),
            "the endpoint is gone once the server stopped"
        );
    }

    #[test]
    fn forced_host_shutdown_ends_live_sessions_and_stops_the_server() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        client
            .call("session.create", shell_create_params())
            .unwrap();
        assert_eq!(host.live_sessions().len(), 1);

        let stopping = client
            .call("host.shutdown", json!({"force": true}))
            .unwrap();
        assert_eq!(stopping["stopping"], true);
        assert_eq!(stopping["ended_sessions"], json!(1));
        assert_eq!(host.live_sessions().len(), 0);

        drop(client);
        let endpoint = server.endpoint().to_path_buf();
        server.stop().unwrap();
        assert!(
            HostClient::connect(&endpoint, &hello).is_err(),
            "the endpoint is gone once the server stopped"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_second_shutdown_wakeup_is_bounded_when_an_accepted_pipe_outlives_its_listener() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (serving, stopping) = (Arc::clone(&host), Arc::clone(&shutdown));
        let served = endpoint.clone();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            serve(serving, &served, shutdown, || {
                ready.send(()).map_err(io::Error::other)
            })
        });
        is_ready.recv_timeout(Duration::from_secs(30)).unwrap();
        let connected = open_control(&endpoint);
        stop_serving(&host, &stopping);
        server.join().unwrap().unwrap();
        let held = bind_owner_only(&endpoint, "paneflow-host")
            .expect_err("the accepted pipe outlives its listener");
        assert_eq!(held.kind(), io::ErrorKind::AddrInUse, "{held}");
        let started = Instant::now();
        wake_accept_loop(&host.control_shared(), &endpoint);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(connected);
    }

    #[cfg(windows)]
    fn host_whose_first_accept_waits_for_a_cancel() -> (
        tempfile::TempDir,
        Arc<SessionHost>,
        PathBuf,
        pipe_accept::accept_order::NextAccept,
    ) {
        let home = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let accept = host
            .control_shared()
            .pipe_accept
            .order
            .hold_next_accept_until_a_cancel();
        (home, host, endpoint, accept)
    }

    #[cfg(windows)]
    #[test]
    fn a_server_handle_ends_when_stopped_before_the_accept_loop_waits() {
        let ends_with = |what: &str, end: fn(ServerHandle)| {
            let (_home, host, endpoint, accept) = host_whose_first_accept_waits_for_a_cancel();
            let server = ServerHandle::spawn(host, endpoint.clone()).unwrap();
            accept.wait_until_held();
            pipe_accept::accept_order::assert_returns(what, move || end(server));
            bind_owner_only(&endpoint, "paneflow-host")
                .unwrap_or_else(|error| panic!("{what} left the endpoint served: {error}"));
        };
        ends_with("ServerHandle::stop", |server| server.stop().unwrap());
        ends_with("dropping ServerHandle", drop);
    }

    #[cfg(windows)]
    #[test]
    fn serve_returns_when_stopped_before_the_accept_loop_waits() {
        let (_home, host, endpoint, accept) = host_whose_first_accept_waits_for_a_cancel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (serving, stopping) = (Arc::clone(&host), Arc::clone(&shutdown));
        let served = endpoint.clone();
        let server = std::thread::spawn(move || serve(serving, &served, shutdown, || Ok(())));
        accept.wait_until_held();
        stop_serving(&host, &stopping);
        pipe_accept::accept_order::assert_returns("serve", move || {
            server.join().unwrap().unwrap();
        });
        bind_owner_only(&endpoint, "paneflow-host").expect("a successor can serve the endpoint");
    }

    #[cfg(windows)]
    mod a_stopped_server_opens_again_at_once {
        use super::*;
        use paneflow_wire::Duplex;

        fn connect(server: &ServerHandle) -> Duplex {
            let client = Duplex::connect(server.endpoint(), WRITE_DEADLINE).unwrap();
            assert!(wait_until(Duration::from_secs(30), || server
                .active_connections()
                == 1));
            client
        }

        fn stop_and_open_again(host: Arc<SessionHost>, server: ServerHandle) -> ServerHandle {
            let endpoint = server.endpoint().to_path_buf();
            server.stop().unwrap();
            let reopened = ServerHandle::spawn(host, endpoint)
                .unwrap_or_else(|error| panic!("the stop left the endpoint held: {error}"));
            HostClient::connect(reopened.endpoint(), &ClientHello::local("reopened"))
                .expect("the reopened server answers");
            reopened
        }

        #[test]
        fn while_a_client_is_connected_and_silent() {
            let (_home, host, server) = start();
            let client = connect(&server);
            let reopened = stop_and_open_again(host, server);
            let mut byte = [0];
            let ended = client
                .split()
                .0
                .recv(&mut byte, Instant::now() + Duration::from_secs(30))
                .unwrap();
            assert_eq!(ended, 0, "the stopped server ended its connection");
            reopened.stop().unwrap();
        }

        #[test]
        fn while_a_client_has_not_read_its_answer() {
            let (_home, host, server) = start();
            let (mut recv, mut send) = connect(&server).split();
            let request = b"POST /api/call HTTP/1.1\r\nContent-Length: 1\r\n\r\n{";
            send.send_all(request, WRITE_DEADLINE).unwrap();
            assert!(wait_until(Duration::from_secs(30), || server
                .active_connections()
                == 0));
            let reopened = stop_and_open_again(host, server);
            let mut answer = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let read = recv
                    .recv(&mut chunk, Instant::now() + Duration::from_secs(30))
                    .unwrap();
                if read == 0 {
                    break;
                }
                answer.extend_from_slice(&chunk[..read]);
            }
            let answer = String::from_utf8(answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
            assert!(answer.contains("the body is not JSON"), "{answer}");
            reopened.stop().unwrap();
        }
    }

    #[test]
    fn a_client_from_another_release_attaches_when_protocol_and_engine_agree() {
        let (_home, _host, server) = start();
        let mut stale = ClientHello::local("paneflow-host-test");
        stale.build = Some("0.0.0-stale".to_string());
        let attached = HostClient::connect(server.endpoint(), &stale);
        assert!(
            attached.is_ok(),
            "the build identity is diagnostic only; protocol and engine decide: {:?}",
            attached.err()
        );

        let control = ClientHello::control("paneflow-host-test");
        assert!(
            HostClient::connect(server.endpoint(), &control).is_ok(),
            "control clients stay able to inspect and retire any host"
        );
        server.stop().unwrap();
    }

    #[test]
    fn session_remove_refuses_a_live_session_and_deletes_an_ended_manifest() {
        let (home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = client
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let manifest = crate::manifest::manifest_path(home.path(), &session);
        assert!(manifest.is_file());

        let refused = client
            .call("session.remove", json!({"session": session}))
            .unwrap_err();
        assert_eq!(refused.code(), Some(ERR_SESSION_LIVE));
        assert!(manifest.is_file(), "a refusal never deletes the record");
        assert_eq!(host.live_sessions().len(), 1);

        client
            .call("session.stop", json!({"session": session}))
            .unwrap();
        let removed = client
            .call("session.remove", json!({"session": session}))
            .unwrap();
        assert_eq!(removed["removed"]["session"], json!(session));
        assert!(!manifest.exists());
        let listed = client.call("session.list", json!({})).unwrap();
        assert!(listed["sessions"].as_array().unwrap().is_empty());
        assert_eq!(
            client
                .call("session.remove", json!({"session": session}))
                .err()
                .and_then(|e| e.code()),
            Some(crate::protocol::ERR_SESSION_NOT_FOUND)
        );
        server.stop().unwrap();
    }

    #[test]
    fn an_incompatible_or_missing_handshake_is_refused_before_any_effect() {
        let (_home, host, server) = start();
        let mut hello = ClientHello::local("paneflow-host-test");
        if let Some(engine) = hello.engine.as_mut() {
            engine.source_sha = "f".repeat(40);
        }
        let Err(error) = HostClient::connect(server.endpoint(), &hello) else {
            panic!("a mismatched engine must be refused");
        };
        assert!(matches!(error, HostClientError::Incompatible(ref m) if m.contains("source_sha")));

        let mut old = ClientHello::local("paneflow-host-test");
        old.protocol = HOST_PROTOCOL_VERSION + 7;
        let Err(error) = HostClient::connect(server.endpoint(), &old) else {
            panic!("an older protocol must be refused");
        };
        assert!(matches!(error, HostClientError::Incompatible(_)));

        let mut frame = serde_json::to_vec(&protocol::request(
            1,
            "session.create",
            shell_create_params(),
        ))
        .unwrap();
        frame.push(b'\n');
        refuses_a_line_client(&line_client_answer(server.endpoint(), &frame));
        assert!(host.list(None).is_empty(), "no session was created");
        server.stop().unwrap();
    }

    #[test]
    fn an_oversized_line_frame_is_refused_from_its_first_bytes_without_buffering_it() {
        let (_home, host, server) = start();
        let huge = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.hello\",\"params\":{{\"pad\":\"{}\"}}}}",
            "x".repeat(MAX_CONTROL_FRAME_BYTES + 1)
        );
        refuses_a_line_client(&line_client_answer(
            server.endpoint(),
            &huge.as_bytes()[..4096],
        ));
        assert!(host.list(None).is_empty());
        server.stop().unwrap();
    }

    fn host_transport(
        endpoint: &Path,
        client: &str,
    ) -> paneflow_ipc_client::host_control::HostTransport {
        let endpoint = endpoint.to_path_buf();
        let client = client.to_owned();
        paneflow_ipc_client::host_control::HostTransport::through(move |method, params| {
            HostClient::connect(&endpoint, &ClientHello::control(&client))
                .and_then(|mut host| host.call(method, params))
                .map_err(|error| match error {
                    HostClientError::Rpc { code, message, .. } => {
                        format!("paneflow error {code}: {message}")
                    }
                    other => other.to_string(),
                })
        })
    }

    fn line_client_answer(endpoint: &Path, frame: &[u8]) -> paneflow_wire::client::HttpResponse {
        paneflow_wire::client::exchange(endpoint, frame, Duration::from_secs(10))
            .expect("the old client is answered")
            .expect("the old client receives an HTTP answer")
    }

    fn refuses_a_line_client(answer: &paneflow_wire::client::HttpResponse) {
        assert_eq!(answer.status, 400);
        let body = answer.json().unwrap();
        assert_eq!(body["error"]["code"], "bad_request", "{body}");
        let message = body["error"]["message"].as_str().unwrap_or_default();
        for named in [
            "line-delimited JSON-RPC",
            paneflow_wire::CONTROL_PATH,
            paneflow_wire::CONTROL_SUBPROTOCOL,
            paneflow_wire::CALL_PATH,
        ] {
            assert!(message.contains(named), "{message}");
        }
    }

    fn shell_line(windows: &str, unix: &str) -> Vec<u8> {
        if cfg!(windows) {
            format!("{windows}\r\n").into_bytes()
        } else {
            format!("{unix}\n").into_bytes()
        }
    }

    fn visible_text(raw: &str) -> String {
        let mut visible = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                visible.push(c);
                continue;
            }
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']' | '_') => {
                    let mut previous = '\0';
                    for c in chars.by_ref() {
                        if c == '\u{7}' || (previous == '\u{1b}' && c == '\\') {
                            break;
                        }
                        previous = c;
                    }
                }
                _ => {}
            }
        }
        visible
    }

    #[cfg(unix)]
    const DECLARE_DONE_COMMAND: &[u8] =
        b"printf '\\033]7501;state=done:id=build\\007'; echo DECLARED_\"\"DONE\r\n";

    #[cfg(windows)]
    const DECLARE_DONE_COMMAND: &[u8] = b"powershell -NoProfile -Command \"[Console]::Write([char]27 + ']7501;state=done:id=build' + [char]7); 'DECLARED_' + 'DONE'\"\r\n";

    #[test]
    fn no_input_of_any_origin_removes_a_declared_done() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = client
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let generation = SessionGeneration::FIRST;
        let declared = || {
            host.live_scan_targets()
                .into_iter()
                .find(|target| target.session == session)
                .and_then(|target| target.runtime.viewport_scan(Duration::from_secs(1)).ok())
                .and_then(|scan| scan.program_status)
                .map(|report| report.state)
        };
        let done = Some(paneflow_terminal_ghostty::ProgramStatusState::Done);

        client
            .input(&session, generation, DECLARE_DONE_COMMAND)
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(15), || declared() == done),
            "the shell's OSC 7501 report reached the host"
        );

        client
            .input_from(&session, generation, b" ", protocol::InputOrigin::Program)
            .unwrap();
        let target = WriteTarget {
            writer: &Principal::External,
            session: &session,
            generation: Some(generation),
        };
        crate::control::deliver_text(&host, target, " ", None, false, false).unwrap();
        assert_eq!(
            declared(),
            done,
            "a programmatic send from the window or the control plane is not a keystroke"
        );

        client.input(&session, generation, b" ").unwrap();
        assert_eq!(declared(), done, "a keystroke leaves the record done");

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    fn wait_until(budget: Duration, mut check: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + budget;
        loop {
            if check() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn create_shell(client: &mut HostClient) -> (SessionId, SessionGeneration) {
        let created = client
            .create(&serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        (created.manifest.session, created.manifest.generation)
    }

    fn read_until_marker(output: &mut TerminalOutput, marker: &str, budget: Duration) -> String {
        let mut collected = Vec::new();
        let mut last_line = 0;
        let mut found = false;
        let deadline = Instant::now() + budget;
        while !found && Instant::now() < deadline {
            let Some(bytes) = output.read(Duration::from_millis(100)).unwrap() else {
                break;
            };
            collected.extend_from_slice(&bytes);
            let unread = &collected[last_line..];
            found = visible_text(&String::from_utf8_lossy(unread)).contains(marker);
            last_line += unread.iter().rposition(|byte| *byte == b'\n').unwrap_or(0);
        }
        assert!(found, "missing {marker}");
        String::from_utf8_lossy(&collected).into_owned()
    }

    fn wait_ended(host: &SessionHost, session: &SessionId, budget: Duration) -> SessionSummary {
        assert!(
            wait_until(budget, || host.inspect(session).is_ok_and(|summary| {
                !summary.live
                    && !summary.pending_launch
                    && !matches!(
                        summary.manifest.lifecycle,
                        SessionLifecycle::Starting | SessionLifecycle::Running
                    )
            })),
            "the session ends within {budget:?}"
        );
        host.inspect(session).unwrap()
    }

    fn spawn_follower(output: TerminalOutput) -> JoinHandle<Result<String, StreamOpenError>> {
        std::thread::spawn(move || {
            let mut streamed = Vec::new();
            output.follow(
                |bytes| {
                    streamed.extend_from_slice(bytes);
                    true
                },
                || true,
            )?;
            Ok(String::from_utf8_lossy(&streamed).into_owned())
        })
    }

    const FLOOD_PROGRAM_ENV: &str = "PANEFLOW_TEST_FLOOD_PROGRAM";
    const FLOOD_LINES: usize = 16_000;
    const FLOOD_LINE_BYTES: usize = 64;
    const _: () = assert!(
        FLOOD_LINES * FLOOD_LINE_BYTES * 2 <= crate::protocol::MAX_OUTPUT_TAIL_BYTES,
        "the server keeps the whole flood, so it never has a reason to close a slow follower"
    );

    fn flood_line(number: usize) -> String {
        format!("FLOOD-LINE-{number:05} {}", "x".repeat(46))
    }

    fn assert_whole_flood(reader: &str, text: &str) {
        let visible = visible_text(text);
        let mut received = visible
            .lines()
            .map(str::trim_end)
            .filter(|line| line.starts_with("FLOOD-LINE-"));
        for number in 1..=FLOOD_LINES {
            assert_eq!(
                received.next(),
                Some(flood_line(number).as_str()),
                "{reader} received every line of the flood in order"
            );
        }
        assert_eq!(received.next(), None, "{reader} received the flood once");
        assert!(visible.contains("FLOOD-END"), "{reader} received the end");
    }

    #[test]
    #[ignore = "helper subprocess for the output flood test"]
    fn flood_program() {
        use std::io::Write as _;

        if std::env::var_os(FLOOD_PROGRAM_ENV).is_none() {
            return;
        }
        println!("\nFLOOD-READY");
        for command in std::io::stdin().lines() {
            match command.unwrap().trim() {
                "flood" => {
                    let flood: String = (1..=FLOOD_LINES)
                        .map(|number| flood_line(number) + "\n")
                        .collect();
                    std::io::stdout().write_all(flood.as_bytes()).unwrap();
                }
                "end" => println!("FLOOD-END"),
                _ => {}
            }
        }
    }

    #[test]
    fn an_output_flood_reaches_every_follower_and_a_paused_follower_never_stalls_control() {
        const PATIENCE: Duration = Duration::from_secs(45);
        let (_home, _host, server) = start_with(crate::HostTimings {
            launch_admission_deadline: PATIENCE,
            launch_response_budget: PATIENCE,
            stop_action_budget: PATIENCE,
            ..crate::HostTimings::DEFAULT
        });
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = control
            .call_within(
                "session.create",
                json!({
                    "shell": std::env::current_exe().unwrap().display().to_string(),
                    "args": ["server::tests::flood_program", "--exact", "--ignored", "--nocapture"],
                    "env": {FLOOD_PROGRAM_ENV: "1"},
                    "cwd": std::env::temp_dir().display().to_string(),
                    "cols": 80,
                    "rows": 24,
                }),
                PATIENCE,
            )
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let generation = SessionGeneration::FIRST;
        let open = |control: &mut HostClient| {
            control
                .terminal(server.endpoint(), &session)
                .unwrap()
                .into_output()
        };
        let mut output = open(&mut control);
        assert!(
            wait_until(PATIENCE, || control
                .text(&session)
                .unwrap()
                .text
                .contains("FLOOD-READY")),
            "the flood program waits for its commands"
        );
        let followers = [(); 2].map(|()| {
            let mut follower = open(&mut control);
            std::thread::spawn(move || read_until_marker(&mut follower, "FLOOD-END", PATIENCE))
        });
        let mut slow = open(&mut control);
        let (pause, paused) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        let slow = std::thread::spawn(move || {
            let mut text = read_until_marker(&mut slow, "FLOOD-LINE-", PATIENCE);
            pause.send(()).unwrap();
            let _ = resumed.recv();
            text.push_str(&read_until_marker(&mut slow, "FLOOD-END", PATIENCE));
            text
        });

        control.input(&session, generation, b"flood\r").unwrap();
        paused
            .recv_timeout(PATIENCE)
            .expect("the slow follower stops reading inside the flood");
        assert!(
            control.inspect(&session).unwrap().live,
            "US-006: the control path answers while a follower is paused"
        );
        let mut text = read_until_marker(&mut output, &flood_line(FLOOD_LINES), PATIENCE);
        control
            .input(&session, generation, b"end\r")
            .expect("the control path accepts input while a follower is paused");
        text.push_str(&read_until_marker(&mut output, "FLOOD-END", PATIENCE));
        assert_whole_flood("the first follower", &text);
        for follower in followers {
            assert_whole_flood(
                "a follower that keeps reading",
                &follower.join().expect("the follower stays connected"),
            );
        }
        assert!(
            control.inspect(&session).unwrap().live,
            "US-006: the control path still answers before the paused follower resumes"
        );

        drop(resume);
        assert_whole_flood(
            "the follower that paused",
            &slow.join().expect("the paused follower stays connected"),
        );
        let stopped = control
            .call_within(
                "session.stop",
                json!({"session": session, "generation": generation}),
                PATIENCE,
            )
            .unwrap();
        assert_eq!(stopped["live"], false);
        server.stop().unwrap();
    }

    #[test]
    fn an_exit_without_output_ends_the_follower_and_leaves_an_empty_completed_text() {
        let (home, host, server) = start_with(crate::HostTimings {
            follow_keepalive: Duration::from_millis(200),
            ..crate::HostTimings::DEFAULT
        });
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();

        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q", "/D", "/C", "pause >nul"]);
        #[cfg(unix)]
        let echo_off = home.path().join("echo-off");
        #[cfg(unix)]
        let echo_off_arg = echo_off.display().to_string();
        #[cfg(unix)]
        let (shell, args) = (
            "/bin/sh",
            vec![
                "-c",
                "stty -echo; : > \"$1\"; read -r line",
                "sh",
                echo_off_arg.as_str(),
            ],
        );
        let created = control
            .create(
                &serde_json::from_value(json!({
                    "shell": shell,
                    "args": args,
                    "cwd": std::env::temp_dir().display().to_string(),
                    "cols": 80,
                    "rows": 24,
                }))
                .unwrap(),
            )
            .unwrap();
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        let follower = spawn_follower(
            control
                .terminal(server.endpoint(), &session)
                .unwrap()
                .into_output(),
        );
        #[cfg(unix)]
        assert!(
            wait_until(Duration::from_secs(15), || echo_off.exists()),
            "the child turns echo off before it waits for its line"
        );
        let pressing = Instant::now() + Duration::from_secs(15);
        while Instant::now() < pressing && host.inspect(&session).is_ok_and(|s| s.live) {
            let _ = control.input(&session, generation, &shell_line("exit", "exit"));
            std::thread::sleep(Duration::from_millis(250));
        }
        let summary = wait_ended(&host, &session, Duration::from_secs(15));
        assert!(matches!(
            summary.manifest.lifecycle,
            SessionLifecycle::Exited { code: 0, .. }
        ));
        let text = follower.join().unwrap().unwrap();
        assert!(
            visible_text(&text).trim().is_empty(),
            "nothing was fabricated for a silent exit: {text:?}"
        );
        assert!(
            wait_until(Duration::from_secs(5), || matches!(
                host.output_stream(&session, None),
                Ok(Err(_))
            )),
            "NFR-04: the runtime is released within 5 s of the exit"
        );

        let final_text = control
            .call("session.text", json!({"session": session}))
            .unwrap();
        assert_eq!(final_text["live"], false);
        assert_eq!(final_text["text"], "");
        assert_eq!(final_text["complete"], true);
        server.stop().unwrap();
        drop(home);
    }

    #[test]
    fn a_natural_exit_keeps_a_cold_record_releases_the_runtime_and_removal_drops_the_text() {
        let (home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo NATURAL_MA^RKER", "echo NATURAL_MA''RKER"),
            )
            .unwrap();
        read_until_marker(&mut output, "NATURAL_MARKER", Duration::from_secs(15));
        control
            .input(&session, generation, &shell_line("exit", "exit"))
            .unwrap();
        let summary = wait_ended(&host, &session, Duration::from_secs(15));
        assert!(
            matches!(summary.manifest.lifecycle, SessionLifecycle::Exited { .. }),
            "a natural exit is recorded as exited: {:?}",
            summary.manifest.lifecycle
        );
        assert!(
            wait_until(Duration::from_secs(5), || matches!(
                host.output_stream(&session, None),
                Ok(Err(_))
            )),
            "NFR-04: a completed session keeps no runtime, tail, or terminal"
        );
        let final_output = host
            .inspect(&session)
            .unwrap()
            .manifest
            .final_output
            .expect("a completed record carries its final output metadata");
        assert!(
            final_output.complete,
            "the PTY reached EOF before the drain budget"
        );
        assert!(final_output.text_available);
        assert!(final_output.text_bytes as usize <= crate::runtime::FINAL_TEXT_MAX_BYTES);
        let cold = crate::cold_text::path(home.path(), &session);
        assert!(
            wait_until(Duration::from_secs(5), || cold.is_file()),
            "the final text is kept as a cold file"
        );

        let final_text = control
            .call("session.text", json!({"session": session}))
            .unwrap();
        assert_eq!(final_text["live"], false, "{final_text}");
        assert_eq!(final_text["available"], true, "{final_text}");
        assert_eq!(final_text["complete"], true, "{final_text}");
        assert!(
            final_text["text"]
                .as_str()
                .unwrap()
                .contains("NATURAL_MARKER"),
            "the retained text is the final screen: {final_text}"
        );
        let refused = control.terminal(server.endpoint(), &session);
        assert_eq!(
            refused.err().and_then(|error| error.code()),
            Some(crate::worker_lane::ERR_NOT_FOUND),
            "opening an ended record never attaches or launches"
        );
        assert!(wait_until(Duration::from_secs(15), || output
            .read(Duration::from_millis(100))
            .unwrap()
            .is_none()));
        assert!(!control.text(&session).unwrap().live);
        control.remove(&session).unwrap();
        assert!(!cold.exists(), "removal releases the cold text");
        assert!(matches!(
            host.text(&session),
            Err(HostError::SessionNotFound(_))
        ));
        server.stop().unwrap();
    }

    #[test]
    fn a_stop_racing_a_natural_exit_settles_on_a_single_confirmed_exit() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let mut stopper = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo RACE-READY", "echo RACE-READY"),
            )
            .unwrap();
        read_until_marker(&mut output, "RACE-READY", Duration::from_secs(15));
        control
            .input(&session, generation, &shell_line("exit", "exit"))
            .unwrap();
        let stopped = stopper.stop(&session, Some(generation)).unwrap();
        assert!(!stopped.live);
        assert!(matches!(
            stopped.manifest.lifecycle,
            SessionLifecycle::Exited { .. }
        ));
        let summary = wait_ended(&host, &session, Duration::from_secs(15));
        assert_eq!(summary.manifest.generation, generation);
        assert_eq!(summary.descendants_unresolved, 0);
        assert!(
            wait_until(Duration::from_secs(5), || host
                .inspect(&session)
                .unwrap()
                .manifest
                .final_output
                .is_some()),
            "exactly one completed record follows the racing stop"
        );
        assert!(
            wait_until(Duration::from_secs(5), || matches!(
                host.output_stream(&session, None),
                Ok(Err(_))
            )),
            "the runtime is released after the race"
        );
        server.stop().unwrap();
    }

    fn output_is_complete_after_an_exit_with_a_descendant_on_the_terminal(
        final_drain_budget: Duration,
        descendant_outlives_the_record: bool,
    ) -> bool {
        const PATIENCE: Duration = Duration::from_secs(30);
        let (home, host, server) = start_with(crate::HostTimings {
            final_drain_budget,
            ..crate::HostTimings::DEFAULT
        });
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo HOLD-READY", "echo HOLD-READY"),
            )
            .unwrap();
        read_until_marker(&mut output, "HOLD-READY", PATIENCE);
        let release = home.path().join("release");
        let released = home.path().join("released");
        let holder = home.path().join("holder.cmd");
        std::fs::write(
            &holder,
            format!(
                "@for /l %%i in (1,1,120) do @(if exist \"{}\" exit) & ping -n 2 127.0.0.1 >nul\r\n",
                release.display()
            ),
        )
        .unwrap();
        control
            .input(
                &session,
                generation,
                &shell_line(
                    &format!("start /b cmd /d /c \"{}\"", holder.display()),
                    &format!(
                        "(trap '' HUP; n=0; while [ -d '{home}' ] && [ ! -e '{release}' ] && [ $n -lt 1200 ]; do n=$((n+1)); sleep 0.1; done; [ -e '{release}' ] && : > '{released}') &",
                        home = home.path().display(),
                        release = release.display(),
                        released = released.display()
                    ),
                ),
            )
            .unwrap();
        control
            .input(&session, generation, &shell_line("exit", "exit"))
            .unwrap();
        let recorded = || {
            host.inspect(&session)
                .unwrap()
                .manifest
                .final_output
                .is_some()
        };
        if descendant_outlives_the_record {
            assert!(
                wait_until(PATIENCE, recorded),
                "US-007: the final drain is bounded even while a descendant holds the PTY"
            );
        } else {
            assert!(
                wait_until(PATIENCE, || !host.inspect(&session).unwrap().live),
                "the shell exits"
            );
            let past_the_default_budget =
                crate::HostTimings::DEFAULT.final_drain_budget + Duration::from_secs(1);
            wait_until(past_the_default_budget, recorded);
        }
        std::fs::write(&release, b"").unwrap();
        if cfg!(unix) {
            assert!(
                wait_until(PATIENCE, || released.exists()),
                "the descendant held the PTY until the test released it"
            );
        }
        assert!(wait_until(PATIENCE, recorded), "the record completes");
        let final_text = control
            .call("session.text", json!({"session": session}))
            .unwrap();
        assert_eq!(final_text["live"], false);
        let summary = host.inspect(&session).unwrap();
        assert!(
            !summary.live,
            "the session is no longer live once the shell exited"
        );
        assert!(
            wait_until(PATIENCE, || matches!(
                host.inspect(&session).unwrap().manifest.lifecycle,
                SessionLifecycle::Exited { .. }
            )),
            "the exit is confirmed once the descendant is gone"
        );
        assert!(
            wait_until(Duration::from_secs(5), || matches!(
                host.output_stream(&session, None),
                Ok(Err(_))
            )),
            "NFR-04: the runtime is released within 5 s of the confirmed exit"
        );
        server.stop().unwrap();
        final_text["complete"].as_bool().unwrap()
    }

    #[test]
    fn a_held_open_descendant_bounds_the_final_drain_and_marks_the_output_incomplete() {
        let complete = output_is_complete_after_an_exit_with_a_descendant_on_the_terminal(
            Duration::ZERO,
            true,
        );
        if cfg!(not(target_os = "macos")) {
            assert!(
                !complete,
                "output cut by the drain budget is reported incomplete"
            );
        }
    }

    #[test]
    fn a_descendant_that_lets_go_within_the_drain_budget_leaves_the_output_complete() {
        assert!(
            output_is_complete_after_an_exit_with_a_descendant_on_the_terminal(
                Duration::from_secs(3600),
                false
            ),
            "the drain waits for the descendant while its budget lasts"
        );
    }

    #[test]
    fn a_lost_data_directory_reports_unavailable_text_without_blocking_retirement() {
        let (home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo LOST-DIR", "echo LOST-DIR"),
            )
            .unwrap();
        read_until_marker(&mut output, "LOST-DIR", Duration::from_secs(15));
        let data_dir = paneflow_home::host_session_data_dir_in(home.path(), session.as_str());
        std::fs::remove_dir_all(&data_dir).unwrap();
        control
            .input(&session, generation, &shell_line("exit", "exit"))
            .unwrap();
        wait_ended(&host, &session, Duration::from_secs(15));
        assert!(
            wait_until(Duration::from_secs(5), || matches!(
                host.output_stream(&session, None),
                Ok(Err(_))
            )),
            "US-009: a durability failure still retires the runtime"
        );
        assert!(
            wait_until(Duration::from_secs(5), || {
                let final_output = host
                    .inspect(&session)
                    .unwrap()
                    .manifest
                    .final_output
                    .expect("the completed record is still committed");
                !final_output.text_available
            }),
            "US-009: a lost data directory withdraws the final text"
        );
        let final_text = control
            .call("session.text", json!({"session": session}))
            .unwrap();
        assert_eq!(final_text["live"], false);
        assert_eq!(final_text["available"], false);
        assert_eq!(final_text["text"], "");
        server.stop().unwrap();
    }

    #[test]
    fn records_past_their_retention_release_their_cold_text_under_an_injected_clock() {
        let (home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let mut sessions = Vec::new();
        for index in 0..3 {
            let (session, generation) = create_shell(&mut control);
            let mut output = control
                .terminal(server.endpoint(), &session)
                .unwrap()
                .into_output();
            let marker = format!("CHURN-{index}");
            control
                .input(
                    &session,
                    generation,
                    &shell_line(&format!("echo {marker}"), &format!("echo {marker}")),
                )
                .unwrap();
            read_until_marker(&mut output, &marker, Duration::from_secs(15));
            control
                .input(&session, generation, &shell_line("exit", "exit"))
                .unwrap();
            sessions.push(session);
        }
        for session in &sessions {
            wait_ended(&host, session, Duration::from_secs(15));
            assert!(
                wait_until(Duration::from_secs(5), || crate::cold_text::path(
                    home.path(),
                    session
                )
                .is_file()),
                "each churned session leaves a cold file"
            );
        }
        let now = now_ms();
        host.trim_terminated_records_at(now + crate::host::FINISHED_RECORD_MAX_AGE_MS / 2);
        assert_eq!(
            host.list(None).len(),
            3,
            "young records survive maintenance"
        );
        host.trim_terminated_records_at(now + crate::host::FINISHED_RECORD_MAX_AGE_MS + 60_000);
        assert!(host.list(None).is_empty(), "aged records are dropped");
        for session in &sessions {
            assert!(
                !crate::cold_text::path(home.path(), session).exists(),
                "the cold cache is released with the record"
            );
            assert!(matches!(
                host.text(session),
                Err(HostError::SessionNotFound(_))
            ));
        }
        assert_eq!(
            crate::cold_text::enforce_budget(
                home.path(),
                crate::cold_text::COLD_TEXT_BUDGET_BYTES,
                |_| true
            ),
            0
        );
        server.stop().unwrap();
    }

    fn idle_control_connection_delivers_the_first_key_exactly_once(
        idle: Duration,
        timings: crate::HostTimings,
    ) {
        let (_home, host, server) = start_with(timings);
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo IDLE-READY", "echo IDLE-READY"),
            )
            .unwrap();
        read_until_marker(&mut output, "IDLE-READY", Duration::from_secs(15));
        let follower = spawn_follower(
            control
                .terminal(server.endpoint(), &session)
                .unwrap()
                .into_output(),
        );
        std::thread::sleep(idle);
        control
            .input(
                &session,
                generation,
                &shell_line("echo IDLE_RES^ULT", "echo IDLE_RES''ULT"),
            )
            .unwrap();
        let text = read_until_marker(&mut output, "IDLE_RESULT", Duration::from_secs(15));
        assert_eq!(
            visible_text(&text).matches("IDLE_RESULT").count(),
            1,
            "US-010: the first key after {idle:?} idle is delivered exactly once: {text:?}"
        );
        let stopped = control.stop(&session, Some(generation)).unwrap();
        assert!(!stopped.live);
        let streamed = follower.join().unwrap().unwrap();
        assert_eq!(
            visible_text(&streamed).matches("IDLE_RESULT").count(),
            1,
            "the follower saw the single delivery: {streamed:?}"
        );
        wait_ended(&host, &session, Duration::from_secs(15));
        server.stop().unwrap();
    }

    #[test]
    fn repeated_disconnects_deliver_each_input_once_and_release_every_connection_thread() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo RECONNECT-READY", "echo RECONNECT-READY"),
            )
            .unwrap();
        read_until_marker(&mut output, "RECONNECT-READY", Duration::from_secs(15));
        let baseline = server.active_connections();
        let rounds = 12;
        for round in 0..rounds {
            let mut peer = HostClient::connect(server.endpoint(), &hello).unwrap();
            peer.input(
                &session,
                generation,
                &shell_line(
                    &format!("echo RC-{round}-MA^RK"),
                    &format!("echo RC-{round}-MA''RK"),
                ),
            )
            .unwrap();
            drop(peer);
        }
        let text = read_until_marker(
            &mut output,
            &format!("RC-{}-MARK", rounds - 1),
            Duration::from_secs(30),
        );
        let visible = visible_text(&text);
        for round in 0..rounds {
            assert_eq!(
                visible.matches(&format!("RC-{round}-MARK")).count(),
                1,
                "US-010: input sent over a dropped control connection is delivered once: {visible:?}"
            );
        }
        assert!(
            wait_until(Duration::from_secs(5), || server.active_connections()
                <= baseline),
            "US-010: dropped control connections release their host threads, {} still open",
            server.active_connections()
        );
        let stopped = control.stop(&session, Some(generation)).unwrap();
        assert!(!stopped.live);
        wait_ended(&host, &session, Duration::from_secs(15));
        server.stop().unwrap();
    }

    #[test]
    fn a_connection_lost_before_the_input_ack_reports_unknown_delivery_without_a_resend() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut control = HostClient::connect(server.endpoint(), &hello).unwrap();
        let (session, generation) = create_shell(&mut control);
        let mut output = control
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        control
            .input(
                &session,
                generation,
                &shell_line("echo PASTE-READY", "echo PASTE-READY"),
            )
            .unwrap();
        read_until_marker(&mut output, "PASTE-READY", Duration::from_secs(15));
        let mut pasting = HostClient::connect(server.endpoint(), &hello).unwrap();
        let paste = shell_line("echo PASTE-DELIV^ERED", "echo PASTE-DELIV''ERED");
        *DROP_CONNECTION_AFTER_INPUT.lock().unwrap() = Some(session.to_string());
        let error = pasting
            .input(&session, generation, &paste)
            .expect_err("the peer vanished before acknowledging the paste");
        assert!(
            error.is_connection_loss(),
            "a missing acknowledgement is a connection loss, not a refusal: {error}"
        );
        assert!(
            DROP_CONNECTION_AFTER_INPUT.lock().unwrap().is_none(),
            "the fault fired exactly once"
        );
        let text = read_until_marker(&mut output, "PASTE-DELIVERED", Duration::from_secs(15));
        assert_eq!(
            visible_text(&text).matches("PASTE-DELIVERED").count(),
            1,
            "US-010: the bytes the host read before the loss ran exactly once and were never resent: {text:?}"
        );
        drop(pasting);
        let stopped = control.stop(&session, Some(generation)).unwrap();
        assert!(!stopped.live);
        wait_ended(&host, &session, Duration::from_secs(15));
        server.stop().unwrap();
    }

    #[test]
    fn a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once() {
        let soak = std::env::var("PANEFLOW_TEST_IDLE_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok());
        let (idle, timings) = match soak {
            Some(seconds) => (Duration::from_secs(seconds), crate::HostTimings::DEFAULT),
            None => (
                Duration::from_secs(3),
                crate::HostTimings {
                    control_idle_slice: Duration::from_millis(500),
                    ..crate::HostTimings::DEFAULT
                },
            ),
        };
        idle_control_connection_delivers_the_first_key_exactly_once(idle, timings);
    }

    #[test]
    fn a_headless_transport_reads_the_listed_surface_across_its_per_call_connections() {
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        let mut sessions = Vec::new();
        for marker in ["HEADLESS_FIRST", "HEADLESS_SECOND"] {
            let created = host
                .create(serde_json::from_value(shell_create_params()).unwrap())
                .unwrap();
            let (session, generation) = (created.manifest.session, created.manifest.generation);
            let command = format!("echo {marker}");
            host.input(&session, Some(generation), shell_line(&command, &command))
                .unwrap();
            sessions.push((session, generation, marker));
        }
        for (session, _, marker) in &sessions {
            assert!(
                wait_until(Duration::from_secs(20), || host
                    .text(session)
                    .is_ok_and(|text| visible_text(&text.text).contains(marker))),
                "{marker} reaches its own session"
            );
        }

        let transport = host_transport(server.endpoint(), "headless-test");
        let listed = transport.call("surface.list", json!({})).unwrap();
        let (second, second_generation, _) = &sessions[1];
        let alias = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|surface| surface["session"] == json!(second))
            .and_then(|surface| surface["surface_id"].as_u64())
            .expect("the second session is listed");

        let read = transport
            .call(
                "surface.read",
                json!({"surface_id": alias, "fenced": false}),
            )
            .expect("a listed surface reads on the next per-call connection");
        assert_eq!(read["session"], json!(second));
        let text = visible_text(read["text"].as_str().unwrap());
        assert!(text.contains("HEADLESS_SECOND"), "{text}");
        assert!(!text.contains("HEADLESS_FIRST"), "{text}");

        host.stop(second, Some(*second_generation)).unwrap();
        host.remove(second).unwrap();
        let vanished = transport
            .call("surface.read", json!({"surface_id": alias}))
            .expect_err("a session gone since surface.list is not read");
        assert!(
            vanished.contains(&format!("session {second} is not known to this host")),
            "{vanished}"
        );

        host.stop(&sessions[0].0, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_session_scope_lists_reads_and_searches_only_its_own_workspace() {
        use paneflow_config::schema::WorkspaceId;
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        let (mine, theirs) = (WorkspaceId::new(), WorkspaceId::new());
        let mut sessions = Vec::new();
        for workspace in [&mine, &mine, &theirs] {
            let mut params = shell_create_params();
            params["workspace"] = json!(workspace);
            let created = host
                .create(serde_json::from_value(params).unwrap())
                .unwrap();
            sessions.push(created.manifest.session);
        }
        let transport = host_transport(server.endpoint(), "scope-test");
        let scope = json!(sessions[0]);

        let listed = transport
            .call("surface.list", json!({"scope_session": scope}))
            .unwrap();
        assert_eq!(listed["scope_workspace"], json!(mine));
        let listed_sessions: Vec<&Value> = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|surface| &surface["session"])
            .collect();
        assert_eq!(listed_sessions.len(), 2, "{listed}");
        assert!(!listed_sessions.contains(&&json!(sessions[2])));

        let everything = transport.call("surface.list", json!({})).unwrap();
        let foreign = everything["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|surface| surface["session"] == json!(sessions[2]))
            .and_then(|surface| surface["surface_id"].as_u64())
            .unwrap();
        for method in ["surface.read", "surface.search"] {
            let refused = transport
                .call(
                    method,
                    json!({"scope_session": scope, "surface_id": foreign, "pattern": "x"}),
                )
                .expect_err("a numeric target outside the scope is refused");
            assert!(
                refused.contains("outside the workspace"),
                "{method}: {refused}"
            );
        }
        let unknown = transport
            .call("surface.list", json!({"scope_session": SessionId::new()}))
            .expect_err("an unknown scope session is refused");
        assert!(unknown.contains("not hosted"), "{unknown}");

        for session in &sessions {
            host.stop(session, None).unwrap();
        }
        server.stop().unwrap();
    }

    #[test]
    fn a_host_search_is_fenced_with_its_session_unless_the_call_or_the_setting_says_otherwise() {
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        let created = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let (session, generation) = (created.manifest.session, created.manifest.generation);
        let command = "echo FENCE_NEEDLE";
        host.input(&session, Some(generation), shell_line(command, command))
            .unwrap();
        assert!(wait_until(Duration::from_secs(20), || host
            .text(&session)
            .is_ok_and(
                |text| visible_text(&text.text).contains("FENCE_NEEDLE")
            )));
        let transport = host_transport(server.endpoint(), "search-fence-test");
        let target = json!({"session": session, "pattern": "FENCE_NEEDLE"});

        let fenced = transport.call("surface.search", target.clone()).unwrap();
        let text = fenced["text"]
            .as_str()
            .expect("a fenced reply carries text");
        let header = format!(
            "<untrusted_terminal_output source=\"session:{session}\" pattern=\"FENCE_NEEDLE\" id=\""
        );
        assert!(text.starts_with(&header), "{fenced}");
        assert_eq!(text.matches("</untrusted_terminal_output").count(), 1);
        let matches = fenced["matches"].as_array().unwrap();
        assert!(!matches.is_empty(), "{fenced}");
        for found in matches {
            let row = format!("{}: {}", found["line"], found["text"].as_str().unwrap());
            assert!(text.contains(&row), "{row} in {text}");
        }

        let mut raw = target.clone();
        raw["fenced"] = json!(false);
        let raw = transport.call("surface.search", raw).unwrap();
        assert!(raw.get("text").is_none(), "{raw}");
        assert!(!raw["matches"].as_array().unwrap().is_empty(), "{raw}");

        host.override_permissions(crate::control::ControlPermissions {
            fenced_reads: false,
            ..granted(false, false)
        });
        let unset = transport.call("surface.search", target).unwrap();
        assert!(unset.get("text").is_none(), "{unset}");

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_scope_session_without_a_workspace_reaches_only_itself() {
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        let mut sessions = Vec::new();
        for _ in 0..2 {
            let created = host
                .create(serde_json::from_value(shell_create_params()).unwrap())
                .unwrap();
            assert!(created.manifest.workspace.is_none());
            sessions.push(created.manifest.session);
        }
        let transport = host_transport(server.endpoint(), "scope-test");
        let scope = json!(sessions[0]);

        let listed = transport
            .call("surface.list", json!({"scope_session": scope}))
            .unwrap();
        let listed_sessions: Vec<&Value> = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|surface| &surface["session"])
            .collect();
        assert_eq!(listed_sessions, vec![&json!(sessions[0])], "{listed}");

        let everything = transport.call("surface.list", json!({})).unwrap();
        let other = everything["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|surface| surface["session"] == json!(sessions[1]))
            .and_then(|surface| surface["surface_id"].as_u64())
            .unwrap();
        for method in ["surface.read", "surface.search"] {
            let refused = transport
                .call(
                    method,
                    json!({"scope_session": scope, "surface_id": other, "pattern": "x"}),
                )
                .expect_err("another workspace-less session is outside the scope");
            assert!(
                refused.contains("outside the workspace"),
                "{method}: {refused}"
            );
        }

        for session in &sessions {
            host.stop(session, None).unwrap();
        }
        server.stop().unwrap();
    }

    #[test]
    fn a_session_moved_to_another_workspace_is_scoped_to_its_new_workspace() {
        use paneflow_config::schema::WorkspaceId;
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        let (source, dest) = (WorkspaceId::new(), WorkspaceId::new());
        let mut sessions = Vec::new();
        for workspace in [&source, &source, &dest] {
            let mut params = shell_create_params();
            params["workspace"] = json!(workspace);
            let created = host
                .create(serde_json::from_value(params).unwrap())
                .unwrap();
            sessions.push(created.manifest.session);
        }
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        client.set_workspace(&sessions[0], &dest).unwrap();
        client.set_workspace(&sessions[0], &dest).unwrap();
        assert_eq!(
            host.inspect(&sessions[0]).unwrap().manifest.workspace,
            Some(dest.clone())
        );
        let missing = client.set_workspace(&SessionId::new(), &dest);
        assert!(missing.is_err(), "{missing:?}");

        let transport = host_transport(server.endpoint(), "scope-test");
        let scope = json!(sessions[0]);
        let listed = transport
            .call("surface.list", json!({"scope_session": scope}))
            .unwrap();
        assert_eq!(listed["scope_workspace"], json!(dest));
        let mut listed_sessions: Vec<Value> = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|surface| surface["session"].clone())
            .collect();
        listed_sessions.sort_by_key(|session| session.to_string());
        let mut expected = vec![json!(sessions[0]), json!(sessions[2])];
        expected.sort_by_key(|session| session.to_string());
        assert_eq!(listed_sessions, expected, "{listed}");

        let everything = transport.call("surface.list", json!({})).unwrap();
        let left_behind = everything["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|surface| surface["session"] == json!(sessions[1]))
            .and_then(|surface| surface["surface_id"].as_u64())
            .unwrap();
        let refused = transport
            .call(
                "surface.read",
                json!({"scope_session": scope, "surface_id": left_behind}),
            )
            .expect_err("the source workspace is no longer in scope");
        assert!(refused.contains("outside the workspace"), "{refused}");

        for session in &sessions {
            host.stop(session, None).unwrap();
        }
        server.stop().unwrap();
    }

    fn light_appearance(palette_len: usize) -> Value {
        json!({
            "foreground": [0x11, 0x22, 0x33],
            "background": [0xfa, 0xfb, 0xfc],
            "cursor": [0x44, 0x55, 0x66],
            "palette": (0..palette_len).map(|index| [index % 256, 0, 0]).collect::<Vec<_>>(),
            "dark": false,
        })
    }

    #[test]
    fn surface_ownership_controls_size_across_drop_handoff_and_resume() {
        use paneflow_config::schema::WorkspaceId;
        use paneflow_wire::client::{Control, Opened, hello};
        let (_home, host, server) = start();
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::local("ownership-test")).unwrap();
        let (session, _) = create_shell(&mut client);
        let (request_scope, _) = create_shell(&mut client);
        let workspace = WorkspaceId::new();
        client.set_workspace(&session, &workspace).unwrap();
        client.set_workspace(&request_scope, &workspace).unwrap();
        let open = |token: Option<&str>| {
            let Opened::Welcome(control) = Control::open(
                server.endpoint(),
                &hello(1, 1, token),
                Duration::from_secs(10),
            )
            .unwrap() else {
                panic!("no welcome")
            };
            *control
        };
        let event = |control: &mut Control, owner: &str, reason: &str| {
            let message = control.event().unwrap();
            let payload = &message["payload"];
            assert_eq!(payload["type"], "surface_owner_changed", "{message}");
            assert_eq!(payload["payload"]["owner"], owner);
            assert_eq!(payload["payload"]["reason"], reason);
        };
        let mut first = open(None);
        let attach = |control: &mut Control| {
            use crate::data_stream::{DataStream, TERMINAL_SUBPROTOCOL, Ticket};
            let issued = control
                .call("data.connect", json!({"session":session}))
                .unwrap();
            let ticket = Ticket::decode(issued["payload"]["ticket"].as_str().unwrap()).unwrap();
            DataStream::hello(
                server.endpoint(),
                TERMINAL_SUBPROTOCOL,
                ticket,
                Duration::from_secs(10),
            )
            .unwrap()
        };
        let unattached = first
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(unattached["error"]["code"], "bad_request", "{unattached}");
        let id = first.client_id().to_owned();
        let first_stream = attach(&mut first);
        let token = first.reconnect_token().to_owned();
        let take = first
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(take["payload"]["owner"], id, "{take}");
        event(&mut first, &id, "take");
        let resize =
            json!({"session":session,"cols":103,"rows":27,"cell":{"width":11,"height":18}});
        let changed = first.call("terminal.resize", resize).unwrap();
        assert_eq!(changed["payload"]["cols"], 103, "{changed}");
        let mut second = open(None);
        let mut third = open(None);
        let _second_stream = attach(&mut second);
        let _third_stream = attach(&mut third);
        for (control, scope, cols) in [
            (&mut second, None, 84),
            (&mut third, Some(&request_scope), 80),
        ] {
            let request = control
                .call(
                    "surface.own",
                    json!({
                        "session":session,
                        "scope_session":scope,
                        "mode":"request",
                        "preferred_size":{"cols":cols,"rows":24}
                    }),
                )
                .unwrap();
            assert_eq!(request["payload"]["owner"], id);
            let remembered = control
                .call(
                    "terminal.resize",
                    json!({"session":session,"scope_session":scope,"cols":cols,"rows":25}),
                )
                .unwrap();
            assert_eq!(
                remembered["payload"],
                json!({"cols":cols,"rows":25,"owner":id}),
                "{remembered}"
            );
            let refused = control
                .call(
                    "session.resize",
                    json!({"session":session,"cols":120,"rows":40}),
                )
                .unwrap();
            assert_eq!(refused["error"]["code"], "refused", "{refused}");
        }
        assert!(
            client
                .call(
                    "session.resize",
                    json!({"session":session,"cols":77,"rows":18})
                )
                .is_err()
        );
        assert_eq!(host.checkpoint(&session, None).unwrap().cols, 103);
        first.into_socket().drop_without_close();
        event(&mut second, third.client_id(), "lost");
        let inherited = host
            .checkpoint(&session, None)
            .map(|checkpoint| (checkpoint.cols, checkpoint.rows))
            .unwrap();
        assert_eq!(inherited, (80, 25));
        let mut resumed = open(Some(&token));
        assert_eq!(resumed.client_id(), id);
        event(&mut resumed, &id, "restore");
        event(&mut second, &id, "restore");
        let after = host.checkpoint(&session, None).unwrap();
        assert_eq!((after.cols, after.rows, after.cell.width), (103, 27, 11));
        client
            .set_workspace(&request_scope, &WorkspaceId::new())
            .unwrap();
        first_stream.drop_without_close();
        let second_id = second.client_id().to_owned();
        event(&mut second, &second_id, "lost");
        let after = host.checkpoint(&session, None).unwrap();
        assert_eq!((after.cols, after.rows), (84, 25));
        let detached = resumed
            .call("surface.own", json!({"session":session}))
            .unwrap();
        assert_eq!(detached["error"]["code"], "bad_request", "{detached}");
        drop((second, third, resumed));
        host.stop(&request_scope, None).unwrap();
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_take_by_the_current_owner_applies_a_new_size_and_only_a_new_one() {
        use paneflow_wire::client::{Control, Opened, hello};
        let (_home, host, server) = start();
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::local("ownership-test")).unwrap();
        let (session, _) = create_shell(&mut client);
        let Opened::Welcome(control) = Control::open(
            server.endpoint(),
            &hello(1, 1, None),
            Duration::from_secs(10),
        )
        .unwrap() else {
            panic!("no welcome")
        };
        let mut control = *control;
        let issued = control
            .call("data.connect", json!({"session":session}))
            .unwrap();
        let ticket =
            crate::data_stream::Ticket::decode(issued["payload"]["ticket"].as_str().unwrap())
                .unwrap();
        let mut stream = crate::data_stream::DataStream::hello(
            server.endpoint(),
            crate::data_stream::TERMINAL_SUBPROTOCOL,
            ticket,
            Duration::from_secs(10),
        )
        .unwrap();
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).unwrap();
            (checkpoint.cols, checkpoint.rows)
        };
        let take = |control: &mut Control, cols: u16, rows: u16| {
            let reply = control
                .call(
                    "surface.own",
                    json!({"session":session,"mode":"take","preferred_size":{"cols":cols,"rows":rows}}),
                )
                .unwrap();
            assert_eq!(reply["payload"]["owner"], control.client_id(), "{reply}");
        };
        take(&mut control, 103, 27);
        assert_eq!(grid(), (103, 27));
        take(&mut control, 84, 24);
        assert_eq!(
            grid(),
            (84, 24),
            "a take by the client that already owns the terminal applies its size"
        );
        for _ in 0..5 {
            take(&mut control, 84, 24);
        }
        take(&mut control, 91, 25);
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let marker = b"\"cols\":91";
        while !seen.windows(marker.len()).any(|window| window == marker) {
            assert!(
                std::time::Instant::now() < deadline,
                "the viewer never saw the last resize"
            );
            if let crate::data_stream::StreamRead::Bytes(bytes) =
                stream.read(Duration::from_millis(250))
            {
                seen.extend(bytes);
            }
        }
        let same = b"\"cols\":84";
        assert_eq!(
            seen.windows(same.len())
                .filter(|window| window == same)
                .count(),
            1,
            "a take by the owner with its remembered size resizes nothing and tells no viewer"
        );
        drop(control);
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_take_after_the_owner_left_outranks_its_restore_and_the_returning_client_learns_the_owner()
    {
        use paneflow_wire::client::{Control, Opened, hello};
        let (_home, host, server) = start();
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::local("ownership-test")).unwrap();
        let (session, _) = create_shell(&mut client);
        let open = |token: Option<&str>| {
            let Opened::Welcome(control) = Control::open(
                server.endpoint(),
                &hello(1, 1, token),
                Duration::from_secs(10),
            )
            .unwrap() else {
                panic!("no welcome")
            };
            *control
        };
        let attach = |control: &mut Control| {
            use crate::data_stream::{DataStream, TERMINAL_SUBPROTOCOL, Ticket};
            let issued = control
                .call("data.connect", json!({"session":session}))
                .unwrap();
            let ticket = Ticket::decode(issued["payload"]["ticket"].as_str().unwrap()).unwrap();
            DataStream::hello(
                server.endpoint(),
                TERMINAL_SUBPROTOCOL,
                ticket,
                Duration::from_secs(10),
            )
            .unwrap()
        };
        let owner_event = |control: &mut Control| {
            let message = control.event().unwrap();
            assert_eq!(
                message["payload"]["type"], "surface_owner_changed",
                "{message}"
            );
            message["payload"]["payload"].clone()
        };
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).unwrap();
            (checkpoint.cols, checkpoint.rows)
        };
        let mut away = open(None);
        let away_id = away.client_id().to_owned();
        let token = away.reconnect_token().to_owned();
        let _away_stream = attach(&mut away);
        away.call(
            "surface.own",
            json!({"session":session,"mode":"take","preferred_size":{"cols":103,"rows":27}}),
        )
        .unwrap();
        let mut staying = open(None);
        let staying_id = staying.client_id().to_owned();
        let _staying_stream = attach(&mut staying);
        staying
            .call(
                "surface.own",
                json!({"session":session,"mode":"request","preferred_size":{"cols":84,"rows":24}}),
            )
            .unwrap();
        assert_eq!(grid(), (103, 27));
        away.into_socket().drop_without_close();
        let handoff = owner_event(&mut staying);
        assert_eq!(
            (&handoff["owner"], &handoff["reason"]),
            (&json!(staying_id), &json!("lost"))
        );
        let taken = staying
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(taken["payload"]["owner"], staying_id, "{taken}");
        let mut back = open(Some(&token));
        assert_eq!(back.client_id(), away_id);
        let told = owner_event(&mut back);
        assert_eq!(
            grid(),
            (84, 24),
            "a take by a user who acted after the owner left keeps the terminal"
        );
        assert_eq!(
            told["owner"], staying_id,
            "a returning client learns who owns the terminal: {told}"
        );
        drop((back, staying));
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_non_owner_resize_is_remembered_until_that_client_owns_the_terminal() {
        use paneflow_wire::client::{Control, Opened, hello};
        let (_home, host, server) = start();
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::local("remembered-size")).unwrap();
        let (session, _) = create_shell(&mut client);
        let open = || {
            let Opened::Welcome(control) = Control::open(
                server.endpoint(),
                &hello(1, 1, None),
                Duration::from_secs(10),
            )
            .unwrap() else {
                panic!("no welcome")
            };
            *control
        };
        let attach = |control: &mut Control| {
            use crate::data_stream::{DataStream, TERMINAL_SUBPROTOCOL, Ticket};
            let issued = control
                .call("data.connect", json!({"session":session}))
                .unwrap();
            let ticket = Ticket::decode(issued["payload"]["ticket"].as_str().unwrap()).unwrap();
            DataStream::hello(
                server.endpoint(),
                TERMINAL_SUBPROTOCOL,
                ticket,
                Duration::from_secs(10),
            )
            .unwrap()
        };
        let owner_event = |control: &mut Control, owner: &str, reason: &str| {
            let message = control.event().unwrap();
            let payload = &message["payload"]["payload"];
            assert_eq!(payload["owner"], owner, "{message}");
            assert_eq!(payload["reason"], reason, "{message}");
        };
        let size = |cols: u16, rows: u16| json!({"session":session,"cols":cols,"rows":rows,"cell":{"width":9,"height":17}});
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).unwrap();
            (checkpoint.cols, checkpoint.rows)
        };
        let mut first = open();
        let mut second = open();
        let unattached = second.call("terminal.resize", size(70, 20)).unwrap();
        assert_eq!(unattached["error"]["code"], "refused", "{unattached}");
        let _first_stream = attach(&mut first);
        let second_stream = attach(&mut second);
        let first_id = first.client_id().to_owned();
        let second_id = second.client_id().to_owned();

        let unowned = first.call("terminal.resize", size(91, 26)).unwrap();
        assert_eq!(
            unowned["payload"],
            json!({"cols":91,"rows":26}),
            "{unowned}"
        );
        assert_eq!(grid(), (91, 26), "with no owner a resize applies at once");

        let taken = first
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(taken["payload"]["owner"], first_id, "{taken}");
        owner_event(&mut first, &first_id, "take");
        let remembered = second.call("terminal.resize", size(102, 33)).unwrap();
        assert_eq!(
            remembered["payload"],
            json!({"cols":102,"rows":33,"owner":first_id}),
            "{remembered}"
        );
        assert_eq!(grid(), (91, 26), "a non-owner's size waits");

        let taken = second
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(taken["payload"]["owner"], second_id, "{taken}");
        owner_event(&mut first, &second_id, "take");
        assert_eq!(grid(), (102, 33), "a take applies the size it remembered");

        let waiting = first.call("terminal.resize", size(88, 22)).unwrap();
        assert_eq!(waiting["payload"]["owner"], second_id, "{waiting}");
        assert_eq!(grid(), (102, 33));
        second_stream.close(crate::data_stream::CLOSE_STREAM_ENDED);
        owner_event(&mut first, &first_id, "disconnect");
        assert_eq!(
            grid(),
            (88, 22),
            "the next owner's remembered size applies with no resize after the handoff"
        );
        drop((first, second));
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_client_that_only_resized_never_inherits_the_terminal() {
        use paneflow_wire::client::{Control, Opened, hello};
        let (_home, host, server) = start();
        let mut client =
            HostClient::connect(server.endpoint(), &ClientHello::local("resize-only")).unwrap();
        let (session, _) = create_shell(&mut client);
        let open = |token: Option<&str>| {
            let Opened::Welcome(control) = Control::open(
                server.endpoint(),
                &hello(1, 1, token),
                Duration::from_secs(10),
            )
            .unwrap() else {
                panic!("no welcome")
            };
            *control
        };
        let attach = |control: &mut Control| {
            use crate::data_stream::{DataStream, TERMINAL_SUBPROTOCOL, Ticket};
            let issued = control
                .call("data.connect", json!({"session":session}))
                .unwrap();
            let ticket = Ticket::decode(issued["payload"]["ticket"].as_str().unwrap()).unwrap();
            DataStream::hello(
                server.endpoint(),
                TERMINAL_SUBPROTOCOL,
                ticket,
                Duration::from_secs(10),
            )
            .unwrap()
        };
        let next_owner = |control: &mut Control| {
            let message = control.event().unwrap();
            assert_eq!(
                message["payload"]["type"], "surface_owner_changed",
                "{message}"
            );
            message["payload"]["payload"]["owner"].clone()
        };
        let size = |cols: u16, rows: u16| json!({"session":session,"cols":cols,"rows":rows});
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).unwrap();
            (checkpoint.cols, checkpoint.rows)
        };
        let mut owner = open(None);
        let mut older = open(None);
        let mut newer = open(None);
        let owner_stream = attach(&mut owner);
        let _older_stream = attach(&mut older);
        let _newer_stream = attach(&mut newer);
        let taken = owner
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(taken["payload"]["owner"], owner.client_id(), "{taken}");
        for (control, cols) in [(&mut older, 81), (&mut newer, 83)] {
            let remembered = control.call("terminal.resize", size(cols, 21)).unwrap();
            assert_eq!(
                remembered["payload"]["owner"],
                owner.client_id(),
                "{remembered}"
            );
        }
        assert_ne!(grid(), (83, 21));

        owner_stream.close(crate::data_stream::CLOSE_STREAM_ENDED);
        assert_eq!(
            next_owner(&mut newer),
            Value::Null,
            "a client that only resized does not inherit the terminal"
        );
        assert_eq!(
            grid(),
            (83, 21),
            "with no claimant left the newest remembered size applies"
        );

        let token = older.reconnect_token().to_owned();
        let older_id = older.client_id().to_owned();
        older.into_socket().drop_without_close();
        let mut resumed = open(Some(&token));
        assert_eq!(resumed.client_id(), older_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = loop {
            let reply = resumed.call("terminal.resize", size(85, 23)).unwrap();
            if reply.get("payload").is_some() || Instant::now() > deadline {
                break reply;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(
            reply["payload"],
            json!({"cols":85,"rows":23}),
            "a resize-only client that comes back still does not own the terminal: {reply}"
        );
        assert_eq!(grid(), (85, 23));
        drop((owner, newer, resumed));
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn the_theme_and_cell_size_travel_with_create_resize_and_appearance_updates() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let mut create = shell_create_params();
        create["appearance"] = light_appearance(256);
        create["cell"] = json!({"width": 9, "height": 19});
        let created = client.call("session.create", create).unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();

        let resized = client.call(
            "session.resize",
            json!({"session": session, "cols": 90, "rows": 30, "cell": {"width": 10, "height": 21}}),
        );
        assert!(resized.is_ok(), "{resized:?}");
        let zero_cell = client.call(
            "session.resize",
            json!({"session": session, "cols": 90, "rows": 30, "cell": {"width": 0, "height": 21}}),
        );
        assert_eq!(
            zero_cell.err().and_then(|e| e.code()),
            Some(ERR_INVALID_PARAMS)
        );

        let updated = client.call(
            "session.appearance",
            json!({"session": session, "appearance": light_appearance(256)}),
        );
        assert!(updated.is_ok(), "{updated:?}");
        let short_palette = client.call(
            "session.appearance",
            json!({"session": session, "appearance": light_appearance(3)}),
        );
        assert_eq!(
            short_palette.err().and_then(|e| e.code()),
            Some(ERR_INVALID_PARAMS)
        );
        let mut bad_create = shell_create_params();
        bad_create["appearance"] = light_appearance(8);
        let refused = client.call("session.create", bad_create);
        assert_eq!(
            refused.err().and_then(|e| e.code()),
            Some(ERR_INVALID_PARAMS)
        );

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_host_reset_clears_the_emulator_and_leaves_the_program_running() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let created = client
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let generation: SessionGeneration =
            serde_json::from_value(created["generation"].clone()).unwrap();
        let wait_for_text = |client: &mut HostClient, marker: &str| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                if client
                    .text(&session)
                    .is_ok_and(|reply| reply.text.contains(marker))
                {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            false
        };

        #[cfg(unix)]
        let command: &[u8] = b"printf 'BEFORE_%s\\n' RESET\r\n";
        #[cfg(windows)]
        let command: &[u8] = b"echo BEFORE_^RESET\r\n";
        client.input(&session, generation, command).unwrap();
        assert!(wait_for_text(&mut client, "BEFORE_RESET"));
        client.reset(&session, generation).unwrap();
        assert!(
            !client.text(&session).unwrap().text.contains("BEFORE_RESET"),
            "the host emulator forgot the screen"
        );
        #[cfg(unix)]
        let command: &[u8] = b"printf 'AFTER_%s\\n' RESET\r\n";
        #[cfg(windows)]
        let command: &[u8] = b"echo AFTER_^RESET\r\n";
        client.input(&session, generation, command).unwrap();
        assert!(
            wait_for_text(&mut client, "AFTER_RESET"),
            "the program kept running"
        );

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_program_querying_the_background_receives_the_theme_background() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        let mut create = shell_create_params();
        create["appearance"] = light_appearance(256);
        let created = client.call("session.create", create).unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        let generation: SessionGeneration =
            serde_json::from_value(created["generation"].clone()).unwrap();

        let mut output = client
            .terminal(server.endpoint(), &session)
            .unwrap()
            .into_output();
        client
            .input(
                &session,
                generation,
                b"printf '\\033]11;?\\033\\\\\\033[?996n'; sleep 2\n",
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            collected.extend(output.read(Duration::from_millis(100)).unwrap().unwrap());
            let text = String::from_utf8_lossy(&collected);
            if text.contains("rgb:fafa/fbfb/fcfc") && text.contains("[?997;2n") {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let text = String::from_utf8_lossy(&collected);
        assert!(
            text.contains("rgb:fafa/fbfb/fcfc"),
            "the OSC 11 reply carries the theme background: {text:?}"
        );
        assert!(
            text.contains("[?997;2n"),
            "the scheme query is answered as light: {text:?}"
        );

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    pub(super) fn granted(
        scripting: bool,
        orchestration: bool,
    ) -> crate::control::ControlPermissions {
        crate::control::ControlPermissions {
            scripting,
            orchestration,
            reach: orchestration,
            fenced_reads: true,
        }
    }

    fn text_shows(host: &SessionHost, session: &SessionId, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if host
                .text(session)
                .is_ok_and(|text| text.text.contains(needle))
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub(super) fn shell_in(workspace: &WorkspaceId) -> Value {
        let mut params = shell_create_params();
        params["workspace"] = json!(workspace);
        params
    }

    #[test]
    fn a_control_client_without_scripting_writes_nothing_while_an_attached_client_still_types() {
        let (_home, host, server) = start();
        host.override_permissions(granted(false, false));
        let created = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap();
        let session = created.manifest.session;
        let generation = created.manifest.generation;
        let mut control =
            HostClient::connect(server.endpoint(), &ClientHello::control("gate-test")).unwrap();

        let refused = control
            .input(&session, generation, b"echo pf-gate-refused\r")
            .unwrap_err();
        assert_eq!(refused.code(), Some(ERR_METHOD_NOT_FOUND));
        assert!(
            refused.to_string().contains("PANEFLOW_IPC_SCRIPTING"),
            "{refused}"
        );

        let mut desktop =
            HostClient::connect(server.endpoint(), &ClientHello::local("desktop")).unwrap();
        desktop
            .input(&session, generation, b"echo pf-desktop-typed\r")
            .unwrap();
        assert!(text_shows(&host, &session, "pf-desktop-typed"));

        host.override_permissions(granted(true, false));
        control
            .input(&session, generation, b"echo pf-gate-opened\r")
            .unwrap();
        assert!(text_shows(&host, &session, "pf-gate-opened"));
        assert!(
            !host
                .text(&session)
                .unwrap()
                .text
                .contains("pf-gate-refused"),
            "the refused bytes never reached the terminal"
        );

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_control_client_input_audit_names_the_client_the_session_and_the_size_only() {
        let session = SessionId::new();
        let line = crate::control::control_input_audit("paneflow-cli", &session, 42);
        assert_eq!(
            line,
            format!("control client paneflow-cli wrote 42 bytes to session {session}")
        );
    }

    #[test]
    fn a_control_client_needs_orchestration_to_launch_a_command_and_scripting_to_create() {
        let (_home, host, server) = start();
        let mut control =
            HostClient::connect(server.endpoint(), &ClientHello::control("create-gate")).unwrap();
        let cwd = std::env::temp_dir().display().to_string();

        host.override_permissions(granted(true, false));
        for launching in [
            shell_create_params(),
            json!({"cwd": cwd, "command": "make"}),
            json!({"cwd": cwd, "prompt": "fix the build"}),
            json!({"cwd": cwd, "env": {"PROMPT_COMMAND": "date"}}),
        ] {
            let refused = control
                .call("session.create", launching.clone())
                .unwrap_err();
            assert_eq!(refused.code(), Some(ERR_METHOD_NOT_FOUND), "{launching}");
            assert!(
                refused.to_string().contains("PANEFLOW_IPC_ORCHESTRATION"),
                "{refused}"
            );
        }
        assert!(
            host.list(None).is_empty(),
            "a refused create launches no process"
        );

        host.override_permissions(granted(false, false));
        let refused = control
            .call("session.create", json!({"cwd": cwd}))
            .unwrap_err();
        assert!(
            refused.to_string().contains("PANEFLOW_IPC_SCRIPTING"),
            "{refused}"
        );
        assert!(host.list(None).is_empty());

        host.override_permissions(granted(true, true));
        let created = control
            .call("session.create", shell_create_params())
            .unwrap();
        let session = SessionId::parse(created["session"].as_str().unwrap()).unwrap();
        assert_eq!(host.list(None).len(), 1);

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_status_line_event_is_published_without_touching_the_session_hook_state() {
        let (_home, host, server) = start();
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let subscription = host.follow_agents();
        let mut hook =
            HostClient::connect(server.endpoint(), &ClientHello::control("paneflow-ai-hook"))
                .unwrap();
        let rate_limits = json!({
            "five_hour": {"used_percentage": 13, "resets_at": 1_793_492_400},
            "seven_day": {"used_percentage": 59, "resets_at": 1_793_527_200}
        });
        let ack = hook
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": session,
                    "kind": "status_line",
                    "tool": "claude",
                    "emitted_at_ms": 1_793_481_752_042_u64,
                    "hook_payload": {
                        "session_id": "b08fea1d-0871-4dd1-acbb-f05e3b9d348b",
                        "config_dir": "/home/u/.claude-work",
                        "rate_limits": rate_limits,
                        "received_at_ms": 1_793_481_752_042_u64,
                    },
                }),
            )
            .unwrap();
        assert_eq!(ack, json!({"accepted": true}));
        let frame = std::iter::from_fn(|| {
            subscription
                .frames
                .recv_timeout(std::time::Duration::from_secs(2))
                .ok()
        })
        .find(|frame| frame["type"] == crate::host::PLAN_LIMITS_FRAME)
        .expect("a plan_limits frame on the agent bus");
        assert_eq!(frame["session"], json!(session));
        assert_eq!(frame["agent"], "claude");
        assert_eq!(frame["config_dir"], "/home/u/.claude-work");
        assert_eq!(frame["rate_limits"], rate_limits);
        assert_eq!(
            frame["provider_session_id"],
            "b08fea1d-0871-4dd1-acbb-f05e3b9d348b"
        );
        assert!(frame["received_at_ms"].as_u64().is_some());
        let manifest = host.inspect(&session).unwrap().manifest;
        assert!(
            manifest.last_hook.is_none(),
            "a status line is not a lifecycle hook"
        );
        assert_eq!(manifest.hook_revision, 0);

        let unknown = hook
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": SessionId::new(),
                    "kind": "status_line",
                    "hook_payload": {"config_dir": "/c", "rate_limits": null},
                }),
            )
            .unwrap_err();
        assert!(unknown.to_string().contains("not known"), "{unknown}");
        let malformed = hook
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": session,
                    "kind": "status_line",
                    "hook_payload": {"config_dir": "/c", "rate_limits": [1]},
                }),
            )
            .unwrap_err();
        assert!(malformed.to_string().contains("rate_limits"), "{malformed}");
        let oversized = hook
            .call(
                METHOD_AGENT_EVENT,
                json!({
                    "session": session,
                    "kind": "status_line",
                    "hook_payload": {
                        "config_dir": "/c",
                        "rate_limits": {"padding": "x".repeat(4096)},
                    },
                }),
            )
            .unwrap_err();
        assert!(oversized.to_string().contains("exceeds"), "{oversized}");

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn an_ungated_agent_event_from_a_previous_generation_is_refused() {
        let (_home, host, server) = start();
        host.override_permissions(granted(false, false));
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        host.stop(&session, None).unwrap();
        let restarted = host.restart(&session, None).unwrap();
        assert_eq!(
            restarted.manifest.generation,
            SessionGeneration::FIRST.next()
        );
        let mut hook =
            HostClient::connect(server.endpoint(), &ClientHello::control("stale-hook")).unwrap();
        let event = |generation: u64| {
            json!({
                "session": session,
                "runtime_generation": generation,
                "kind": "ai.prompt_submit",
                "tool": "claude",
                "hook_payload": {"hook_event_name": "UserPromptSubmit"},
            })
        };

        let stale = hook.call(METHOD_AGENT_EVENT, event(1)).unwrap();
        assert_eq!(stale["accepted"], false);
        assert_eq!(
            stale["reason"],
            "the event names a generation this session has left"
        );
        assert!(host.inspect(&session).unwrap().manifest.last_hook.is_none());

        let live = hook.call(METHOD_AGENT_EVENT, event(2)).unwrap();
        assert_eq!(
            live["accepted"], true,
            "no permission gates the hook ingress"
        );

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_pane_writes_only_inside_its_workspace_unless_scope_all_is_granted() {
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        host.override_permissions(granted(true, false));
        let mine = WorkspaceId::new();
        let theirs = WorkspaceId::new();
        let mut sessions = Vec::new();
        for workspace in [&mine, &mine, &theirs] {
            let created = host
                .create(serde_json::from_value(shell_in(workspace)).unwrap())
                .unwrap();
            sessions.push((created.manifest.session, created.manifest.generation));
        }
        let (caller, neighbor, foreign) = (&sessions[0].0, &sessions[1].0, &sessions[2]);
        let transport = host_transport(server.endpoint(), "scope-write-test");
        let send = |target: &SessionId, text: &str, extra: Value| {
            let mut params =
                json!({"session": target, "text": text, "submit": true, "scope_session": caller});
            if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
                params.extend(extra.clone());
            }
            transport.call("surface.send_text", params)
        };

        send(neighbor, "echo pf-same-workspace", json!({}))
            .expect("a pane writes into its own workspace");
        assert!(text_shows(&host, neighbor, "pf-same-workspace"));

        let refused = send(&foreign.0, "echo pf-cross-refused", json!({}))
            .expect_err("a pane cannot write into another workspace");
        assert!(refused.contains(&theirs.to_string()), "{refused}");
        assert!(refused.contains("--scope all"), "{refused}");
        assert!(refused.contains("ipc.orchestration"), "{refused}");
        assert!(!refused.contains("PANEFLOW_MCP_SCOPE"), "{refused}");
        assert!(!refused.contains("PANEFLOW_IPC_"), "{refused}");
        let relayed = pane_write(&transport, caller, &foreign.0, "echo pf-cross-relay")
            .expect_err("pane.write honors the same scope");
        assert!(relayed.contains(&theirs.to_string()), "{relayed}");
        assert!(
            relayed.contains("ipc.orchestration") && relayed.contains("--scope all"),
            "{relayed}"
        );
        assert!(!relayed.contains("PANEFLOW_MCP_SCOPE"), "{relayed}");
        let raw_input = transport
            .call(
                "session.input",
                json!({
                    "session": foreign.0,
                    "generation": foreign.1,
                    "data": protocol::encode_data(b"echo pf-cross-input"),
                    "scope_session": caller,
                }),
            )
            .expect_err("session.input honors the same scope");
        assert!(raw_input.contains("--scope all"), "{raw_input}");

        let ungranted = send(&foreign.0, "echo pf-scope-all", json!({"scope": "all"}))
            .expect_err("scope all needs orchestration");
        assert!(
            ungranted.contains("ipc.orchestration") && !ungranted.contains("PANEFLOW_IPC_"),
            "{ungranted}"
        );

        host.override_permissions(granted(true, true));
        send(&foreign.0, "echo pf-scope-all", json!({"scope": "all"}))
            .expect("scope all with orchestration crosses workspaces");
        assert!(text_shows(&host, &foreign.0, "pf-scope-all"));

        let unknown = transport
            .call(
                "surface.send_text",
                json!({"session": neighbor, "text": "echo pf-unknown", "scope_session": SessionId::new()}),
            )
            .expect_err("an unknown caller session is refused");
        assert!(unknown.contains("unknown caller session"), "{unknown}");

        transport
            .call(
                "surface.send_text",
                json!({"session": foreign.0, "text": "echo pf-outside-any-pane", "submit": true}),
            )
            .expect("a caller outside every pane keeps the instance scope");
        assert!(text_shows(&host, &foreign.0, "pf-outside-any-pane"));
        let foreign_text = host.text(&foreign.0).unwrap().text;
        assert!(!foreign_text.contains("pf-cross-refused"));
        assert!(!foreign_text.contains("pf-cross-input"));

        for (session, _) in &sessions {
            host.stop(session, None).unwrap();
        }
        server.stop().unwrap();
    }

    #[test]
    fn a_host_deferred_submit_waits_for_the_paste_echo_within_the_desktop_budget() {
        use paneflow_ipc_client::IpcTransport;

        let (_home, host, server) = start();
        host.override_permissions(granted(true, true));
        let session = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let transport = host_transport(server.endpoint(), "submit-test");
        let started = Instant::now();
        let reply = transport
            .call(
                "surface.send_text",
                json!({"session": session, "text": "echo pf-deferred", "submit": true, "paste": true}),
            )
            .unwrap();
        let elapsed = started.elapsed();
        let floor = host.submit_paste_delay();
        assert_eq!(reply["submit_mode"], "deferred_paste_cr", "{reply}");
        assert!(
            elapsed >= floor,
            "the CR never precedes the floor: {elapsed:?}"
        );
        assert!(
            elapsed
                < floor
                    + paneflow_ipc_client::send_text::SUBMIT_ECHO_EXTRA
                    + Duration::from_secs(2),
            "the CR waits at most floor + 500 ms for the echo: {elapsed:?}"
        );
        assert!(text_shows(&host, &session, "pf-deferred"));

        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    fn pane_write(
        agent: &impl paneflow_ipc_client::IpcTransport,
        source: &SessionId,
        target: &SessionId,
        text: &str,
    ) -> Result<Value, String> {
        agent.call(
            crate::agent_write::METHOD_PANE_WRITE,
            json!({"source_session": source, "session": target, "text": text}),
        )
    }

    #[test]
    fn no_method_a_control_client_can_reach_grants_a_write_approval() {
        use crate::agent_write::{Admission, AgentOccurrence};

        let (_home, host, server) = start();
        host.override_permissions(granted(true, true));
        let occurrence = |pid| AgentOccurrence {
            session: SessionId::new(),
            generation: SessionGeneration::FIRST,
            pid,
            started_at: Some(1),
        };
        use paneflow_wire::link::{Link, LinkEvent, LinkHello};
        let (watcher, events) = Link::open_with_channel(
            server.endpoint(),
            LinkHello::new("app", "approval-observer", env!("CARGO_PKG_VERSION")),
        )
        .unwrap();
        let initial = watcher.follow(METHOD_APPROVAL_FOLLOW, json!({})).unwrap();
        assert_eq!(initial["pending"], json!([]));
        let next_pending = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let LinkEvent::Event {
                    event_type,
                    mut payload,
                } = events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap()
                    && event_type == METHOD_APPROVAL_FOLLOW
                    && payload["type"] == "approvals"
                {
                    break payload["pending"].take();
                }
            }
        };
        let (source, target) = (occurrence(10), occurrence(20));
        let now = Instant::now();
        let Admission::Pending { id } =
            host.write_approvals()
                .admit(&source, &target, "conductor", "worker", now)
        else {
            panic!("a first write asks the human");
        };

        let mut control =
            HostClient::connect(server.endpoint(), &ClientHello::control("hostile-agent")).unwrap();
        assert_eq!(next_pending()[0]["id"], id);
        let allow = json!({"id": id, "decision": "allow"});
        for (method, params) in [
            (METHOD_APPROVAL_DECIDE, allow.clone()),
            (
                "client.follow",
                json!({"method": METHOD_APPROVAL_FOLLOW, "params": {}}),
            ),
        ] {
            let refused = control.call(method, params).unwrap_err();
            assert_eq!(
                refused.code(),
                Some(paneflow_api::principal::ERR_PRINCIPAL_REFUSED),
                "{method}"
            );
        }
        for method in crate::control::CONTROL_METHODS
            .iter()
            .chain(crate::control::CONTROLLER_ONLY_METHODS)
            .chain(&[
                "session.input",
                "session.create",
                "agent.event",
                "agent.snapshot",
            ])
        {
            let _ = control.call(method, allow.clone());
        }
        assert_eq!(
            host.write_approvals().snapshot(now)["pending"][0]["id"],
            id,
            "no control method decided the request"
        );

        let mut window =
            HostClient::connect(server.endpoint(), &ClientHello::local("paneflow-desktop"))
                .unwrap();
        window.call(METHOD_APPROVAL_DECIDE, allow).unwrap();
        assert_eq!(next_pending(), json!([]));
        watcher.close();
        assert_eq!(
            host.write_approvals()
                .admit(&source, &target, "conductor", "worker", now),
            Admission::Approved
        );
        server.stop().unwrap();
    }

    #[test]
    fn a_blocked_target_receives_nothing_and_the_error_names_the_human_decision() {
        let (_home, host, server) = start();
        let workspace = WorkspaceId::new();
        let source = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap()
            .manifest
            .session;
        let created = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap();
        let target = created.manifest.session;
        host.test_projections
            .set(vec![json!({
                "session": target,
                "generation": created.manifest.generation,
                "state_seq": 3,
                "runtime_id": "com.anthropic.claude-code",
                "activity": {"state": "waiting_for_input", "message": "Allow Bash?"}
            })])
            .unwrap();
        let agent = host_transport(server.endpoint(), "paneflow-write-test");

        let refused = pane_write(&agent, &source, &target, "echo pf-should-not-land")
            .expect_err("a blocked target is refused");
        assert!(
            refused.contains("waiting for a human decision"),
            "{refused}"
        );
        assert!(refused.contains("Allow Bash?"), "{refused}");
        assert_eq!(
            host.write_approvals().snapshot(Instant::now())["pending"],
            json!([]),
            "a refused write opens no approval request"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !host
                .text(&target)
                .unwrap()
                .text
                .contains("pf-should-not-land")
        );

        host.stop(&source, None).unwrap();
        host.stop(&target, None).unwrap();
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_writes_into_another_pane_only_once_the_window_allows_the_pair() {
        let (_home, host, server) = start();
        host.override_permissions(granted(false, false));
        let workspace = WorkspaceId::new();
        let source = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap()
            .manifest
            .session;
        let mut pasting = shell_in(&workspace);
        pasting["args"] = json!(["-c", "printf '\\033[?2004h'; exec cat"]);
        let target = host
            .create(serde_json::from_value(pasting).unwrap())
            .unwrap()
            .manifest
            .session;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !host.bracketed_paste_enabled(&target).unwrap() {
            assert!(
                Instant::now() < deadline,
                "the target never enabled bracketed paste"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let agent = host_transport(server.endpoint(), "paneflow-write-test");

        let own = pane_write(&agent, &source, &source, "hi").expect_err("no self write");
        assert!(own.contains("its own pane"), "{own}");
        assert_eq!(
            host.write_approvals().snapshot(Instant::now())["pending"],
            json!([]),
            "a self write is refused without a request"
        );

        let lonely = pane_write(&agent, &source, &target, "pf-first").unwrap();
        assert_eq!(lonely["status"], "no_window", "{lonely}");
        assert!(
            lonely["message"]
                .as_str()
                .unwrap()
                .contains("no Paneflow window")
        );

        let mut window =
            HostClient::connect(server.endpoint(), &ClientHello::local("paneflow-desktop"))
                .unwrap();
        let shown = window
            .call(
                "client.follow",
                json!({"method": METHOD_APPROVAL_FOLLOW, "params": {}}),
            )
            .unwrap();
        let request = &shown["pending"][0];
        assert_eq!(request["source_session"], json!(source));
        assert_eq!(request["target_session"], json!(target));
        let id = request["id"].as_u64().unwrap();

        let waiting = pane_write(&agent, &source, &target, "pf-first").unwrap();
        assert_eq!(waiting["status"], "approval_pending", "{waiting}");
        assert_eq!(waiting["request"], id, "a retry joins the same request");
        assert!(!host.text(&target).unwrap().text.contains("pf-first"));

        let mut decider =
            HostClient::connect(server.endpoint(), &ClientHello::local("paneflow-desktop"))
                .unwrap();
        decider
            .call(
                METHOD_APPROVAL_DECIDE,
                json!({"id": id, "decision": "allow"}),
            )
            .unwrap();

        let written =
            pane_write(&agent, &source, &target, "pf-run \x1b[201~the\x07 tests").unwrap();
        assert_eq!(written["status"], "written", "{written}");
        assert!(text_shows(&host, &target, "[Paneflow: message from"));
        assert!(text_shows(&host, &target, "pf-run the tests"));

        let oversized = pane_write(&agent, &source, &target, &"x".repeat(16 * 1024 + 1))
            .expect_err("16 KiB is the relay cap");
        assert!(oversized.contains("16384"), "{oversized}");

        let limited = (0..10)
            .map(|round| pane_write(&agent, &source, &target, &format!("pf-burst-{round}")))
            .find_map(Result::err)
            .expect("a burst past three writes is rate limited");
        assert!(limited.contains("rate limited"), "{limited}");

        host.stop(&source, None).unwrap();
        host.stop(&target, None).unwrap();
        server.stop().unwrap();
    }
    #[test]
    fn peer_classify_answers_only_a_caller_identified_outside_every_pane() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            Path::new("classify-callers"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let params = json!({"pid": std::process::id(), "started_at": 0});
        let refused = [
            (
                Principal::Pane {
                    session: "s".into(),
                    workspace: None,
                },
                paneflow_api::principal::REASON_PRINCIPAL_REFUSED,
            ),
            (
                Principal::Unverified {
                    reason: "the parent chain is too long".into(),
                },
                paneflow_api::authorize::REASON_UNVERIFIED_CALLER,
            ),
        ];
        for (caller, reason) in refused {
            let envelope = classify_for(&host, &caller, &json!(1), &params);
            assert_eq!(
                envelope["error"]["data"]["reason"], reason,
                "{caller:?}: {envelope}"
            );
        }
        for caller in [Principal::Window, Principal::Worker, Principal::External] {
            let envelope = classify_for(&host, &caller, &json!(1), &params);
            assert_eq!(envelope["result"]["stale"], true, "{caller:?}: {envelope}");
        }
    }

    #[test]
    fn host_status_answers_once_its_exited_sessions_outgrow_one_control_frame() {
        let (_home, host, server) = start();
        let hello = ClientHello::local("paneflow-host-test");
        let mut client = HostClient::connect(server.endpoint(), &hello).unwrap();
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q", "/D", "/C", "exit"]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", vec!["-c", "exit 0"]);
        let params = json!({
            "shell": shell,
            "args": args,
            "cwd": std::env::temp_dir().display().to_string(),
            "cols": 80,
            "rows": 24,
        });
        const SESSIONS: usize = 2 * crate::host::INACTIVE_ROWS_PER_WORKSPACE + 1;
        for _ in 0..SESSIONS {
            host.create(serde_json::from_value(params.clone()).unwrap())
                .unwrap();
        }
        let report_rows = |host: &SessionHost| {
            let report = host.resource_report();
            let unreleased = report
                .sessions
                .iter()
                .filter(|row| row.runtime.is_some())
                .count();
            (
                report.live_runtimes + unreleased,
                report.sessions.len() + report.sessions_omitted,
            )
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while report_rows(&host).0 > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the sessions never exited"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(report_rows(&host).1, SESSIONS);

        let status = client.call("host.status", json!({})).unwrap();

        let listed = status["resources"]["sessions"].as_array().unwrap().len() as u64;
        let omitted = status["resources"]["sessions_omitted"].as_u64().unwrap();
        assert_eq!(listed + omitted, SESSIONS as u64);
        assert!(
            listed <= crate::host::INACTIVE_ROWS_PER_WORKSPACE as u64 && omitted > 0,
            "{listed} rows, {omitted} omitted"
        );
        server.stop().unwrap();
    }

    fn control_hello() -> Value {
        paneflow_wire::client::hello(1, 1, None)
    }

    fn open_control(endpoint: &Path) -> paneflow_wire::client::Control {
        match paneflow_wire::client::Control::open(endpoint, &control_hello(), WRITE_DEADLINE)
            .unwrap()
        {
            paneflow_wire::client::Opened::Welcome(control) => *control,
            _ => panic!("the host endpoint did not welcome a control client"),
        }
    }

    #[test]
    fn the_host_endpoint_refuses_a_line_client_and_serves_both_api_lanes() {
        let (_home, host, server) = start();
        let hello = br#"{"jsonrpc":"2.0","id":1,"method":"host.hello","params":{"client":"paneflow-host-test","protocol":1}}
{"jsonrpc":"2.0","id":2,"method":"session.create","params":{}}
"#;
        refuses_a_line_client(&line_client_answer(server.endpoint(), hello));
        assert!(host.list(None).is_empty(), "the old client ran nothing");

        let mut control = open_control(server.endpoint());
        assert_eq!(control.welcome["protocol"], "paneflow.control.v1");
        let on_control = control.call(METHOD_WHOAMI, json!({})).unwrap();
        let on_whoami = on_control["payload"].clone();
        assert_eq!(on_whoami["principal"], "external", "{on_control}");
        let status = control.call("host.status", json!({})).unwrap();
        assert!(
            status["payload"]["resources"].is_object(),
            "host.status answered {status}"
        );

        let on_call = paneflow_wire::client::call_once(
            server.endpoint(),
            &json!({"api_revision": 1, "method": METHOD_WHOAMI, "payload": {}}),
            WRITE_DEADLINE,
        )
        .unwrap();
        assert_eq!(on_call.status, 200);
        assert_eq!(on_call.json().unwrap()["payload"], on_whoami);
        server.stop().unwrap();
    }

    #[test]
    fn an_outside_resume_is_refused_the_same_way_on_both_api_lanes() {
        let (_home, host, server) = start();
        let mut params = shell_create_params();
        params["resume"] = json!({"program": "claude", "args": []});

        let mut control = open_control(server.endpoint());
        let on_control = control.call("session.create", params.clone()).unwrap();
        assert_eq!(
            on_control["error"]["message"],
            "session.create with resume belongs to the Paneflow window; this caller is identified as external",
            "{on_control}"
        );
        assert_eq!(on_control["error"]["code"], "refused", "{on_control}");
        assert_eq!(
            on_control["error"]["data"]["reason"], "principal_refused",
            "{on_control}"
        );
        assert!(host.list(None).is_empty());
        let on_call = paneflow_wire::client::call_once(
            server.endpoint(),
            &json!({"api_revision": 1, "method": "session.create", "payload": params}),
            WRITE_DEADLINE,
        )
        .unwrap();
        let body = on_call.json().unwrap();
        assert_eq!(body["error"], on_control["error"]);
        assert_eq!(
            u64::from(on_call.status),
            body["error"]["status"].as_u64().unwrap()
        );
        server.stop().unwrap();
    }

    #[test]
    fn a_second_server_on_a_held_endpoint_refuses_to_start_and_names_it() {
        let (_home, _host, server) = start();
        let refused = bind_owner_only(server.endpoint(), "paneflow-host")
            .expect_err("a held endpoint is refused");
        assert_eq!(refused.kind(), io::ErrorKind::AddrInUse, "{refused}");
        assert!(
            refused
                .to_string()
                .contains(&server.endpoint().display().to_string()),
            "{refused}"
        );
        server.stop().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_served_named_pipe_grants_access_to_its_owner_only() {
        use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let (_home, _host, server) = start();
        let pipe =
            DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path(server.endpoint().as_os_str())
                .unwrap();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let read = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(read, 0, "GetSecurityInfo failed with {read}");
        let mut text: *mut u16 = std::ptr::null_mut();
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(converted, 0);
        let sddl = unsafe { widestring::U16CStr::from_ptr_str(text) }.to_string_lossy();
        unsafe {
            LocalFree(text.cast());
            LocalFree(descriptor);
        }
        let aces: Vec<&str> = sddl
            .split('(')
            .skip(1)
            .map(|ace| ace.trim_end_matches(')'))
            .collect();
        assert!(!aces.is_empty(), "the pipe has no ACE: {sddl}");
        for ace in &aces {
            let fields: Vec<&str> = ace.split(';').collect();
            assert_eq!(fields.len(), 6, "{sddl}");
            assert_eq!(fields[0], "A", "{sddl}");
            assert_eq!(fields[5], "OW", "a trustee other than the owner: {sddl}");
        }
        drop(pipe);
        server.stop().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_client_over_smb_is_refused_by_the_served_pipe() {
        use interprocess::os::windows::named_pipe::{
            DuplexPipeStream, PipeListenerOptions, pipe_mode,
        };
        let (_home, _host, server) = start();
        let served = server.endpoint().display().to_string();
        let name = served.trim_start_matches(r"\\.\pipe\").to_string();

        let control_path = format!(r"\\.\pipe\{name}-smb-control");
        let control = PipeListenerOptions::new()
            .path(control_path.as_str())
            .accept_remote(true)
            .nonblocking(true)
            .create_duplex::<pipe_mode::Bytes>()
            .unwrap();
        let over_smb = |pipe: &str| {
            DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path(
                format!(r"\\localhost\pipe\{pipe}").as_str(),
            )
        };
        let client = match over_smb(&format!("{name}-smb-control")) {
            Ok(client) => client,
            Err(error) => {
                eprintln!(
                    "SKIPPED: this machine does not serve named pipes over SMB on localhost ({error}); the refusal is unproven here"
                );
                return;
            }
        };
        control.accept().expect("accept the SMB control connection");
        drop(client);
        let refused = over_smb(&name);
        assert!(
            refused.is_err(),
            "a client over SMB opened the host pipe that a local client opens"
        );
        server.stop().unwrap();
    }

    #[test]
    fn a_caller_inside_the_server_reads_the_same_creation_error_as_a_socket_caller() {
        let (_home, host, server) = start();
        let mut refused = shell_create_params();
        refused["args"] = json!(vec!["a"; 4096]);
        let hello = ClientHello::local("paneflow-serve-launch");
        let over_socket = HostClient::connect(server.endpoint(), &hello)
            .unwrap()
            .call("session.create", refused.clone())
            .expect_err("too many launch arguments");
        let in_process = HostClient::in_process(Arc::clone(&host), &hello)
            .unwrap()
            .call("session.create", refused)
            .expect_err("too many launch arguments");
        assert_eq!(in_process.to_string(), over_socket.to_string());
        assert_eq!(in_process.code(), Some(ERR_INVALID_PARAMS), "{in_process}");
        let created = HostClient::in_process(Arc::clone(&host), &hello)
            .unwrap()
            .call("session.create", shell_create_params())
            .expect("a caller inside the server creates a session");
        assert_eq!(created["live"], true, "{created}");
        server.stop().unwrap();
    }

    fn whoami_as(endpoint: &Path, kind: &str) -> Value {
        let mut hello = control_hello();
        hello["client"]["kind"] = json!(kind);
        match paneflow_wire::client::Control::open(endpoint, &hello, WRITE_DEADLINE).unwrap() {
            paneflow_wire::client::Opened::Welcome(mut control) => {
                control.call(METHOD_WHOAMI, json!({})).unwrap()["payload"].clone()
            }
            _ => panic!("the host endpoint did not welcome a control client"),
        }
    }

    #[test]
    fn a_genuine_app_client_on_api_control_is_the_window_and_any_other_client_is_external() {
        let (_home, host, server) = start();
        assert!(
            host.genuine_callers()
                .provenance_of_executable(std::env::current_exe().ok().as_deref())
                .is_genuine()
        );
        assert_eq!(whoami_as(server.endpoint(), "app")["principal"], "window");
        assert_eq!(whoami_as(server.endpoint(), "cli")["principal"], "external");
        server.stop().unwrap();
    }

    fn pane_control(endpoint: &Path) -> paneflow_wire::client::Control {
        let mut hello = control_hello();
        hello["client"]["kind"] = json!("app");
        match paneflow_wire::client::Control::open(endpoint, &hello, WRITE_DEADLINE).unwrap() {
            paneflow_wire::client::Opened::Welcome(control) => *control,
            _ => panic!("the pane endpoint did not welcome a control client"),
        }
    }

    #[test]
    fn a_pane_endpoint_refuses_a_line_client_with_400_and_runs_nothing() {
        let (home, host, server) = start();
        let workspace = WorkspaceId::new();
        let caller = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap()
            .manifest
            .session;
        let served = Arc::clone(&host);
        let serve: crate::pane_endpoint::ServeConnection =
            Arc::new(move |connection, principal| {
                serve_pane_connection(Arc::clone(&served), connection, principal);
            });
        let listener = crate::pane_endpoint::PaneListener::open(
            home.path(),
            crate::pane_endpoint::PaneIdentity {
                session: caller.to_string(),
                workspace: Some(workspace.to_string()),
            },
            serve,
        )
        .unwrap();
        let mut frame = serde_json::to_vec(&protocol::request(
            1,
            "session.create",
            shell_in(&workspace),
        ))
        .unwrap();
        frame.push(b'\n');

        refuses_a_line_client(&line_client_answer(listener.endpoint(), &frame));
        assert_eq!(
            host.list(None).len(),
            1,
            "the old client created no session"
        );

        drop(listener);
        host.stop(&caller, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_pane_endpoint_speaks_api_control_as_its_pane_whatever_the_client_claims() {
        let (home, host, server) = start();
        host.override_permissions(granted(false, false));
        let workspace = WorkspaceId::new();
        let caller = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap()
            .manifest
            .session;
        let neighbor = host
            .create(serde_json::from_value(shell_in(&workspace)).unwrap())
            .unwrap()
            .manifest
            .session;
        let served = Arc::clone(&host);
        let serve: crate::pane_endpoint::ServeConnection =
            Arc::new(move |connection, principal| {
                serve_pane_connection(Arc::clone(&served), connection, principal);
            });
        let listener = crate::pane_endpoint::PaneListener::open(
            home.path(),
            crate::pane_endpoint::PaneIdentity {
                session: caller.to_string(),
                workspace: Some(workspace.to_string()),
            },
            serve,
        )
        .unwrap();
        let watch = host.write_approvals().watch();
        let mut control = pane_control(listener.endpoint());

        let whoami = control.call(METHOD_WHOAMI, json!({})).unwrap();
        assert_eq!(whoami["payload"]["principal"], "pane", "{whoami}");
        assert_eq!(whoami["payload"]["session"], caller.to_string(), "{whoami}");

        let sent = control
            .call(
                "surface.send_text",
                json!({"session": neighbor, "text": "echo pf-no-grant"}),
            )
            .unwrap();
        assert!(sent.get("error").is_some(), "{sent}");
        assert_eq!(sent["error"]["data"]["reason"], "gate_closed", "{sent}");

        let wait = Instant::now() + Duration::from_secs(30);
        let written = loop {
            let written = control
                .call(
                    crate::agent_write::METHOD_PANE_WRITE,
                    json!({"source_session": caller, "session": neighbor, "text": "pf-relay"}),
                )
                .unwrap();
            if written["payload"]["status"].is_string() || Instant::now() > wait {
                break written;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(
            written["payload"]["status"], "approval_pending",
            "{written}"
        );
        let prompt = watch
            .frames
            .recv_timeout(Duration::from_secs(30))
            .expect("the window sees the approval prompt");
        assert!(prompt.to_string().contains(&caller.to_string()), "{prompt}");

        let read = control
            .call("surface.read", json!({"session": neighbor}))
            .unwrap();
        let text = read["payload"]["text"].as_str().unwrap_or_default();
        assert!(text.contains("<untrusted_terminal_output"), "{read}");

        drop(listener);
        host.stop(&caller, None).unwrap();
        host.stop(&neighbor, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_launch_refused_a_directory_a_live_pane_holds_leaves_that_pane_its_endpoint() {
        let (home, host, server) = start();
        let live = crate::SessionId::parse("0b5f3c1e-7d1a-4f0e-9a4b-2c8d6e1f3a5b").unwrap();
        let aimed = crate::SessionId::parse("d4e3cc6a-bf33-727d-6682-21932bf2f92b").unwrap();
        let endpoint = paneflow_home::pane_endpoint_path(home.path(), live.as_str());
        host.share_one_pane_endpoint(endpoint.clone());
        host.open_pane_endpoint(&live, None, 0).unwrap();
        let not_created_by_the_launch = paneflow_home::pane_dir_in(home.path(), aimed.as_str());
        std::fs::create_dir_all(&not_created_by_the_launch).unwrap();
        let cwd = tempfile::tempdir().unwrap();
        for attempt in 0..2 {
            let mut request = shell_create_params();
            request["cwd"] = json!(cwd.path());
            request["session"] = json!(aimed);
            request["sandbox"] = json!(true);
            let refused = if attempt == 0 {
                host.create(serde_json::from_value(request).unwrap())
            } else {
                host.restart(&aimed, None)
            };
            match refused {
                Err(crate::HostError::SpawnFailed { reason, .. }) => assert!(
                    reason.contains("cannot create the sandboxed pane's endpoint"),
                    "{reason}"
                ),
                other => panic!("a held endpoint must refuse the launch: {other:?}"),
            }
            let whoami = pane_control(&endpoint)
                .call(METHOD_WHOAMI, json!({}))
                .unwrap();
            assert_eq!(whoami["payload"]["session"], live.as_str(), "{whoami}");
            assert!(not_created_by_the_launch.exists());
        }
        host.close_pane_endpoint(&live);
        server.stop().unwrap();
    }

    fn sandbox_stand_in_helper(dir: &Path) -> PathBuf {
        #[cfg(windows)]
        let (name, script) = (
            "paneflow-server.cmd",
            "@echo off\r\n:next\r\nif \"%~1\"==\"--\" goto run\r\nshift\r\ngoto next\r\n:run\r\nshift\r\n%1 %2 %3 %4\r\n",
        );
        #[cfg(unix)]
        let (name, script) = (
            "paneflow-server",
            "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        );
        let helper = dir.join(name);
        std::fs::write(&helper, script).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        helper
    }

    #[derive(Debug, Default)]
    struct ExitNotice {
        held: bool,
        released: bool,
        settled: bool,
    }

    #[derive(Default)]
    struct HeldExitNotice {
        state: std::sync::Mutex<ExitNotice>,
        changed: std::sync::Condvar,
    }

    impl HeldExitNotice {
        fn hold_the_exit_of(self: &Arc<Self>, host: &Arc<SessionHost>, session: &SessionId) {
            let gate = Arc::clone(self);
            let weak = Arc::downgrade(host);
            let session = session.clone();
            host.set_barrier(Arc::new(move |point| match point {
                crate::host::Barrier::ManifestPersist => {
                    let exited = weak
                        .upgrade()
                        .and_then(|host| host.inspect(&session).ok())
                        .is_some_and(|summary| {
                            matches!(summary.manifest.lifecycle, SessionLifecycle::Exited { .. })
                        });
                    if exited {
                        gate.wait_for(|state| {
                            state.held = true;
                            state.released
                        });
                    }
                }
                crate::host::Barrier::ExitSettled => {
                    gate.wait_for(|state| {
                        state.settled = true;
                        true
                    });
                }
                _ => {}
            }));
        }

        fn wait_for(&self, mut ready: impl FnMut(&mut ExitNotice) -> bool) {
            let mut state = self.state.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let done = ready(&mut state);
                self.changed.notify_all();
                if done {
                    return;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "the exit notice never moved: {state:?}");
                state = self.changed.wait_timeout(state, left).unwrap().0;
            }
        }
    }

    #[test]
    fn a_late_exit_notice_leaves_a_restarted_pane_its_endpoint_and_its_sandbox() {
        replace_a_sandboxed_pane_while_its_exit_notice_is_held(|host, request| {
            host.restart(request.session.as_ref().unwrap(), None)
                .unwrap();
        });
    }

    #[test]
    fn a_late_exit_notice_leaves_a_pane_created_again_under_its_id_its_endpoint_and_its_sandbox() {
        replace_a_sandboxed_pane_while_its_exit_notice_is_held(|host, request| {
            host.remove(request.session.as_ref().unwrap()).unwrap();
            host.create(request.clone()).unwrap();
        });
    }

    fn replace_a_sandboxed_pane_while_its_exit_notice_is_held(
        replace: impl Fn(&SessionHost, &crate::CreateSession),
    ) {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({"shell_integration": false, "ipc": {"orchestration": true}}).to_string(),
        )
        .unwrap();
        let endpoint = test_endpoint(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint).unwrap();
        let tools = tempfile::tempdir().unwrap();
        host.use_sandbox_helper(sandbox_stand_in_helper(tools.path()));
        let session = crate::SessionId::new();
        let mut request = shell_in(&WorkspaceId::new());
        request["session"] = json!(session);
        request["sandbox"] = json!(true);
        request["cwd"] = json!(tools.path());
        let request: crate::CreateSession = serde_json::from_value(request).unwrap();
        match host.create(request.clone()) {
            Ok(_) => {}
            Err(crate::HostError::SpawnFailed { reason, .. }) if cfg!(target_os = "linux") => {
                assert!(
                    std::env::var_os("PANEFLOW_SANDBOX_REQUIRED")
                        .is_none_or(|required| required != "1"),
                    "PANEFLOW_SANDBOX_REQUIRED=1 and the sandbox did not start: {reason}"
                );
                assert!(reason.contains("bwrap"), "{reason}");
                eprintln!("skipped: bwrap could not start the sandbox here: {reason}");
                server.stop().unwrap();
                return;
            }
            Err(error) => panic!("unexpected launch error: {error}"),
        }
        let gate = Arc::new(HeldExitNotice::default());
        gate.hold_the_exit_of(&host, &session);
        host.input(&session, None, b"exit\r\n".to_vec()).unwrap();
        gate.wait_for(|state| state.held);

        replace(&host, &request);
        gate.wait_for(|state| {
            state.released = true;
            state.settled
        });

        assert!(host.inspect(&session).unwrap().live);
        assert!(
            host.pane_endpoint_open(&session),
            "the notice of the launch that ended closed the endpoint of the one that replaced it"
        );
        let pane_endpoint = paneflow_home::pane_endpoint_path(home.path(), session.as_str());
        let mut pane = pane_control(&pane_endpoint);
        let created = pane
            .call(
                "session.create",
                json!({
                    "shell": request.shell,
                    "args": request.args,
                    "cwd": request.cwd,
                    "sandbox": false
                }),
            )
            .unwrap();
        let child = crate::SessionId::parse(
            created["payload"]["session"]
                .as_str()
                .unwrap_or_else(|| panic!("{created}")),
        )
        .unwrap();
        assert!(
            host.inspect(&child).unwrap().manifest.launch.sandbox,
            "{created}"
        );

        host.set_barrier(Arc::new(|_| {}));
        host.stop(&child, None).unwrap();
        host.stop(&session, None).unwrap();
        assert!(
            wait_until(Duration::from_secs(60), || !host
                .pane_endpoint_open(&session)),
            "the endpoint closes with the launch that holds it"
        );
        server.stop().unwrap();
    }

    fn cursor_keys_application_params() -> Value {
        #[cfg(windows)]
        let (shell, args) = (
            "powershell.exe",
            vec![
                "-NoProfile",
                "-Command",
                "[Console]::Write([char]27 + '[?1h'); Start-Sleep 60",
            ],
        );
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", vec!["-c", "printf '\\033[?1h'; sleep 60"]);
        json!({
            "shell": shell,
            "args": args,
            "cwd": std::env::temp_dir().display().to_string(),
            "cols": 80,
            "rows": 24,
        })
    }

    #[test]
    fn a_keystroke_is_encoded_with_the_modes_of_its_terminal() {
        let (_home, host, server) = start();
        let up = || crate::keystroke::parse("up").unwrap();
        let plain = host
            .create(serde_json::from_value(shell_create_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        let application = host
            .create(serde_json::from_value(cursor_keys_application_params()).unwrap())
            .unwrap()
            .manifest
            .session;
        assert_eq!(host.encode_key(&plain, None, up()).unwrap(), b"\x1b[A");
        let deadline = Instant::now() + Duration::from_secs(30);
        let encoded = loop {
            let encoded = host.encode_key(&application, None, up()).unwrap();
            if encoded == b"\x1bOA" || Instant::now() >= deadline {
                break encoded;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(encoded, b"\x1bOA", "{}", String::from_utf8_lossy(&encoded));
        assert_eq!(
            host.encode_key(&plain, None, crate::keystroke::parse("ctrl-c").unwrap())
                .unwrap(),
            b"\x03"
        );
        host.stop(&plain, None).unwrap();
        host.stop(&application, None).unwrap();
        server.stop().unwrap();
    }
}
