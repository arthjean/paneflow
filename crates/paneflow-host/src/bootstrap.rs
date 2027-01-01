use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use paneflow_config::schema::HostInstanceToken;
use paneflow_ipc_client::host_control::{FIRST_ANSWER_WINDOW, SHORTEST_PROBE, answer_windows};
use serde::{Deserialize, Serialize};

use crate::client::{HostClient, HostClientError};
use crate::endpoint::host_endpoint_path;
use crate::process::{ProcessIdentity, ProcessVerdict};
use crate::protocol::{ClientHello, HostIdentity, REQUEST_DEADLINE, SHUTDOWN_REPLY_WAIT};

pub const SERVER_EXECUTABLE_STEM: &str = "paneflow-server";
pub const SERVER_EXECUTABLE_FILE_NAME: &str = if cfg!(windows) {
    "paneflow-server.exe"
} else {
    "paneflow-server"
};
pub const LEGACY_HOST_EXECUTABLE_FILE_NAME: &str = if cfg!(windows) {
    "paneflow-host.exe"
} else {
    "paneflow-host"
};
pub const OWNER_LOCK_FILE_NAME: &str = "owner.lock";
pub const BOOTSTRAP_LOCK_FILE_NAME: &str = "bootstrap.lock";
const STARTUP_STEP_FILE_NAME: &str = "bootstrap.step.json";
const MAX_STARTUP_STEP_BYTES: u64 = 1024;
const STARTUP_STEP_RECHECK: Duration = Duration::from_millis(250);
pub const HOST_LOG_FILE_NAME: &str = "host.log";

const SECOND_LOG_FILE_NAME: &str = "host-2.log";
pub const MAINTAIN_INTEGRATIONS_FLAG: &str = "--maintain-integrations";
pub const STARTUP_WAIT: Duration = Duration::from_secs(10);

const LIVE_START_WAIT: Duration = Duration::from_secs(60);
const RESTORE_WAIT: Duration = Duration::from_secs(30);
const SHELL_RESTORE_WAIT: Duration = Duration::from_secs(5);
const STOP_STEP_RECHECK: Duration = Duration::from_secs(1);
pub const REPLACEMENT_WAIT: Duration = Duration::from_secs(60);
const REPLACEMENT_RECHECK: Duration = Duration::from_millis(500);
const LOCK_RETRY: Duration = Duration::from_millis(25);
const STOPPING_CLIENT: &str = "paneflow-desktop-bootstrap";
const IDLE_STOP_REPLY_WAIT: Duration = Duration::from_secs(10);
const IDLE_STOP_WAIT: Duration = Duration::from_secs(15);
const PACKAGE_DATE_TOLERANCE_MS: u64 = 1_000;
const FULL_QUEUE_RETRY: Duration = Duration::from_millis(25);
pub const PROBE_PATIENCE: Duration = crate::protocol::REQUEST_DEADLINE;
pub const MAX_INSTANCE_RECORD_BYTES: u64 = 64 * 1024;

#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;

#[derive(Debug, thiserror::Error)]
pub enum OwnerLockError {
    #[error("another paneflow-host already owns this state home (lock {0})")]
    Held(PathBuf),
    #[error("cannot take the host owner lock: {0}")]
    Io(#[from] io::Error),
}

struct HeldLock(File);

impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            log::warn!("paneflow-host: a lock is released only once every copy closes: {error}");
        }
    }
}

pub struct OwnerLock {
    _held: HeldLock,
}

impl OwnerLock {
    pub fn acquire(home: &Path, wait: Duration) -> Result<Self, OwnerLockError> {
        Self::acquire_at(
            &paneflow_home::host_dir_in(home).join(OWNER_LOCK_FILE_NAME),
            wait,
        )
    }

    pub fn acquire_at(path: &Path, wait: Duration) -> Result<Self, OwnerLockError> {
        let path = path.to_path_buf();
        let file = open_lock_file(&path)?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        _held: HeldLock(file),
                    });
                }
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => return Err(OwnerLockError::Held(path)),
                Err(TryLockError::Error(error)) => {
                    return Err(OwnerLockError::Io(naming("lock", &path, &error)));
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupStep {
    HeldElsewhere,
    AwaitingAnswer,
    StoppingPrevious,
    Starting,
    Restoring,
}

#[derive(Serialize, Deserialize)]
struct PublishedStep {
    step: StartupStep,
    #[serde(flatten)]
    holder: ProcessIdentity,
}

fn startup_step_path(home: &Path) -> PathBuf {
    paneflow_home::host_dir_in(home).join(STARTUP_STEP_FILE_NAME)
}

fn step_of_the_lock_holder(home: &Path) -> StartupStep {
    read_json_record::<PublishedStep>(&startup_step_path(home), MAX_STARTUP_STEP_BYTES)
        .filter(|published| published.holder.is_provably_live())
        .map_or(StartupStep::HeldElsewhere, |published| published.step)
}

struct BootstrapLock<'a> {
    _held: HeldLock,
    home: &'a Path,
    report: &'a dyn Fn(StartupStep),
    entered: Option<StartupStep>,
}

impl Drop for BootstrapLock<'_> {
    fn drop(&mut self) {
        if self.entered.is_some() {
            let _ = std::fs::remove_file(startup_step_path(self.home));
        }
    }
}

impl<'a> BootstrapLock<'a> {
    fn is_held(home: &Path) -> bool {
        File::open(paneflow_home::host_dir_in(home).join(BOOTSTRAP_LOCK_FILE_NAME))
            .is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
    }

    fn enter(&mut self, step: StartupStep) {
        if self.entered.replace(step) == Some(step) {
            return;
        }
        let published = serde_json::to_vec(&PublishedStep {
            step,
            holder: ProcessIdentity::capture(std::process::id()),
        })
        .map_err(io::Error::from)
        .and_then(|bytes| crate::manifest::write_atomically(&startup_step_path(self.home), &bytes));
        if let Err(error) = published {
            log::debug!("paneflow-host: other windows cannot see this startup step: {error}");
        }
        (self.report)(step);
    }

    fn await_an_answer(&mut self) {
        if self.entered.is_none() {
            self.enter(StartupStep::AwaitingAnswer);
        }
    }

    fn acquire(home: &'a Path, report: &'a dyn Fn(StartupStep)) -> Result<Self, BootstrapError> {
        let path = paneflow_home::host_dir_in(home).join(BOOTSTRAP_LOCK_FILE_NAME);
        let file = open_lock_file(&path).map_err(BootstrapError::Lock)?;
        let deadline = Instant::now() + longest_restart();
        let mut shown = None;
        let mut next_look = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        _held: HeldLock(file),
                        home,
                        report,
                        entered: None,
                    });
                }
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    if Instant::now() >= next_look {
                        next_look = Instant::now() + STARTUP_STEP_RECHECK;
                        let step = step_of_the_lock_holder(home);
                        if shown.replace(step) != Some(step) {
                            report(step);
                        }
                    }
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(BootstrapError::BootstrapBusy(path));
                }
                Err(TryLockError::Error(error)) => {
                    return Err(BootstrapError::Lock(naming("lock", &path, &error)));
                }
            }
        }
    }
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| naming("create", parent, &error))?;
    }
    paneflow_home::open_lock_file(path).map_err(|error| naming("open", path, &error))
}

fn naming(action: &str, path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("cannot {action} {}: {error}", path.display()),
    )
}

#[derive(Debug)]
pub enum Probe<T = Box<HostIdentity>> {
    Running(T),
    Unreachable(io::Error),
    Incompatible(String),
    Busy(String),
    Unanswered(String),
    HungUp(String),
    Faulted(String),
}

pub fn probe(home: &Path, endpoint: &Path, hello: &ClientHello) -> Probe {
    probe_within(home, endpoint, hello, Instant::now() + PROBE_PATIENCE)
}

pub fn probe_within(home: &Path, endpoint: &Path, hello: &ClientHello, deadline: Instant) -> Probe {
    probe_within_windows(
        home,
        endpoint,
        hello,
        deadline,
        FIRST_ANSWER_WINDOW,
        |client| Box::new(client.identity().clone()),
    )
}

pub fn probe_within_windows<T>(
    home: &Path,
    endpoint: &Path,
    hello: &ClientHello,
    deadline: Instant,
    first_window: Duration,
    running: impl FnOnce(HostClient) -> T,
) -> Probe<T> {
    let mut windows = answer_windows(
        first_window,
        deadline.saturating_duration_since(Instant::now()),
    )
    .peekable();
    loop {
        let window = windows.next().unwrap_or(SHORTEST_PROBE);
        match HostClient::connect_within(endpoint, hello, window) {
            Err(error)
                if (error.is_unanswered() || error.is_caller_undecided())
                    && windows.peek().is_some() =>
            {
                log::debug!(
                    "paneflow-host: {} completed no handshake within {} ms; probing again",
                    endpoint.display(),
                    window.as_millis()
                );
            }
            Err(HostClientError::Unreachable {
                endpoint: shown,
                source,
            }) => {
                match after_refused_connect(
                    &paneflow_home::host_instance_record_path_in(home),
                    endpoint,
                    &source,
                    deadline,
                ) {
                    RefusedConnect::RetryNow => {
                        windows = answer_windows(
                            first_window,
                            deadline.saturating_duration_since(Instant::now()),
                        )
                        .peekable();
                    }
                    RefusedConnect::QueueFull(message) => return Probe::Busy(message),
                    RefusedConnect::Absent => {
                        return classify_probe(
                            home,
                            endpoint,
                            running,
                            Err(HostClientError::Unreachable {
                                endpoint: shown,
                                source,
                            }),
                        );
                    }
                }
            }
            connected => return classify_probe(home, endpoint, running, connected),
        }
    }
}

#[cfg(windows)]
fn has_no_listener(endpoint: &Path) -> bool {
    paneflow_wire::Duplex::connect(endpoint, SHORTEST_PROBE)
        .is_err_and(|error| error.kind() == io::ErrorKind::TimedOut)
}

#[cfg(not(windows))]
fn has_no_listener(_endpoint: &Path) -> bool {
    false
}

fn classify_probe<T>(
    home: &Path,
    endpoint: &Path,
    running: impl FnOnce(HostClient) -> T,
    connected: Result<HostClient, HostClientError>,
) -> Probe<T> {
    match connected {
        Ok(client) => {
            let identity = client.identity();
            if paneflow_home::home_fingerprint(Path::new(&identity.home))
                != paneflow_home::home_fingerprint(home)
            {
                return Probe::Faulted(format!(
                    "the host on {} serves {} instead of {}",
                    endpoint.display(),
                    identity.home,
                    home.display()
                ));
            }
            Probe::Running(running(client))
        }
        Err(HostClientError::Unreachable { source, .. })
            if matches!(
                source.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Probe::Unreachable(source)
        }
        Err(HostClientError::Incompatible(message)) => Probe::Incompatible(message),
        Err(HostClientError::Rpc { code, message, .. }) if code == crate::protocol::ERR_BUSY => {
            Probe::Busy(message)
        }
        Err(other) if other.is_unanswered() => Probe::Unanswered(other.to_string()),
        Err(other) if other.is_hang_up() => Probe::HungUp(other.to_string()),
        Err(other) => Probe::Faulted(other.to_string()),
    }
}

pub fn read_instance_record(home: &Path) -> Option<HostIdentity> {
    read_json_record(
        &paneflow_home::host_instance_record_path_in(home),
        MAX_INSTANCE_RECORD_BYTES,
    )
}

pub fn read_json_record<T: serde::de::DeserializeOwned>(path: &Path, cap: u64) -> Option<T> {
    use std::io::Read;
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() > cap {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(Serialize)]
struct InstanceRecord<'a, T> {
    #[serde(flatten)]
    identity: &'a T,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_started_at: Option<u64>,
}

pub fn instance_record_json<T: Serialize>(identity: &T, pid: u32) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&InstanceRecord {
        identity,
        process_started_at: crate::process::process_start_time(pid),
    })
}

#[derive(Deserialize)]
struct RecordedOwner {
    pid: u32,
    endpoint: String,
    #[serde(default)]
    process_started_at: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RefusedConnect {
    Absent,
    RetryNow,
    QueueFull(String),
}

pub fn after_refused_connect(
    record: &Path,
    endpoint: &Path,
    refusal: &io::Error,
    deadline: Instant,
) -> RefusedConnect {
    let Some(pid) = live_owner_of_refused_endpoint(record, endpoint, refusal) else {
        return RefusedConnect::Absent;
    };
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return RefusedConnect::QueueFull(format!(
            "the endpoint {} is running (pid {pid}) but its connection queue is full: {refusal}",
            endpoint.display()
        ));
    }
    std::thread::sleep(FULL_QUEUE_RETRY.min(left));
    RefusedConnect::RetryNow
}

fn live_owner_of_refused_endpoint(
    record: &Path,
    endpoint: &Path,
    refusal: &io::Error,
) -> Option<u32> {
    if refusal.kind() != io::ErrorKind::ConnectionRefused || !socket_file_present(endpoint) {
        return None;
    }
    live_recorded_owner(record)
        .filter(|owner| Path::new(&owner.endpoint) == endpoint)
        .map(|owner| owner.pid)
}

fn live_recorded_owner(record: &Path) -> Option<RecordedOwner> {
    let owner: RecordedOwner = read_json_record(record, MAX_INSTANCE_RECORD_BYTES)?;
    let process = ProcessIdentity {
        pid: owner.pid,
        started_at: owner.process_started_at,
    };
    (process.started_at.is_some() && process.verify() == ProcessVerdict::Live).then_some(owner)
}

#[cfg(unix)]
fn socket_file_present(endpoint: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::symlink_metadata(endpoint).is_ok_and(|metadata| metadata.file_type().is_socket())
}

#[cfg(not(unix))]
fn socket_file_present(_endpoint: &Path) -> bool {
    false
}

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error("cannot prepare the Paneflow server: {0}")]
    Prepare(String),
    #[error("{0}")]
    Service(String),
    #[error("the host bootstrap lock {0} stayed busy; another controller is still starting a host")]
    BootstrapBusy(PathBuf),
    #[error("cannot take a lock of the state home: {0}")]
    Lock(io::Error),
    #[error("the controller executable {0} has no parent directory")]
    NoControllerDirectory(PathBuf),
    #[error("no server executable at {0}; build it with `cargo build -p paneflow-server`")]
    HostExecutableMissing(PathBuf),
    #[error(
        "the current Job Object denies breakaway, so a detached host cannot be started from this process ({0})"
    )]
    BreakawayDenied(io::Error),
    #[error("cannot start {executable}: {source}")]
    SpawnFailed {
        executable: PathBuf,
        source: io::Error,
    },
    #[error("cannot reduce the server's rights, so it was not started: {0}")]
    RightsKept(io::Error),
    #[error("{0}")]
    CannotElevate(String),
    #[error(
        "a server without administrator rights already runs at {0}. Stop it with `paneflow server stop`, then try again"
    )]
    AlreadyOrdinary(PathBuf),
    #[error("cannot check the rights of the server at {0}: {1}")]
    RightsUnknown(PathBuf, io::Error),
    #[error("{}", home_still_held(home, *pid, *asked_to_stop, *waited))]
    HomeStillHeld {
        home: PathBuf,
        pid: Option<u32>,
        asked_to_stop: bool,
        waited: Duration,
    },
    #[error("the host at {0} is incompatible with this controller: {1}")]
    Incompatible(PathBuf, String),
    #[error("cannot use the server at {0}: {1}")]
    EndpointFaulted(PathBuf, String),
    #[error(
        "the host on {0} is running but refused the connection because every slot is taken ({1}); retry once other clients disconnect"
    )]
    EndpointBusy(PathBuf, String),
    #[error("the host failed before serving {endpoint} ({reason}); see {log}{tail}")]
    ExitedEarly {
        reason: String,
        tail: String,
        endpoint: PathBuf,
        log: PathBuf,
    },
    #[error("the host did not serve {endpoint} within {waited:?}; see {log}{tail}")]
    StartupTimeout {
        endpoint: PathBuf,
        waited: Duration,
        tail: String,
        log: PathBuf,
    },
}

fn home_still_held(home: &Path, pid: Option<u32>, asked_to_stop: bool, waited: Duration) -> String {
    let (holder, target) = match pid {
        Some(pid) => (format!(" (process {pid})"), format!("process {pid}")),
        None => (String::new(), "that process".to_string()),
    };
    let home = home.display();
    if asked_to_stop {
        format!(
            "The previous Paneflow server{holder} for {home} is still running {waited:?} after it was asked to stop. It was left running, and no new server was started. Wait for {target} to exit or end it yourself, then try again."
        )
    } else {
        format!(
            "The Paneflow server{holder} holds {home} but did not answer for {waited:?}. It may still be starting or stopping. This command did not ask it to stop, left it running, and started no new server. Wait a moment, then try again."
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAdoption {
    pub identity: HostIdentity,
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
}

pub fn resolve_server_executable(controller_exe: &Path) -> Result<PathBuf, BootstrapError> {
    let dir = controller_exe
        .parent()
        .ok_or_else(|| BootstrapError::NoControllerDirectory(controller_exe.to_path_buf()))?;
    let candidate = dir.join(SERVER_EXECUTABLE_FILE_NAME);
    if candidate.is_file() {
        Ok(candidate)
    } else {
        Err(BootstrapError::HostExecutableMissing(candidate))
    }
}

pub fn no_server_runs(home: &Path) -> bool {
    OwnerLock::acquire(home, Duration::ZERO).is_ok()
        && paneflow_wire::Duplex::connect(&host_endpoint_path(home), SHORTEST_PROBE).is_err_and(
            |error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                )
            },
        )
}

pub fn runs_without_its_lock(home: &Path, pid: u32) -> Option<ProcessIdentity> {
    OwnerLock::acquire(home, Duration::ZERO)
        .is_ok()
        .then(|| ProcessIdentity::capture(pid))
}

struct PreviousServer<'a> {
    home: &'a Path,
    endpoint: &'a Path,
    pid: Option<u32>,
    without_its_lock: Option<ProcessIdentity>,
    asked_to_stop: bool,
    limit: Duration,
    deadline: Instant,
}

impl<'a> PreviousServer<'a> {
    fn of(home: &'a Path, endpoint: &'a Path) -> Self {
        let limit = replacement_wait();
        Self {
            home,
            endpoint,
            pid: None,
            without_its_lock: None,
            asked_to_stop: false,
            limit,
            deadline: Instant::now() + limit,
        }
    }

    fn told_to_stop(self, pid: u32) -> Self {
        Self {
            pid: Some(pid),
            asked_to_stop: true,
            ..Self::of(self.home, self.endpoint)
        }
    }

    fn given(self, limit: Duration) -> Self {
        Self {
            limit,
            deadline: Instant::now() + limit,
            ..self
        }
    }

    fn running_without_its_lock(self, server: Option<ProcessIdentity>) -> Self {
        Self {
            without_its_lock: server,
            ..self
        }
    }

    fn joined_unless_ended(
        mut self,
        hello: &ClientHello,
        startup: &mut BootstrapLock<'_>,
    ) -> Result<Option<HostClient>, BootstrapError> {
        let stopped_by = Instant::now() + SHUTDOWN_REPLY_WAIT;
        loop {
            let Some(client) = self.answer_unless_ended(hello, startup)? else {
                return Ok(None);
            };
            if !client.found_stopping() {
                return Ok(Some(client));
            }
            startup.enter(StartupStep::StoppingPrevious);
            let pid = client.identity().pid;
            drop(client);
            if Instant::now() >= stopped_by {
                return Err(BootstrapError::HomeStillHeld {
                    home: self.home.to_path_buf(),
                    pid: Some(pid),
                    asked_to_stop: true,
                    waited: SHUTDOWN_REPLY_WAIT,
                });
            }
            std::thread::sleep(REPLACEMENT_RECHECK);
            self = self.told_to_stop(pid);
        }
    }

    fn answer_unless_ended(
        &mut self,
        hello: &ClientHello,
        startup: &mut BootstrapLock<'_>,
    ) -> Result<Option<HostClient>, BootstrapError> {
        let mut home_was_free = false;
        let mut hung_up_until = None;
        loop {
            let now = Instant::now();
            let patience = self
                .deadline
                .clamp(now + FIRST_ANSWER_WINDOW, now + PROBE_PATIENCE);
            let unanswered = match probe_within_windows(
                self.home,
                self.endpoint,
                hello,
                patience,
                FIRST_ANSWER_WINDOW,
                |client| client,
            ) {
                Probe::Running(client) => return Ok(Some(client)),
                Probe::Unreachable(_) => None,
                Probe::Unanswered(message) => Some(message),
                Probe::HungUp(message)
                    if Instant::now()
                        < *hung_up_until.get_or_insert_with(|| Instant::now() + PROBE_PATIENCE) =>
                {
                    Some(message)
                }
                Probe::Incompatible(message) => {
                    log::warn!(
                        "paneflow-host: the host on {} is incompatible with this controller and is left running: {message}",
                        self.endpoint.display()
                    );
                    return Err(BootstrapError::Incompatible(
                        self.endpoint.to_path_buf(),
                        message,
                    ));
                }
                Probe::Busy(message) => {
                    return Err(BootstrapError::EndpointBusy(
                        self.endpoint.to_path_buf(),
                        message,
                    ));
                }
                Probe::HungUp(message) | Probe::Faulted(message) => {
                    return Err(BootstrapError::EndpointFaulted(
                        self.endpoint.to_path_buf(),
                        message,
                    ));
                }
            };
            let home_is_free = self.ended_within(REPLACEMENT_RECHECK)?;
            match unanswered {
                None if home_is_free => return Ok(None),
                Some(message) if home_is_free && home_was_free => {
                    return Err(BootstrapError::EndpointFaulted(
                        self.endpoint.to_path_buf(),
                        message,
                    ));
                }
                _ => home_was_free = home_is_free,
            }
            startup.await_an_answer();
        }
    }

    fn ended_within(&mut self, slice: Duration) -> Result<bool, BootstrapError> {
        if self.pid.is_none() {
            self.pid = live_recorded_owner(&paneflow_home::host_instance_record_path_in(self.home))
                .map(|owner| owner.pid);
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        let look_until = Instant::now() + slice.min(left);
        match OwnerLock::acquire(self.home, slice.min(left)) {
            Ok(_) if self.is_gone_by(look_until) => Ok(true),
            Ok(_) | Err(OwnerLockError::Held(_)) if slice < left => Ok(false),
            Ok(_) | Err(OwnerLockError::Held(_)) => Err(BootstrapError::HomeStillHeld {
                home: self.home.to_path_buf(),
                pid: self.pid,
                asked_to_stop: self.asked_to_stop,
                waited: self.limit,
            }),
            Err(OwnerLockError::Io(error)) => Err(BootstrapError::Lock(error)),
        }
    }

    fn is_gone_by(&self, look_until: Instant) -> bool {
        let Some(server) = self.without_its_lock else {
            return true;
        };
        while server.verify() != ProcessVerdict::Gone {
            if Instant::now() >= look_until {
                return false;
            }
            std::thread::sleep(LOCK_RETRY);
        }
        true
    }

    fn await_end(mut self) -> Result<(), BootstrapError> {
        self.ended_within(Duration::MAX)?;
        self.await_free_endpoint();
        Ok(())
    }

    fn await_end_of(mut self, instance: &HostInstanceToken) -> Result<(), BootstrapError> {
        while !self.ended_within(REPLACEMENT_RECHECK)? {
            if read_instance_record(self.home)
                .is_some_and(|record| record.host_instance != *instance)
            {
                return Ok(());
            }
        }
        self.await_free_endpoint();
        Ok(())
    }

    fn await_free_endpoint(&self) {
        while has_no_listener(self.endpoint) && Instant::now() < self.deadline {}
    }
}

fn request_shutdown(client: &mut HostClient) -> Result<(), String> {
    let asked = client.shut_down(serde_json::json!({"force": true, "save": true}));
    accepted_shutdown(client, asked.map(drop)).map_err(|error| format!("host.shutdown: {error}"))
}

fn accepted_shutdown(
    client: &HostClient,
    asked: Result<(), HostClientError>,
) -> Result<(), String> {
    match asked {
        Ok(()) => Ok(()),
        Err(error) if error.is_unanswered() => Err(format!(
            "the Paneflow server (process {}) is still stopping after {SHUTDOWN_REPLY_WAIT:?}. It was left running. Wait a moment, then try again",
            client.identity().pid
        )),
        Err(error) if error.is_connection_loss() => {
            log::info!("paneflow-host: the stopping server closed the connection: {error}");
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

pub fn report_stop_steps(endpoint: &Path, stopping: &Receiver<()>, report: impl Fn(&str)) {
    let hello = ClientHello::control(STOPPING_CLIENT);
    let mut client = None;
    let mut reported = None;
    while stopping.recv_timeout(STOP_STEP_RECHECK) == Err(RecvTimeoutError::Timeout) {
        if client.is_none() {
            client = HostClient::connect(endpoint, &hello).ok();
        }
        let status = client
            .as_mut()
            .map(|client| client.call("host.status", serde_json::json!({})));
        let Some(Ok(status)) = status else {
            client = None;
            continue;
        };
        let step = status["stopping"].as_str().map(str::to_string);
        if step.is_none() || step == reported {
            continue;
        }
        if stopping.try_recv() == Err(TryRecvError::Disconnected) {
            return;
        }
        step.as_deref().into_iter().for_each(&report);
        reported = step;
    }
}

pub fn refuse_another_home(server: &HostIdentity, home: &Path) -> Result<(), String> {
    if paneflow_home::home_fingerprint(Path::new(&server.home))
        == paneflow_home::home_fingerprint(home)
    {
        return Ok(());
    }
    Err("the endpoint belongs to another state home; its host was left running".into())
}

pub fn stop_incompatible_host(
    home: &Path,
    endpoint: &Path,
    report: fn(&str),
) -> Result<(), String> {
    let hello = ClientHello::control(STOPPING_CLIENT);
    let mut client =
        HostClient::connect(endpoint, &hello).map_err(|error| format!("host.hello: {error}"))?;
    refuse_another_home(client.identity(), home)?;
    let stopped = client.identity().clone();
    let (stopping, still_stopping) = std::sync::mpsc::channel();
    let watched = endpoint.to_path_buf();
    let reporter = std::thread::Builder::new()
        .name("paneflow-stop-steps".into())
        .spawn(move || report_stop_steps(&watched, &still_stopping, report));
    if let Err(error) = reporter {
        log::warn!("paneflow-host: the steps of this stop are not reported: {error}");
    }
    let without_its_lock = runs_without_its_lock(home, stopped.pid);
    let asked = client.stop_server();
    let asked = accepted_shutdown(&client, asked);
    drop(stopping);
    asked?;
    drop(client);
    PreviousServer::of(home, endpoint)
        .told_to_stop(stopped.pid)
        .running_without_its_lock(without_its_lock)
        .await_end_of(&stopped.host_instance)
        .map_err(|error| error.to_string())
}

pub fn preflight_replacement(controller: &Path, home: &Path) -> Result<PathBuf, String> {
    let executable = resolve_server_executable(controller).map_err(|error| error.to_string())?;
    let helpers = crate::helpers::resolve_hook_dir(Some(&executable), home)
        .map_err(|error| error.to_string())?;
    for path in [
        &executable,
        &helpers.join(crate::helpers::file_name(crate::helpers::AI_HOOK_STEM)),
    ] {
        let file =
            File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let metadata = file
            .metadata()
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(format!(
                "{} is not a nonempty executable file",
                path.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(format!("{} is not executable", path.display()));
            }
        }
    }
    Ok(executable)
}

pub fn stop_for_replacement(controller: &Path, home: &Path, endpoint: &Path) -> Result<(), String> {
    preflight_replacement(controller, home)?;
    stop_incompatible_host(home, endpoint, |_| {})
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostLifetime {
    OutlivesCaller,
    EndsWithCaller,
}

pub fn ensure_host_running(
    home: &Path,
    controller_exe: &Path,
    client_name: &str,
) -> Result<HostAdoption, BootstrapError> {
    ensure_host_running_for(
        home,
        controller_exe,
        client_name,
        HostLifetime::OutlivesCaller,
    )
}

pub fn ensure_host_running_for(
    home: &Path,
    controller_exe: &Path,
    client_name: &str,
    lifetime: HostLifetime,
) -> Result<HostAdoption, BootstrapError> {
    ensure_host_with(home, client_name, lifetime, || {
        resolve_server_executable(controller_exe)
    })
}

pub fn ensure_host_with(
    home: &Path,
    client_name: &str,
    lifetime: HostLifetime,
    prepare: impl FnMut() -> Result<PathBuf, BootstrapError>,
) -> Result<HostAdoption, BootstrapError> {
    ensure_host_reporting(home, client_name, lifetime, &|_| {}, prepare)
}

pub fn ensure_host_reporting(
    home: &Path,
    client_name: &str,
    lifetime: HostLifetime,
    report: &dyn Fn(StartupStep),
    prepare: impl FnMut() -> Result<PathBuf, BootstrapError>,
) -> Result<HostAdoption, BootstrapError> {
    let start = HostStart {
        lifetime,
        ..HostStart::default()
    };
    ensure_host_as(home, client_name, &start, report, prepare)
}

#[derive(Debug, Clone)]
pub struct HostStart {
    pub lifetime: HostLifetime,
    pub restore: bool,
    pub after_failures: bool,
    pub flags: Vec<OsString>,
    pub variables: Vec<(OsString, OsString)>,
}

impl Default for HostStart {
    fn default() -> Self {
        Self {
            lifetime: HostLifetime::OutlivesCaller,
            restore: true,
            after_failures: false,
            flags: Vec::new(),
            variables: Vec::new(),
        }
    }
}

const DETACHED_LOG_LIMIT: &str = "--log-max-size=50MiB";

pub const ELEVATED_FLAG: &str = "--elevated";

pub const REDUCED_RIGHTS_FLAG: &str = "--reduced-rights";

impl HostStart {
    fn keeps_administrator_rights(&self) -> bool {
        self.flags.iter().any(|flag| flag == ELEVATED_FLAG)
    }
}

fn with_the_rights_of_the_server<T, E>(
    start: &HostStart,
    mut work: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    #[cfg(windows)]
    if !start.keeps_administrator_rights() {
        return paneflow_process::rights::as_an_ordinary_program_first(work);
    }
    #[cfg(not(windows))]
    let _ = start;
    work()
}

pub fn refuse_elevation() -> Option<String> {
    #[cfg(windows)]
    {
        use paneflow_process::rights::{ORDINARY_INTEGRITY, integrity_of_this_process};
        match integrity_of_this_process() {
            Ok(level) if level > ORDINARY_INTEGRITY => None,
            Ok(_) => Some(format!(
                "{ELEVATED_FLAG} needs a terminal opened with Run as administrator"
            )),
            Err(error) => Some(format!("cannot check the rights of this program: {error}")),
        }
    }
    #[cfg(not(windows))]
    {
        Some(format!("{ELEVATED_FLAG} is only available on Windows"))
    }
}

#[cfg(windows)]
fn process_serving(endpoint: &Path) -> io::Result<u32> {
    use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let interprocess::local_socket::Stream::NamedPipe(pipe) =
        paneflow_ipc_client::connect_with_timeout(endpoint, REQUEST_DEADLINE)?;
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_handle().as_raw_handle(), &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

#[cfg(windows)]
fn has_administrator_rights(endpoint: &Path) -> Result<(), BootstrapError> {
    match process_serving(endpoint).and_then(paneflow_process::rights::integrity_of_process) {
        Ok(level) if level > paneflow_process::rights::ORDINARY_INTEGRITY => Ok(()),
        Ok(_) => Err(BootstrapError::AlreadyOrdinary(endpoint.to_path_buf())),
        Err(error) => Err(BootstrapError::RightsUnknown(endpoint.to_path_buf(), error)),
    }
}

#[cfg(not(windows))]
fn has_administrator_rights(endpoint: &Path) -> Result<(), BootstrapError> {
    Err(BootstrapError::AlreadyOrdinary(endpoint.to_path_buf()))
}

pub fn ensure_host_as(
    home: &Path,
    client_name: &str,
    start: &HostStart,
    report: &dyn Fn(StartupStep),
    prepare: impl FnMut() -> Result<PathBuf, BootstrapError>,
) -> Result<HostAdoption, BootstrapError> {
    let endpoint = host_endpoint_path(home);
    let hello = ClientHello::local(client_name);
    if start.keeps_administrator_rights()
        && let Some(reason) = refuse_elevation()
    {
        return Err(BootstrapError::CannotElevate(reason));
    }
    for lock in [OWNER_LOCK_FILE_NAME, BOOTSTRAP_LOCK_FILE_NAME] {
        let lock = paneflow_home::host_dir_in(home).join(lock);
        let _ = with_the_rights_of_the_server(start, || open_lock_file(&lock));
    }
    let previous = PreviousServer::of(home, &endpoint);
    let mut startup = BootstrapLock::acquire(home, report)?;
    match previous.joined_unless_ended(&hello, &mut startup)? {
        Some(client) => {
            if start.keeps_administrator_rights() {
                has_administrator_rights(&endpoint)?;
            }
            Ok(HostAdoption {
                identity: client.identity().clone(),
                started: false,
                executable: None,
            })
        }
        None => {
            startup.enter(StartupStep::Starting);
            let executable = with_the_rights_of_the_server(start, prepare)?;
            start_host(home, client_name, start, executable)
        }
    }
}

pub fn restore_wait() -> Duration {
    restore_wait_of(RESTORE_WAIT)
}

pub fn restore_wait_of_a_shell() -> Duration {
    restore_wait_of(SHELL_RESTORE_WAIT)
}

fn restore_wait_of(limit: Duration) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("PANEFLOW_TEST_RESTORE_WAIT_MS")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return Duration::from_millis(ms).min(limit);
    }
    limit
}

fn replacement_wait() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("PANEFLOW_TEST_REPLACEMENT_WAIT_MS")
        .ok()
        .and_then(|text| text.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    REPLACEMENT_WAIT
}

fn longest_restart() -> Duration {
    replacement_wait() * 2 + SHUTDOWN_REPLY_WAIT + LIVE_START_WAIT + PROBE_PATIENCE
}

fn legacy_client(home: &Path, patience: Duration) -> Option<HostClient> {
    let recorded = read_instance_record(home)?;
    let endpoint = host_endpoint_path(home);
    if recorded.name != "paneflow-host"
        || Path::new(&recorded.endpoint) != endpoint
        || paneflow_home::home_fingerprint(Path::new(&recorded.home))
            != paneflow_home::home_fingerprint(home)
    {
        return None;
    }
    let client = HostClient::legacy(&endpoint, patience)?;
    (client.identity() == &recorded).then_some(client)
}

fn legacy_patience(home: &Path) -> Duration {
    if BootstrapLock::is_held(home) {
        FIRST_ANSWER_WINDOW
    } else {
        REQUEST_DEADLINE
    }
}

pub fn legacy_host(home: &Path) -> Option<HostIdentity> {
    legacy_client(home, legacy_patience(home)).map(|client| client.identity().clone())
}

pub fn migrate_legacy_host(
    home: &Path,
    confirmed: &HostIdentity,
    client_name: &str,
    prepare: impl FnMut() -> Result<PathBuf, BootstrapError>,
) -> Result<HostAdoption, BootstrapError> {
    let mut startup = BootstrapLock::acquire(home, &|_| {})?;
    let executable = with_the_rights_of_the_server(&HostStart::default(), prepare)?;
    let mut client = legacy_client(home, REQUEST_DEADLINE)
        .filter(|client| client.identity() == confirmed)
        .ok_or_else(|| {
            BootstrapError::Prepare(
                "The previous host changed or stopped responding. Open Paneflow again.".into(),
            )
        })?;
    startup.enter(StartupStep::StoppingPrevious);
    let reply = client
        .shut_down(serde_json::json!({"force": true, "save": true}))
        .map_err(|error| BootstrapError::Prepare(format!("host.shutdown: {error}")))?;
    if reply["stopping"] != true || reply["host_instance"] != confirmed.host_instance.as_str() {
        return Err(BootstrapError::Prepare(
            "The previous host did not confirm shutdown.".into(),
        ));
    }
    drop(client);
    PreviousServer::of(home, &host_endpoint_path(home))
        .told_to_stop(confirmed.pid)
        .await_end()?;
    startup.enter(StartupStep::Restoring);
    start_host(
        home,
        client_name,
        &HostStart {
            after_failures: true,
            ..HostStart::default()
        },
        executable,
    )
}

pub fn await_stopped(
    home: &Path,
    endpoint: &Path,
    pid: u32,
    instance: &HostInstanceToken,
    without_its_lock: Option<ProcessIdentity>,
) -> Result<(), String> {
    PreviousServer::of(home, endpoint)
        .told_to_stop(pid)
        .running_without_its_lock(without_its_lock)
        .await_end_of(instance)
        .map_err(|error| error.to_string())
}

pub fn discard_saved_sessions(home: &Path) -> Result<(), String> {
    let _owner = match OwnerLock::acquire(home, Duration::ZERO) {
        Ok(owner) => owner,
        Err(OwnerLockError::Held(_)) => {
            return Err("a Paneflow server still runs, so its saved sessions were kept".into());
        }
        Err(OwnerLockError::Io(error)) => return Err(error.to_string()),
    };
    paneflow_home::delete_saved_sessions(home)
        .map_err(|error| format!("the saved sessions could not all be deleted: {error}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagedServer {
    pub executable: PathBuf,
    pub updated_at_ms: u64,
}

pub fn started_before_the_update(running: &HostIdentity, updated_at_ms: u64) -> bool {
    updated_at_ms.saturating_sub(running.started_at_ms) > PACKAGE_DATE_TOLERANCE_MS
}

#[derive(Debug)]
pub enum IdleUpdate {
    NoServer,
    Current,
    Replaced(Box<HostAdoption>),
    Kept { updated_at_ms: u64, reason: String },
}

pub fn update_idle_host(
    home: &Path,
    client_name: &str,
    report: &dyn Fn(StartupStep),
    prepare: impl FnMut() -> Result<PackagedServer, BootstrapError>,
) -> Result<IdleUpdate, BootstrapError> {
    let mut startup = BootstrapLock::acquire(home, report)?;
    let endpoint = host_endpoint_path(home);
    let mut client = match probe_within_windows(
        home,
        &endpoint,
        &ClientHello::control(STOPPING_CLIENT),
        Instant::now() + PROBE_PATIENCE,
        FIRST_ANSWER_WINDOW,
        |client| client,
    ) {
        Probe::Running(client) if !client.found_stopping() => client,
        _ => return Ok(IdleUpdate::NoServer),
    };
    let start = HostStart::default();
    let packaged = with_the_rights_of_the_server(&start, prepare)?;
    let updated_at_ms = packaged.updated_at_ms;
    let running = client.identity().clone();
    if !started_before_the_update(&running, updated_at_ms) {
        return Ok(IdleUpdate::Current);
    }
    let without_its_lock = runs_without_its_lock(home, running.pid);
    if let Err(error) = client.call_within(
        paneflow_api::methods::server::SERVER_STOP,
        serde_json::json!({"if_idle": true}),
        IDLE_STOP_REPLY_WAIT,
    ) {
        return Ok(IdleUpdate::Kept {
            updated_at_ms,
            reason: error.to_string(),
        });
    }
    startup.enter(StartupStep::StoppingPrevious);
    drop(client);
    if let Err(error) = PreviousServer::of(home, &endpoint)
        .told_to_stop(running.pid)
        .running_without_its_lock(without_its_lock)
        .given(IDLE_STOP_WAIT)
        .await_end_of(&running.host_instance)
    {
        return Ok(IdleUpdate::Kept {
            updated_at_ms,
            reason: error.to_string(),
        });
    }
    startup.enter(StartupStep::Starting);
    start_host(home, client_name, &start, packaged.executable)
        .map(|adoption| IdleUpdate::Replaced(Box::new(adoption)))
}

pub fn restart_host_with(
    home: &Path,
    client_name: &str,
    prepare: impl FnMut() -> Result<PathBuf, BootstrapError>,
) -> Result<HostAdoption, BootstrapError> {
    let mut startup = BootstrapLock::acquire(home, &|_| {})?;
    let executable = with_the_rights_of_the_server(&HostStart::default(), prepare)?;
    let endpoint = host_endpoint_path(home);
    let hello = ClientHello::control(STOPPING_CLIENT);
    let mut previous = PreviousServer::of(home, &endpoint);
    if let Some(mut client) = previous.answer_unless_ended(&hello, &mut startup)? {
        startup.enter(StartupStep::StoppingPrevious);
        let pid = client.identity().pid;
        let without_its_lock = runs_without_its_lock(home, pid);
        request_shutdown(&mut client).map_err(BootstrapError::Prepare)?;
        drop(client);
        previous
            .told_to_stop(pid)
            .running_without_its_lock(without_its_lock)
            .await_end()?;
    }
    startup.enter(StartupStep::Restoring);
    start_host(
        home,
        client_name,
        &HostStart {
            after_failures: true,
            ..HostStart::default()
        },
        executable,
    )
}

fn start_host(
    home: &Path,
    client_name: &str,
    start: &HostStart,
    executable: PathBuf,
) -> Result<HostAdoption, BootstrapError> {
    if start.lifetime == HostLifetime::OutlivesCaller
        && let Some(service) = crate::service::of(home)
    {
        let program = crate::service::executable_to_install()
            .map_err(|error| BootstrapError::Service(format!("cannot locate paneflow: {error}")))?;
        return start_through(service.as_ref(), &program, home, client_name, start);
    }
    let restore = start.restore;
    let endpoint = host_endpoint_path(home);
    let hello = ClientHello::local(client_name);
    let (log, log_file, unlogged) =
        match with_the_rights_of_the_server(start, || writable_log(home)) {
            Ok((log, file)) => (log, Some(file), None),
            Err(error) => (
                log_path_in(home),
                None,
                Some(format!("\nIts log could not be written. {error}")),
            ),
        };
    let offset = log.metadata().map_or(0, |info| info.len());
    let (reader, writer) = io::pipe().map_err(|source| BootstrapError::SpawnFailed {
        executable: executable.clone(),
        source,
    })?;
    let mut child = spawn_detached_host(&executable, home, log_file, start, writer)?;
    let deadline = Instant::now() + LIVE_START_WAIT;
    let instance = match await_ready(reader, deadline) {
        Ok(instance) => instance,
        Err(error) => {
            let reason = match child.try_wait() {
                Ok(Some(status)) => format!("{status}, {error}"),
                _ => {
                    if !restore {
                        let _ = child.kill();
                    }
                    release_child(child);
                    error.to_string()
                }
            };
            let tail = unlogged.unwrap_or_else(|| log_tail(&log, offset).unwrap_or_default());
            if error.kind() == io::ErrorKind::TimedOut {
                return Err(BootstrapError::StartupTimeout {
                    endpoint,
                    waited: LIVE_START_WAIT,
                    log,
                    tail,
                });
            }
            return Err(BootstrapError::ExitedEarly {
                reason,
                endpoint,
                log,
                tail,
            });
        }
    };
    release_child(child);
    let deadline = if restore {
        Instant::now() + PROBE_PATIENCE
    } else {
        deadline
    };
    match probe_within(home, &endpoint, &hello, deadline) {
        Probe::Running(identity) if identity.host_instance == instance => Ok(HostAdoption {
            identity: *identity,
            started: true,
            executable: Some(executable.display().to_string()),
        }),
        Probe::Running(_) => Err(BootstrapError::EndpointFaulted(
            endpoint,
            "another server answered after startup".into(),
        )),
        Probe::Incompatible(message) => Err(BootstrapError::Incompatible(endpoint, message)),
        Probe::Busy(message) => Err(BootstrapError::EndpointBusy(endpoint, message)),
        Probe::Unanswered(message) | Probe::HungUp(message) | Probe::Faulted(message) => {
            Err(BootstrapError::EndpointFaulted(endpoint, message))
        }
        Probe::Unreachable(error) => {
            Err(BootstrapError::EndpointFaulted(endpoint, error.to_string()))
        }
    }
}

fn start_through(
    service: &dyn crate::service::ServiceManager,
    program: &Path,
    home: &Path,
    client_name: &str,
    start: &HostStart,
) -> Result<HostAdoption, BootstrapError> {
    if !start.flags.is_empty() || !start.variables.is_empty() {
        return Err(BootstrapError::Service(
            "a service runs this server with its own options, so these were not applied and nothing was started. Give the options to `paneflow server install -- OPTIONS` instead"
                .into(),
        ));
    }
    let log = log_path_in(home);
    let offset = log.metadata().map_or(0, |info| info.len());
    let endpoint = host_endpoint_path(home);
    let hello = ClientHello::local(client_name);
    let repaired = service
        .repair(program, home)
        .map_err(|error| BootstrapError::Service(error.to_string()))?;
    let deadline = Instant::now() + STARTUP_WAIT;
    let mut after_failures = start.after_failures || repaired;
    loop {
        if let Err(error) = service.start(home, after_failures) {
            let state = service.state(home).ok().flatten();
            return Err(BootstrapError::Service(format!(
                "{}{}",
                state.map_or_else(|| error.to_string(), |state| state.describe()),
                log_tail(&log, offset).unwrap_or_default()
            )));
        }
        if cfg!(windows) {
            after_failures = false;
        }
        return match probe(home, &endpoint, &hello) {
            Probe::Running(identity) => Ok(HostAdoption {
                identity: *identity,
                started: true,
                executable: None,
            }),
            Probe::Unreachable(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Probe::Unreachable(error) => {
                Err(BootstrapError::EndpointFaulted(endpoint, error.to_string()))
            }
            Probe::Incompatible(message) => Err(BootstrapError::Service(format!(
                "the service runs another version of Paneflow: {message}. To make it run this one, run `paneflow server install` from this one"
            ))),
            Probe::Busy(message) => Err(BootstrapError::EndpointBusy(endpoint, message)),
            Probe::Unanswered(message) | Probe::HungUp(message) | Probe::Faulted(message) => {
                Err(BootstrapError::EndpointFaulted(endpoint, message))
            }
        };
    }
}

fn await_ready(
    mut reader: io::PipeReader,
    deadline: Instant,
) -> io::Result<paneflow_config::schema::HostInstanceToken> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("paneflow-host-ready".into())
        .spawn(move || {
            let mut token = [0; 36];
            let _ = send.send(reader.read_exact(&mut token).map(|()| token));
        })?;
    let token = receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    paneflow_config::schema::HostInstanceToken::parse(&String::from_utf8_lossy(&token))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn log_tail(path: &Path, offset: u64) -> io::Result<String> {
    const LIMIT: u64 = 4096;
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(LIMIT).max(offset);
    file.seek(io::SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("\n{}", String::from_utf8_lossy(&bytes).trim_end()))
}

#[cfg(unix)]
pub fn release_child(mut child: DetachedChild) {
    let _ = std::thread::Builder::new()
        .name("paneflow-host-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

#[cfg(windows)]
pub fn release_child(child: DetachedChild) {
    drop(child);
}

fn log_paths_in(home: &Path) -> [PathBuf; 2] {
    [HOST_LOG_FILE_NAME, SECOND_LOG_FILE_NAME]
        .map(|name| paneflow_home::host_dir_in(home).join(name))
}

pub fn log_path_in(home: &Path) -> PathBuf {
    let [usual, second] = log_paths_in(home);
    let written = |path: &Path| path.metadata().and_then(|info| info.modified()).ok();
    if written(&second) > written(&usual) {
        second
    } else {
        usual
    }
}

pub fn writable_log(home: &Path) -> io::Result<(PathBuf, File)> {
    let [usual, second] = log_paths_in(home);
    let error = match paneflow_home::make_writable(&usual).and_then(|()| detached_log_file(&usual))
    {
        Ok(file) => return Ok((usual, file)),
        Err(error) => error,
    };
    if error.kind() == io::ErrorKind::PermissionDenied
        && let Ok(file) = detached_log_file(&second)
    {
        return Ok((second, file));
    }
    Err(naming("open", &usual, &error))
}

pub const AS_SERVICE_FLAG: &str = "--as-service";

pub fn service_arguments(home: &Path, controller: &Path, options: &[String]) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec![
        "--home".into(),
        home.into(),
        "serve".into(),
        DETACHED_LOG_LIMIT.into(),
        MAINTAIN_INTEGRATIONS_FLAG.into(),
        AS_SERVICE_FLAG.into(),
        controller.into(),
    ];
    arguments.extend(options.iter().map(OsString::from));
    arguments
}

pub fn detached_log_file(log: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(log)
}

#[cfg(unix)]
pub struct DetachedChild(std::process::Child);

#[cfg(unix)]
impl DetachedChild {
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.0.try_wait()
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.0.kill()
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.0.wait()
    }
}

pub fn spawn_detached(
    executable: &Path,
    arguments: &[&std::ffi::OsStr],
    log: &Path,
) -> Result<DetachedChild, BootstrapError> {
    spawn_with_output(
        executable,
        arguments,
        detached_log_file(log).ok(),
        None,
        &[],
    )
}

#[cfg(unix)]
fn spawn_with_output(
    executable: &Path,
    arguments: &[&std::ffi::OsStr],
    log: Option<File>,
    output: Option<io::PipeWriter>,
    env: &[(OsString, OsString)],
) -> Result<DetachedChild, BootstrapError> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let stderr = log.map_or_else(Stdio::null, Stdio::from);
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(output.map_or_else(Stdio::null, Stdio::from))
        .stderr(stderr);
    let descriptor_limit = open_descriptor_limit();
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            close_inherited_descriptors_on_exec(descriptor_limit);
            Ok(())
        });
    }
    command
        .spawn()
        .map(DetachedChild)
        .map_err(|source| classify_spawn_error(executable, source))
}

#[cfg(unix)]
const FIRST_INHERITED_DESCRIPTOR: libc::c_int = 3;

#[cfg(unix)]
const FALLBACK_DESCRIPTOR_LIMIT: libc::c_int = 1024;

#[cfg(unix)]
fn open_descriptor_limit() -> libc::c_int {
    match unsafe { libc::sysconf(libc::_SC_OPEN_MAX) } {
        limit if limit > 0 => libc::c_int::try_from(limit).unwrap_or(libc::c_int::MAX),
        _ => FALLBACK_DESCRIPTOR_LIMIT,
    }
}

#[cfg(unix)]
fn close_inherited_descriptors_on_exec(descriptor_limit: libc::c_int) {
    #[cfg(target_os = "linux")]
    if unsafe {
        libc::syscall(
            libc::SYS_close_range,
            FIRST_INHERITED_DESCRIPTOR as libc::c_uint,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    } == 0
    {
        return;
    }
    for descriptor in FIRST_INHERITED_DESCRIPTOR..descriptor_limit {
        unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

fn spawn_detached_host(
    executable: &Path,
    home: &Path,
    log: Option<File>,
    start: &HostStart,
    output: io::PipeWriter,
) -> Result<DetachedChild, BootstrapError> {
    let caller = std::process::id().to_string();
    let mut arguments = vec![
        std::ffi::OsStr::new("--home"),
        home.as_os_str(),
        std::ffi::OsStr::new("serve"),
        std::ffi::OsStr::new("--ready-stdout"),
        std::ffi::OsStr::new(DETACHED_LOG_LIMIT),
    ];
    arguments.extend(start.flags.iter().map(OsString::as_os_str));
    if start.restore {
        arguments.push(std::ffi::OsStr::new("--restore"));
    }
    if start.lifetime == HostLifetime::EndsWithCaller {
        arguments.push(std::ffi::OsStr::new("--exit-with"));
        arguments.push(std::ffi::OsStr::new(&caller));
    } else {
        arguments.push(std::ffi::OsStr::new(MAINTAIN_INTEGRATIONS_FLAG));
    }
    #[cfg(windows)]
    {
        let token = if start.keeps_administrator_rights() {
            None
        } else {
            ordinary_token_if_needed().map_err(BootstrapError::RightsKept)?
        };
        if token.is_some() {
            arguments.push(std::ffi::OsStr::new(REDUCED_RIGHTS_FLAG));
        }
        spawn_as(
            token.as_ref(),
            executable,
            &arguments,
            log,
            None,
            Some(output),
            &start.variables,
        )
    }
    #[cfg(not(windows))]
    {
        spawn_with_output(executable, &arguments, log, Some(output), &start.variables)
    }
}

#[cfg(windows)]
pub(crate) fn ordinary_token_if_needed() -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use paneflow_process::rights::{kept_by_this_process, ordinary_token};
    match kept_by_this_process()? {
        None => Ok(None),
        Some(_) => ordinary_token().map(Some),
    }
}

#[cfg(windows)]
pub struct DetachedChild {
    process: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for DetachedChild {}

#[cfg(windows)]
impl std::os::windows::io::AsRawHandle for DetachedChild {
    fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
        self.process
    }
}

#[cfg(windows)]
impl DetachedChild {
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        match unsafe { WaitForSingleObject(self.process, 0) } {
            WAIT_OBJECT_0 => self.exit_status().map(Some),
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn kill(&mut self) -> io::Result<()> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        if unsafe { TerminateProcess(self.process, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        if unsafe { WaitForSingleObject(self.process, INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        self.exit_status()
    }

    fn exit_status(&self) -> io::Result<ExitStatus> {
        use std::os::windows::process::ExitStatusExt;
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        let mut code = 0u32;
        if unsafe { GetExitCodeProcess(self.process, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ExitStatus::from_raw(code))
    }
}

#[cfg(windows)]
impl Drop for DetachedChild {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.process);
        }
    }
}

#[cfg(windows)]
struct ProcThreadAttributeList(Vec<u8>);

#[cfg(windows)]
impl ProcThreadAttributeList {
    fn with_inherited_handles(
        handles: &[windows_sys::Win32::Foundation::HANDLE],
    ) -> io::Result<Self> {
        use windows_sys::Win32::System::Threading::{
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            UpdateProcThreadAttribute,
        };
        let mut size = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        }
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u8; size];
        let list = buffer.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let updated = unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast_mut().cast(),
                std::mem::size_of_val(handles),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if updated == 0 {
            let error = io::Error::last_os_error();
            unsafe {
                windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList(list);
            }
            return Err(error);
        }
        Ok(Self(buffer))
    }

    fn as_ptr(&mut self) -> windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

#[cfg(windows)]
impl Drop for ProcThreadAttributeList {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList(self.as_ptr());
        }
    }
}

#[cfg(windows)]
fn inheritable(file: &File) -> io::Result<windows_sys::Win32::Foundation::HANDLE> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let handle = file.as_raw_handle().cast();
    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(handle)
}

#[cfg(windows)]
fn environment_block(
    inherited: impl Iterator<Item = (OsString, OsString)>,
    added: &[(OsString, OsString)],
) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    let mut variables = std::collections::BTreeMap::new();
    for (name, value) in inherited.chain(added.iter().cloned()) {
        variables.insert(name.to_string_lossy().to_uppercase(), (name, value));
    }
    let mut block = Vec::new();
    for (name, value) in variables.values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(windows)]
pub(crate) fn quote_windows_argument(argument: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut quoted = vec![u16::from(b'"')];
    let mut backslashes = 0usize;
    for unit in argument.encode_wide() {
        if unit == u16::from(b'\\') {
            backslashes += 1;
            continue;
        }
        if unit == u16::from(b'"') {
            quoted.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
        } else {
            quoted.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        }
        backslashes = 0;
        quoted.push(unit);
    }
    quoted.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
    quoted.push(u16::from(b'"'));
    quoted
}

#[cfg(windows)]
fn spawn_with_output(
    executable: &Path,
    arguments: &[&std::ffi::OsStr],
    log: Option<File>,
    output: Option<io::PipeWriter>,
    env: &[(OsString, OsString)],
) -> Result<DetachedChild, BootstrapError> {
    spawn_as(None, executable, arguments, log, None, output, env)
}

#[cfg(windows)]
pub const WINDOWS_RETRY_DELAYS: [u32; 2] = [10_000, 60_000];
#[cfg(windows)]
pub const WINDOWS_RETRY_RESET: u32 = 86_400;

#[cfg(windows)]
pub fn login_supervisor_record(home: &Path) -> PathBuf {
    paneflow_home::host_dir_in(home).join("login-supervisor.json")
}

#[cfg(windows)]
pub fn login_stop_event(home: &Path, pid: u32) -> Vec<u16> {
    login_event(home, pid, "Stop")
}

#[cfg(windows)]
pub fn login_update_event(home: &Path, pid: u32) -> Vec<u16> {
    login_event(home, pid, "Update")
}

#[cfg(windows)]
fn login_event(home: &Path, pid: u32, action: &str) -> Vec<u16> {
    let hash = paneflow_home::home_fingerprint(home);
    format!(r"Global\PaneflowServer-{hash}-{action}-{pid}")
        .encode_utf16()
        .chain([0])
        .collect()
}

#[cfg(windows)]
pub fn spawn_service_child(
    executable: &Path,
    arguments: &[OsString],
    output: Option<io::PipeWriter>,
) -> io::Result<(DetachedChild, io::PipeWriter)> {
    let token = ordinary_token_if_needed()?;
    let (input, stop) = io::pipe()?;
    let mut arguments: Vec<_> = arguments.iter().map(OsString::as_os_str).collect();
    arguments.extend([REDUCED_RIGHTS_FLAG, "--ready-stdout"].map(std::ffi::OsStr::new));
    let child = spawn_as(
        token.as_ref(),
        executable,
        &arguments,
        None,
        Some(input),
        output,
        &[],
    )
    .map_err(io::Error::other)?;
    Ok((child, stop))
}

#[cfg(windows)]
pub fn spawn_service(
    executable: &Path,
    arguments: &[OsString],
) -> io::Result<(DetachedChild, io::PipeWriter)> {
    let (ready, output) = io::pipe()?;
    let (mut child, stop) = spawn_service_child(executable, arguments, Some(output))?;
    if let Err(error) = await_ready(ready, Instant::now() + LIVE_START_WAIT) {
        drop(stop);
        if child.kill().is_ok() {
            let _ = child.wait();
        }
        return Err(error);
    }
    Ok((child, stop))
}

#[cfg(windows)]
pub(crate) fn spawn_as(
    token: Option<&std::os::windows::io::OwnedHandle>,
    executable: &Path,
    arguments: &[&std::ffi::OsStr],
    log: Option<File>,
    input: Option<io::PipeReader>,
    output: Option<io::PipeWriter>,
    env: &[(OsString, OsString)],
) -> Result<DetachedChild, BootstrapError> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessAsUserW, CreateProcessW, DETACHED_PROCESS, EXTENDED_STARTUPINFO_PRESENT,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };
    let spawn_failed = |source: io::Error| BootstrapError::SpawnFailed {
        executable: executable.to_path_buf(),
        source,
    };
    let stdin = match input {
        Some(reader) => File::from(std::os::windows::io::OwnedHandle::from(reader)),
        None => File::open("NUL").map_err(spawn_failed)?,
    };
    let stdout = match output {
        Some(writer) => File::from(std::os::windows::io::OwnedHandle::from(writer)),
        None => File::create("NUL").map_err(spawn_failed)?,
    };
    let stderr = match log {
        Some(file) => file,
        None => File::create("NUL").map_err(spawn_failed)?,
    };
    let handles = [
        inheritable(&stdin).map_err(spawn_failed)?,
        inheritable(&stdout).map_err(spawn_failed)?,
        inheritable(&stderr).map_err(spawn_failed)?,
    ];
    let mut attributes =
        ProcThreadAttributeList::with_inherited_handles(&handles).map_err(spawn_failed)?;
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[2];
    startup.lpAttributeList = attributes.as_ptr();
    let mut program: Vec<u16> = executable.as_os_str().encode_wide().collect();
    program.push(0);
    let mut command_line = quote_windows_argument(executable.as_os_str());
    for argument in arguments {
        command_line.push(u16::from(b' '));
        command_line.extend(quote_windows_argument(argument));
    }
    command_line.push(0);
    let environment = (!env.is_empty()).then(|| environment_block(std::env::vars_os(), env));
    let mut information: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let flags = CREATE_BREAKAWAY_FROM_JOB
        | CREATE_NEW_PROCESS_GROUP
        | DETACHED_PROCESS
        | CREATE_UNICODE_ENVIRONMENT
        | EXTENDED_STARTUPINFO_PRESENT;
    let environment = environment
        .as_ref()
        .map_or(std::ptr::null(), |block| block.as_ptr().cast());
    let created = unsafe {
        match token {
            Some(token) => CreateProcessAsUserW(
                token.as_raw_handle(),
                program.as_ptr(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                environment,
                std::ptr::null(),
                &startup.StartupInfo,
                &mut information,
            ),
            None => CreateProcessW(
                program.as_ptr(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                environment,
                std::ptr::null(),
                &startup.StartupInfo,
                &mut information,
            ),
        }
    };
    if created == 0 {
        return Err(classify_spawn_error(executable, io::Error::last_os_error()));
    }
    unsafe {
        CloseHandle(information.hThread);
    }
    Ok(DetachedChild {
        process: information.hProcess,
    })
}

#[cfg(windows)]
fn classify_spawn_error(executable: &Path, source: io::Error) -> BootstrapError {
    if source.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
        return BootstrapError::BreakawayDenied(source);
    }
    BootstrapError::SpawnFailed {
        executable: executable.to_path_buf(),
        source,
    }
}

#[cfg(not(windows))]
fn classify_spawn_error(executable: &Path, source: io::Error) -> BootstrapError {
    BootstrapError::SpawnFailed {
        executable: executable.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Service {
        answers_from_start: usize,
        starts: std::cell::Cell<usize>,
        failure_resets: std::cell::Cell<usize>,
    }

    impl crate::service::ServiceManager for Service {
        fn available(&self) -> Result<(), crate::service::ServiceError> {
            Ok(())
        }

        fn install(
            &self,
            _: &crate::service::Definition,
        ) -> Result<crate::service::Installed, crate::service::ServiceError> {
            unreachable!("a start installs nothing")
        }

        fn refresh(
            &self,
            _: &Path,
            _: &Path,
            _: &[String],
        ) -> Result<(), crate::service::ServiceError> {
            unreachable!("a start rewrites nothing")
        }

        fn repair(&self, _: &Path, _: &Path) -> Result<bool, crate::service::ServiceError> {
            Ok(false)
        }

        fn remove(
            &self,
            _: &Path,
        ) -> Result<Option<crate::service::Removed>, crate::service::ServiceError> {
            unreachable!("a start removes nothing")
        }

        fn has_definition(&self, _: &Path) -> bool {
            true
        }

        fn state(
            &self,
            _: &Path,
        ) -> Result<Option<crate::service::ServiceState>, crate::service::ServiceError> {
            Ok(None)
        }

        fn start(
            &self,
            home: &Path,
            after_failures: bool,
        ) -> Result<(), crate::service::ServiceError> {
            self.starts.set(self.starts.get() + 1);
            if after_failures {
                self.failure_resets.set(self.failure_resets.get() + 1);
            }
            if self.answers_from_start == 0 {
                return Err(crate::service::ServiceError::Refused(
                    "the service gave up".into(),
                ));
            }
            if self.starts.get() == self.answers_from_start {
                let endpoint = host_endpoint_path(home);
                let host = crate::SessionHost::open(home, &endpoint, crate::HostTimings::default())
                    .unwrap();
                let (listening, listens) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    crate::serve(host, &endpoint, Default::default(), || {
                        listening.send(()).unwrap();
                        Ok(())
                    })
                });
                listens.recv().unwrap();
            }
            Ok(())
        }

        fn stop(&self, _: &Path) -> Result<(), crate::service::ServiceError> {
            Ok(())
        }
    }

    #[test]
    fn a_service_still_ending_its_last_server_is_started_again() {
        let home = tempfile::tempdir().unwrap();
        let service = Service {
            answers_from_start: 2,
            starts: Default::default(),
            failure_resets: Default::default(),
        };
        let adopted = start_through(
            &service,
            Path::new("paneflow"),
            home.path(),
            "test",
            &HostStart {
                after_failures: true,
                ..HostStart::default()
            },
        )
        .unwrap();
        assert!(adopted.started);
        assert_eq!(service.starts.get(), 2);
        assert_eq!(
            service.failure_resets.get(),
            if cfg!(windows) { 1 } else { 2 }
        );
        stop_incompatible_host(home.path(), &host_endpoint_path(home.path()), |_| {}).unwrap();
    }

    #[test]
    fn a_service_that_cannot_start_is_reported_and_no_server_replaces_it() {
        let home = tempfile::tempdir().unwrap();
        let service = Service {
            answers_from_start: 0,
            starts: Default::default(),
            failure_resets: Default::default(),
        };
        let start = |start: &HostStart| {
            start_through(&service, Path::new("paneflow"), home.path(), "test", start)
                .unwrap_err()
                .to_string()
        };
        let with_options = HostStart {
            flags: vec!["--log-level=debug".into()],
            ..HostStart::default()
        };
        assert!(start(&with_options).contains("paneflow server install -- OPTIONS"));
        assert_eq!(service.starts.get(), 0);
        assert_eq!(start(&HostStart::default()), "the service gave up");
        assert_eq!(service.starts.get(), 1);
        assert!(!host_endpoint_path(home.path()).exists());
    }

    #[test]
    fn legacy_migration_requires_the_same_line_only_host_before_and_after_consent() {
        use interprocess::local_socket::prelude::*;
        use paneflow_ipc_client::line_wire::{LineRead, Wire};
        use serde_json::{Value, json};
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let endpoint = host_endpoint_path(home);
        let host =
            crate::SessionHost::open(home, &endpoint, crate::HostTimings::default()).unwrap();
        let identity = host.identity().clone();
        let listener = crate::server::bind_owner_only(&endpoint, "legacy-test").unwrap();
        let fixture = std::thread::spawn(move || {
            for attempt in 0..4 {
                let mut wire = Wire::new(
                    listener.accept().unwrap(),
                    crate::protocol::MAX_CONTROL_FRAME_BYTES,
                )
                .unwrap();
                let mut read = || wire.read_line(PROBE_PATIENCE).unwrap();
                assert!(
                    matches!(read(), LineRead::Line(line) if line.starts_with("GET /api/control "))
                );
                assert!(matches!(read(), LineRead::Line(line) if line.trim().is_empty()));
                if attempt == 0 {
                    continue;
                }
                wire.write_json(&json!({"jsonrpc":"2.0", "id":null, "error":{"code":-32700}}))
                    .unwrap();
                let LineRead::Line(line) = wire.read_line(PROBE_PATIENCE).unwrap() else {
                    panic!("no hello")
                };
                let hello: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(hello["method"], "host.hello");
                assert_eq!(hello["params"]["client"], "paneflow-desktop-bootstrap");
                wire.write_json(&crate::protocol::result_envelope(
                    &hello["id"],
                    json!(identity),
                ))
                .unwrap();
                if attempt < 3 {
                    assert!(matches!(
                        wire.read_line(PROBE_PATIENCE),
                        Ok(LineRead::Eof) | Err(_)
                    ));
                    continue;
                }
                let LineRead::Line(line) = wire.read_line(PROBE_PATIENCE).unwrap() else {
                    panic!("no shutdown")
                };
                let request: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["method"], "host.shutdown");
                assert_eq!(request["params"]["force"], true);
                wire.write_json(&crate::protocol::error_envelope(
                    &request["id"],
                    -32035,
                    "cannot save",
                    None,
                ))
                .unwrap();
            }
        });
        assert!(legacy_host(home).is_none());
        let confirmed = legacy_host(home).unwrap();
        let mut stale = confirmed.clone();
        stale.host_instance = crate::HostInstanceToken::new();
        let migrate =
            |identity| migrate_legacy_host(home, identity, "test", || Ok(home.join("missing")));
        assert!(migrate(&stale).unwrap_err().to_string().contains("changed"));
        assert!(
            migrate(&confirmed)
                .unwrap_err()
                .to_string()
                .contains("cannot save")
        );
        fixture.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_left_unanswered_does_not_hide_that_the_host_went_away() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = home.path().join("unanswered.sock");
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let gone = endpoint.clone();
        let holder = std::thread::spawn(move || {
            let (held, _) = listener.accept().unwrap();
            std::fs::remove_file(&gone).unwrap();
            let _ = released.recv();
            drop(listener);
            drop(held);
        });
        let outcome = probe_within_windows(
            home.path(),
            &endpoint,
            &ClientHello::local("unanswered-probe"),
            Instant::now() + PROBE_PATIENCE,
            Duration::from_millis(100),
            |_| (),
        );
        let _ = release.send(());
        holder.join().unwrap();
        assert!(
            matches!(outcome, Probe::Unreachable(_)),
            "a probe stuck on its first connection never saw the host leave: {outcome:?}"
        );
    }

    #[cfg(target_os = "macos")]
    fn fill_accept_backlog(endpoint: &Path) -> Vec<std::os::unix::net::UnixStream> {
        let mut queued = Vec::new();
        loop {
            match std::os::unix::net::UnixStream::connect(endpoint) {
                Ok(stream) => queued.push(stream),
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => return queued,
                Err(error) => panic!("cannot queue on {}: {error}", endpoint.display()),
            }
            assert!(queued.len() <= 4096, "the accept backlog never filled");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_live_host_whose_accept_backlog_is_full_probes_as_busy_rather_than_absent() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = home.path().join("full.sock");
        let host = crate::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
            .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        let queued = fill_accept_backlog(&endpoint);
        let outcome = probe_within(
            home.path(),
            &endpoint,
            &ClientHello::local("full-queue-probe"),
            Instant::now() + Duration::from_millis(150),
        );
        drop(queued);
        drop(listener);
        drop(host);
        match outcome {
            Probe::Busy(message) => {
                assert!(message.contains("connection queue is full"), "{message}");
            }
            other => panic!("a live host with a full queue must probe as busy, got {other:?}"),
        }
    }

    #[cfg(unix)]
    fn exited_process() -> (u32, Option<u64>) {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = crate::process::process_start_time(pid);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(started.is_some(), "no start time for the live child {pid}");
        (pid, started)
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_endpoint_left_by_a_dead_or_replaced_host_probes_as_unreachable() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = home.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
        assert!(
            endpoint.exists(),
            "the stale socket file was not left behind"
        );
        let hello = ClientHello::local("stale-probe");
        assert!(matches!(
            probe(home.path(), &endpoint, &hello),
            Probe::Unreachable(_)
        ));
        let record = paneflow_home::host_instance_record_path_in(home.path());
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let this_process = std::process::id();
        let (dead, dead_started) = exited_process();
        let reused_started = crate::process::process_start_time(this_process).map(|at| at + 1);
        for (pid, started) in [
            (dead, dead_started),
            (this_process, reused_started),
            (this_process, None),
        ] {
            let owner = serde_json::json!({
                "pid": pid,
                "endpoint": endpoint.display().to_string(),
                "process_started_at": started,
            });
            std::fs::write(&record, serde_json::to_vec(&owner).unwrap()).unwrap();
            let outcome = probe(home.path(), &endpoint, &hello);
            assert!(
                matches!(outcome, Probe::Unreachable(_)),
                "{owner}: {outcome:?}"
            );
        }
    }

    #[test]
    fn replacement_preflight_and_wrong_home_never_stop_live_sessions() {
        let home = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let host = crate::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
            .unwrap();
        let server =
            crate::ServerHandle::spawn(std::sync::Arc::clone(&host), endpoint.clone()).unwrap();
        let created = host.create(crate::CreateSession::default()).unwrap();
        let session = &created.manifest.session;
        let identity = created.manifest.process;
        let controller = package.path().join(crate::helpers::file_name("paneflow"));
        let replacement = package.path().join(SERVER_EXECUTABLE_FILE_NAME);
        let helper = package
            .path()
            .join(crate::helpers::file_name(crate::helpers::AI_HOOK_STEM));
        for build in ["0.0.0-old", "999.0.0-new", env!("CARGO_PKG_VERSION")] {
            let mut hello = ClientHello::local("compatibility-live");
            hello.build = Some(build.into());
            let mut client = HostClient::connect(&endpoint, &hello).unwrap();
            let attached = client.terminal(&endpoint, session).unwrap();
            assert!(!attached.snapshot.is_empty());
            attached
                .stream
                .close(crate::data_stream::CLOSE_STREAM_ENDED);
            assert_eq!(
                client.identity().host_instance,
                host.identity().host_instance
            );
            assert_eq!(client.inspect(session).unwrap().manifest.process, identity);
        }
        for protocol_mismatch in [true, false] {
            let mut hello = ClientHello::local("compatibility-live");
            if protocol_mismatch {
                hello.protocol += 1;
            } else {
                hello.engine.as_mut().unwrap().source_sha = "different-engine".into();
            }
            assert!(matches!(
                HostClient::connect(&endpoint, &hello),
                Err(HostClientError::Incompatible(_))
            ));
            assert!(host.inspect(session).unwrap().live);
            assert_eq!(host.inspect(session).unwrap().manifest.process, identity);
        }
        for stage in 0..3 {
            if stage == 1 {
                std::fs::write(&replacement, b"replacement").unwrap();
            }
            if stage == 2 {
                std::fs::create_dir(&helper).unwrap();
            }
            assert!(stop_for_replacement(&controller, home.path(), &endpoint).is_err());
            let current = host.inspect(session).unwrap();
            assert!(current.live);
            assert_eq!(current.manifest.process, identity);
            assert_eq!(current.manifest.generation, created.manifest.generation);
        }
        assert!(stop_incompatible_host(package.path(), &endpoint, |_| {}).is_err());
        assert!(host.inspect(session).unwrap().live);
        host.stop(session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn the_server_executable_is_resolved_beside_the_controller_and_never_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let controller = dir.path().join("paneflow");
        std::fs::write(&controller, b"").unwrap();
        let expected = dir
            .path()
            .join(format!("paneflow-server{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(
            SERVER_EXECUTABLE_FILE_NAME,
            crate::helpers::file_name(SERVER_EXECUTABLE_STEM)
        );
        std::fs::write(dir.path().join(LEGACY_HOST_EXECUTABLE_FILE_NAME), b"").unwrap();
        assert!(matches!(
            resolve_server_executable(&controller),
            Err(BootstrapError::HostExecutableMissing(path)) if path == expected
        ));
        std::fs::write(&expected, b"").unwrap();
        assert_eq!(resolve_server_executable(&controller).unwrap(), expected);
    }

    #[test]
    fn an_explicit_stop_retires_a_running_host_so_a_replacement_can_take_the_endpoint() {
        let home = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let endpoint = PathBuf::from(format!(
            r"\\.\pipe\paneflow-host-retire-{}",
            std::process::id()
        ));
        #[cfg(unix)]
        let endpoint = home.path().join("retire.sock");
        let host =
            crate::host::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
                .unwrap();
        let server = crate::server::ServerHandle::spawn(host, endpoint.clone()).unwrap();
        let hello = ClientHello::control("retire-test");
        assert!(matches!(
            probe(home.path(), &endpoint, &hello),
            Probe::Running(_)
        ));

        stop_incompatible_host(home.path(), &endpoint, |_| {}).unwrap();

        assert!(matches!(
            probe(home.path(), &endpoint, &hello),
            Probe::Unreachable(_)
        ));
        let _ = server.stop();
    }

    #[test]
    fn a_stop_is_over_once_another_server_took_the_home() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let successor =
            crate::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
                .unwrap();
        let of_the_successor = successor.identity().host_instance.clone();

        let ended = PreviousServer {
            limit: Duration::from_secs(3),
            deadline: Instant::now() + Duration::from_secs(3),
            ..PreviousServer::of(home.path(), &endpoint)
        }
        .await_end_of(&HostInstanceToken::new());
        let held = PreviousServer {
            limit: Duration::from_secs(3),
            deadline: Instant::now() + Duration::from_secs(3),
            ..PreviousServer::of(home.path(), &endpoint)
        }
        .await_end_of(&of_the_successor);

        assert!(ended.is_ok(), "{ended:?}");
        assert!(
            matches!(held, Err(BootstrapError::HomeStillHeld { .. })),
            "{held:?}"
        );
    }

    fn open_an_app(home: &Path) -> Result<HostAdoption, BootstrapError> {
        ensure_host_with(home, "opened-late", HostLifetime::EndsWithCaller, || {
            Err(BootstrapError::Prepare("a new server is needed".into()))
        })
    }

    fn hang_up_on_the_next_client(listener: &interprocess::local_socket::Listener) {
        use interprocess::local_socket::traits::Listener as _;
        let stream = listener.accept().unwrap();
        let (mut recv, _send) = paneflow_wire::Duplex::accepted(stream, Vec::new())
            .unwrap()
            .split();
        paneflow_wire::http::read_head(&mut recv, 4096, Instant::now() + PROBE_PATIENCE).unwrap();
    }

    #[test]
    fn an_app_whose_connection_the_ending_server_drops_waits_for_the_end_and_starts_a_new_one() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let ending = OwnerLock::acquire(home.path(), Duration::ZERO).unwrap();
        let listener = crate::server::bind_owner_only(&endpoint, "ending-server").unwrap();
        let server = std::thread::spawn(move || {
            hang_up_on_the_next_client(&listener);
            drop(listener);
            #[cfg(unix)]
            assert!(
                !endpoint.exists(),
                "a closed listener takes its endpoint away"
            );
            std::thread::sleep(REPLACEMENT_RECHECK * 2);
            drop(ending);
        });

        let opened = open_an_app(home.path());

        server.join().unwrap();
        assert!(
            opened
                .as_ref()
                .is_err_and(|error| error.to_string().contains("a new server is needed")),
            "{opened:?}"
        );
    }

    #[test]
    fn an_app_says_so_when_the_endpoint_drops_every_connection() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let listener = crate::server::bind_owner_only(&endpoint, "faulty-server").unwrap();
        let server = std::thread::spawn(move || {
            hang_up_on_the_next_client(&listener);
            hang_up_on_the_next_client(&listener);
        });

        let opened = open_an_app(home.path());

        assert!(
            matches!(opened, Err(BootstrapError::EndpointFaulted(..))),
            "{opened:?}"
        );
        server.join().unwrap();
    }

    #[test]
    fn a_server_that_accepts_after_several_seconds_is_reported_running() {
        let home = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let host = crate::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
            .unwrap();
        let instance = host.identity().host_instance.clone();
        let bound = endpoint.clone();
        let (listening, listens) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            crate::serve(host, &bound, Default::default(), || {
                listening.send(()).unwrap();
                std::thread::sleep(Duration::from_secs(4));
                Ok(())
            })
        });
        listens.recv().unwrap();

        let outcome = probe(home.path(), &endpoint, &ClientHello::local("late-accept"));

        assert!(
            matches!(&outcome, Probe::Running(identity) if identity.host_instance == instance),
            "{outcome:?}"
        );
        stop_incompatible_host(home.path(), &endpoint, |_| {}).unwrap();
        server.join().unwrap().unwrap();
    }

    #[test]
    fn a_server_that_leaves_the_first_hello_unanswered_is_asked_again() {
        use interprocess::local_socket::traits::Listener as _;
        use paneflow_wire::control::{CONTROL_PATH, CONTROL_SUBPROTOCOL};
        use paneflow_wire::http::{FrontDoor, FrontDoorLimits};
        let home = tempfile::tempdir().unwrap();
        let endpoint = host_endpoint_path(home.path());
        let host = crate::SessionHost::open(home.path(), &endpoint, crate::HostTimings::default())
            .unwrap();
        let instance = host.identity().host_instance.clone();
        let listener = crate::server::bind_owner_only(&endpoint, "slow-server").unwrap();
        let server = std::thread::spawn(move || {
            let accepted =
                || paneflow_wire::Duplex::accepted(listener.accept().unwrap(), Vec::new()).unwrap();
            let busy = FrontDoor::new(FrontDoorLimits::default()).websocket(
                CONTROL_PATH,
                CONTROL_SUBPROTOCOL,
                std::sync::Arc::new(|mut upgrade| {
                    let deadline = Instant::now() + PROBE_PATIENCE;
                    upgrade.reader.discard(deadline, usize::MAX);
                }),
            );
            busy.serve(accepted());
            crate::server::api_lane::front_door(host, Default::default()).serve(accepted());
        });

        let outcome = probe(home.path(), &endpoint, &ClientHello::local("patient"));

        assert!(
            matches!(&outcome, Probe::Running(identity) if identity.host_instance == instance),
            "{outcome:?}"
        );
        server.join().unwrap();
    }

    fn first_step_seen_by_a_waiter(home: &Path) -> StartupStep {
        let (seen, sees) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let holder = BootstrapLock::acquire(home, &|_| {}).unwrap();
            scope.spawn(move || {
                let report = |step| seen.send(step).unwrap_or_default();
                BootstrapLock::acquire(home, &report).map(drop).unwrap();
            });
            let step = sees.recv().unwrap();
            drop(holder);
            step
        })
    }

    #[test]
    fn every_waiter_sees_each_step_of_the_lock_holder_and_the_file_goes_with_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let steps = [
            StartupStep::StoppingPrevious,
            StartupStep::Restoring,
            StartupStep::Starting,
        ];
        std::thread::scope(|scope| {
            let mut holder = BootstrapLock::acquire(home, &|_| {}).unwrap();
            let windows = [(); 2].map(|()| {
                let (seen, sees) = std::sync::mpsc::channel();
                scope.spawn(move || {
                    let report = |step| seen.send(step).unwrap_or_default();
                    BootstrapLock::acquire(home, &report).map(drop).unwrap();
                });
                sees
            });
            for sees in &windows {
                assert_eq!(sees.recv().unwrap(), StartupStep::HeldElsewhere);
            }
            for step in steps {
                holder.enter(step);
                for sees in &windows {
                    assert_eq!(sees.recv().unwrap(), step);
                }
            }
            drop(holder);
        });
        assert!(!startup_step_path(home).exists());
    }

    #[test]
    fn a_step_left_by_a_crash_or_written_by_a_stranger_is_never_shown() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert_eq!(
            first_step_seen_by_a_waiter(home),
            StartupStep::HeldElsewhere,
            "a holder that publishes no step"
        );
        let this_process = ProcessIdentity::capture(std::process::id());
        let written_by = |started_at| {
            serde_json::json!({
                "step": "restoring",
                "pid": this_process.pid,
                "started_at": started_at,
            })
        };
        let live = written_by(this_process.started_at);
        let mut unknown_step = live.clone();
        unknown_step["step"] = "<b>Call this number</b>".into();
        let mut too_long = live.clone();
        too_long["padding"] = "x".repeat(MAX_STARTUP_STEP_BYTES as usize).into();
        let crashed = written_by(this_process.started_at.map(|at| at + 1));
        for (left, seen) in [
            (live.to_string(), StartupStep::Restoring),
            (crashed.to_string(), StartupStep::HeldElsewhere),
            (written_by(None).to_string(), StartupStep::HeldElsewhere),
            (unknown_step.to_string(), StartupStep::HeldElsewhere),
            (too_long.to_string(), StartupStep::HeldElsewhere),
            ("{\"step\":".to_string(), StartupStep::HeldElsewhere),
        ] {
            std::fs::write(startup_step_path(home), &left).unwrap();
            assert_eq!(first_step_seen_by_a_waiter(home), seen, "{left}");
        }
    }

    #[test]
    fn a_window_opened_during_a_restart_looks_for_a_legacy_host_only_briefly() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert_eq!(legacy_patience(home), REQUEST_DEADLINE);
        let restart = BootstrapLock::acquire(home, &|_| {}).unwrap();
        assert_eq!(legacy_patience(home), FIRST_ANSWER_WINDOW);
        drop(restart);
        assert_eq!(legacy_patience(home), REQUEST_DEADLINE);
    }

    #[test]
    fn a_second_owner_lock_on_the_same_home_is_refused_while_the_first_lives() {
        let home = tempfile::tempdir().unwrap();
        let wait = Duration::from_millis(25);
        let first = OwnerLock::acquire(home.path(), wait).unwrap();
        let expected = paneflow_home::host_dir_in(home.path()).join(OWNER_LOCK_FILE_NAME);
        assert!(matches!(
            OwnerLock::acquire(home.path(), wait),
            Err(OwnerLockError::Held(path)) if path == expected
        ));
        drop(first);
        OwnerLock::acquire(home.path(), wait).unwrap();
    }

    #[test]
    fn a_released_lock_is_free_even_while_a_copy_of_its_handle_lives() {
        let home = tempfile::tempdir().unwrap();
        let owner = OwnerLock::acquire(home.path(), Duration::ZERO).unwrap();
        let startup = BootstrapLock::acquire(home.path(), &|_| {}).unwrap();
        let copies = [&owner._held, &startup._held].map(|held| held.0.try_clone().unwrap());

        assert!(matches!(
            OwnerLock::acquire(home.path(), Duration::ZERO),
            Err(OwnerLockError::Held(_))
        ));
        assert!(BootstrapLock::is_held(home.path()));
        drop((owner, startup));

        OwnerLock::acquire(home.path(), Duration::ZERO).unwrap();
        assert!(!BootstrapLock::is_held(home.path()));
        drop(copies);
    }

    #[test]
    fn a_program_started_while_a_home_is_owned_gets_no_copy_of_its_lock() {
        use std::process::{Command, Stdio};

        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(OWNER_LOCK_FILE_NAME);
        let owned = open_lock_file(&path).unwrap();
        owned.try_lock().unwrap();
        let mut waiting = if cfg!(windows) {
            let mut command = Command::new("cmd.exe");
            command.args(["/D", "/C", "set /p line="]);
            command
        } else {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "read line"]);
            command
        };
        let mut program = waiting
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();

        drop(owned);
        let successor = OwnerLock::acquire_at(&path, Duration::ZERO);
        let still_runs = program.try_wait().unwrap().is_none();
        drop(program.stdin.take());
        program.wait().unwrap();

        assert!(still_runs, "the program outlives the lock");
        assert!(successor.is_ok(), "{:?}", successor.err());
    }

    #[test]
    fn a_zero_owner_lock_wait_tries_the_lock_once_and_takes_it_when_free() {
        let home = tempfile::tempdir().unwrap();
        let first = OwnerLock::acquire(home.path(), Duration::ZERO).unwrap();
        assert!(matches!(
            OwnerLock::acquire(home.path(), Duration::ZERO),
            Err(OwnerLockError::Held(_))
        ));
        drop(first);
        OwnerLock::acquire(home.path(), Duration::ZERO).unwrap();
    }

    #[test]
    fn an_unreachable_endpoint_probes_as_unreachable_and_a_missing_record_reads_as_none() {
        let home = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let endpoint = PathBuf::from(format!(
            r"\\.\pipe\paneflow-host-probe-{}",
            std::process::id()
        ));
        #[cfg(unix)]
        let endpoint = home.path().join("absent.sock");
        assert!(matches!(
            probe(home.path(), &endpoint, &ClientHello::local("probe-test")),
            Probe::Unreachable(_)
        ));
        assert!(read_instance_record(home.path()).is_none());
    }

    #[test]
    fn a_missing_host_executable_is_a_bounded_error_before_anything_is_spawned() {
        let home = tempfile::tempdir().unwrap();
        let controller = home.path().join("controller");
        std::fs::write(&controller, b"").unwrap();
        let error = ensure_host_running(home.path(), &controller, "bootstrap-test").unwrap_err();
        assert!(matches!(error, BootstrapError::HostExecutableMissing(_)));
        assert!(
            !paneflow_home::host_instance_record_path_in(home.path()).exists(),
            "no owner record appears without a running host"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_program_started_with_reduced_rights_gets_its_arguments_and_its_output() {
        use paneflow_process::rights::{ORDINARY_INTEGRITY, integrity_of_process, ordinary_token};
        let folder = tempfile::tempdir().unwrap();
        let (mut reader, writer) = io::pipe().unwrap();
        let mut child = spawn_as(
            Some(&ordinary_token().unwrap()),
            Path::new(r"C:\Windows\System32\ping.exe"),
            &["-n", "30", "127.0.0.1"].map(std::ffi::OsStr::new),
            detached_log_file(&folder.path().join("server.log")).ok(),
            None,
            Some(writer),
            &[],
        )
        .unwrap();
        let mut said = Vec::new();
        while !String::from_utf8_lossy(&said).contains("127.0.0.1") {
            let mut byte = [0];
            reader.read_exact(&mut byte).unwrap();
            said.extend(byte);
        }
        let pid = unsafe { windows_sys::Win32::System::Threading::GetProcessId(child.process) };
        assert_eq!(integrity_of_process(pid).unwrap(), ORDINARY_INTEGRITY);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_rights_of_a_running_server_are_those_of_the_process_that_holds_its_pipe() {
        use paneflow_process::rights::{ORDINARY_INTEGRITY, integrity_of_this_process};
        let endpoint = PathBuf::from(format!(r"\\.\pipe\paneflow-rights-{}", std::process::id()));
        assert!(matches!(
            has_administrator_rights(&endpoint),
            Err(BootstrapError::RightsUnknown(..))
        ));
        let held = crate::server::bind_owner_only(&endpoint, "rights").unwrap();
        std::thread::spawn(move || {
            use interprocess::local_socket::traits::Listener as _;
            while held.accept().is_ok() {}
        });
        assert_eq!(process_serving(&endpoint).unwrap(), std::process::id());
        let checked = has_administrator_rights(&endpoint);
        if integrity_of_this_process().unwrap() > ORDINARY_INTEGRITY {
            assert!(checked.is_ok());
        } else {
            assert!(matches!(checked, Err(BootstrapError::AlreadyOrdinary(_))));
        }
    }

    #[cfg(windows)]
    const BREAKAWAY_DENIED_PROBE: &str = "PANEFLOW_BREAKAWAY_DENIED_PROBE";

    #[cfg(windows)]
    #[test]
    #[ignore = "helper subprocess for the breakaway denial test"]
    fn breakaway_denied_probe() {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        if std::env::var_os(BREAKAWAY_DENIED_PROBE).is_none() {
            return;
        }
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        assert!(set != 0);
        assert!(unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) } != 0);

        let log = tempfile::tempdir().unwrap();
        let executable = std::env::current_exe().unwrap();
        let spawned = spawn_detached(
            &executable,
            &[std::ffi::OsStr::new("--list")],
            &log.path().join("host.log"),
        );
        assert!(
            matches!(spawned, Err(BootstrapError::BreakawayDenied(_))),
            "a job without breakaway must surface BreakawayDenied, got {:?}",
            spawned.err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_job_that_denies_breakaway_reports_it_without_starting_a_host() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "bootstrap::tests::breakaway_denied_probe",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env(BREAKAWAY_DENIED_PROBE, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "the probe subprocess failed: {status}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_detached_child_inherits_no_descriptor_left_without_close_on_exec() {
        use std::os::fd::{FromRawFd, OwnedFd};

        let mut ends: [libc::c_int; 2] = [-1; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let pipe: Vec<OwnedFd> = ends
            .iter()
            .map(|&end| unsafe { OwnedFd::from_raw_fd(end) })
            .collect();
        let pipe_target = std::fs::read_link(format!("/proc/self/fd/{}", ends[0])).unwrap();
        let log_dir = tempfile::tempdir().unwrap();
        let log = log_dir.path().join("child.log");
        let mut child = spawn_detached(
            Path::new("sh"),
            &[
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new("echo ready >&2; exec sleep 600"),
            ],
            &log,
        )
        .unwrap();
        let started = || std::fs::read_to_string(&log).is_ok_and(|text| text == "ready\n");
        let deadline = Instant::now() + STARTUP_WAIT;
        while !started() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready = started();
        let inherited: Vec<PathBuf> = std::fs::read_dir(format!("/proc/{}/fd", child.0.id()))
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|target| *target == pipe_target)
            .collect();
        let _ = child.kill();
        let _ = child.wait();
        drop(pipe);
        assert!(ready, "the detached child never reported that it started");
        assert!(
            inherited.is_empty(),
            "the detached child inherited {inherited:?}"
        );
    }
}
