#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::marker::PhantomData;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
pub mod desktop;
mod login_path;
#[cfg(windows)]
pub mod rights;
#[cfg(unix)]
mod unix_watchdog;
#[cfg(windows)]
mod without_shares;

#[cfg(unix)]
pub use login_path::is_posix_capture_shell;
pub use login_path::login_path;
#[cfg(windows)]
pub use login_path::sign_in_environment;
#[cfg(windows)]
pub use without_shares::Attributes as StartAttributes;

const STDERR_CAP: u64 = 64 * 1024;
const TAP_CHUNK: usize = 4 * 1024;

pub type StderrTap = Box<dyn FnMut(&[u8]) + Send>;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug)]
pub struct BoundedOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

impl fmt::Display for OutputStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdout => f.write_str("stdout"),
            Self::Stderr => f.write_str("stderr"),
        }
    }
}

#[derive(Debug)]
pub enum ProcError {
    Refused(String),
    Spawn(io::Error),
    NotFound(io::Error),
    ProcessTree(io::Error),
    InvalidOutputLimit(u64),
    Supervision(io::Error),
    ReaderSpawn {
        stream: OutputStream,
        source: io::Error,
    },
    Wait(io::Error),
    Read {
        stream: OutputStream,
        source: io::Error,
    },
    OutputLimitExceeded {
        stream: OutputStream,
        cap: u64,
    },
    Timeout,
    Canceled,
}

impl ProcError {
    pub fn of(self, action: &str) -> String {
        match self {
            Self::Refused(reason) => reason,
            error => format!("{action} failed: {error}"),
        }
    }
}

impl fmt::Display for ProcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcError::Refused(reason) => f.write_str(reason),
            ProcError::Spawn(e) => write!(f, "failed to spawn process: {e}"),
            ProcError::NotFound(e) => write!(f, "command not found: {e}"),
            ProcError::ProcessTree(e) => {
                write!(f, "failed to configure process-tree supervision: {e}")
            }
            ProcError::InvalidOutputLimit(cap) => {
                write!(f, "capture limit {cap} cannot be represented safely")
            }
            ProcError::Supervision(e) => write!(f, "process supervision failed: {e}"),
            ProcError::ReaderSpawn { stream, source } => {
                write!(f, "failed to start {stream} reader: {source}")
            }
            ProcError::Wait(e) => write!(f, "failed to poll process status: {e}"),
            ProcError::Read { stream, source } => {
                write!(f, "failed to capture process {stream}: {source}")
            }
            ProcError::OutputLimitExceeded { stream, cap } => {
                write!(f, "process {stream} exceeded its {cap}-byte capture limit")
            }
            ProcError::Timeout => write!(f, "process exceeded its deadline; termination requested"),
            ProcError::Canceled => write!(f, "process canceled; termination requested"),
        }
    }
}

impl Error for ProcError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            ProcError::Spawn(e)
            | ProcError::NotFound(e)
            | ProcError::ProcessTree(e)
            | ProcError::Supervision(e)
            | ProcError::Wait(e) => Some(e),
            ProcError::ReaderSpawn { source, .. } | ProcError::Read { source, .. } => Some(source),
            ProcError::Refused(_)
            | ProcError::InvalidOutputLimit(_)
            | ProcError::OutputLimitExceeded { .. }
            | ProcError::Timeout
            | ProcError::Canceled => None,
        }
    }
}

static SPAWNS: AtomicU64 = AtomicU64::new(0);

pub fn spawn_count() -> u64 {
    SPAWNS.load(Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-support"))]
static SPAWNED_PROGRAMS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(not(any(test, feature = "test-support")))]
fn count_spawn(_: &Command) {
    SPAWNS.fetch_add(1, Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-support"))]
fn count_spawn(command: &Command) {
    SPAWNS.fetch_add(1, Ordering::Relaxed);
    let stem = std::path::Path::new(command.get_program())
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    SPAWNED_PROGRAMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(stem);
}

#[cfg(any(test, feature = "test-support"))]
pub fn spawned_programs() -> Vec<String> {
    SPAWNED_PROGRAMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub struct NoNetworkShares {
    _on_this_thread: PhantomData<*const ()>,
}

impl NoNetworkShares {
    pub fn on_this_thread() -> io::Result<Self> {
        #[cfg(windows)]
        without_shares::refuse_on_this_thread()?;
        Ok(Self {
            _on_this_thread: PhantomData,
        })
    }

    pub fn already_on_this_thread() -> bool {
        #[cfg(windows)]
        return without_shares::are_refused_on_this_thread();
        #[cfg(not(windows))]
        false
    }
}

impl Drop for NoNetworkShares {
    fn drop(&mut self) {
        #[cfg(windows)]
        without_shares::allow_again_on_this_thread();
    }
}

#[cfg(windows)]
static LAUNCHES: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(all(windows, any(test, feature = "test-support")))]
pub fn as_if_a_program_were_starting() -> impl Drop {
    LAUNCHES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Vetting = fn(&mut Command) -> io::Result<()>;

static VETTING: std::sync::OnceLock<Vetting> = std::sync::OnceLock::new();

pub fn vet_every_launch_with(vetting: Vetting) {
    let _ = VETTING.set(vetting);
}

pub fn vet(command: &mut Command) -> io::Result<()> {
    VETTING.get().map_or(Ok(()), |vetting| vetting(command))
}

pub fn may_run(program: &std::path::Path) -> bool {
    vet(&mut Command::new(program))
        .inspect_err(|error| log::warn!("programs: {error}"))
        .is_ok()
}

fn start(command: &mut Command) -> io::Result<Child> {
    vet(command)?;
    #[cfg(windows)]
    let _handles_stay_apart = LAUNCHES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    command.spawn()
}

pub struct Launch {
    command: Command,
    without_network_shares: bool,
}

struct Pipes {
    stdin: Option<Box<dyn Write + Send>>,
    stdout: Box<dyn Read + Send>,
    stderr: Box<dyn Read + Send>,
}

impl Launch {
    pub fn without_network_shares(command: Command) -> Self {
        Self {
            command,
            without_network_shares: true,
        }
    }

    fn spawn(
        &mut self,
        feeds_stdin: bool,
        cleanup: mpsc::Sender<CleanupResources>,
    ) -> Result<(RunningProcess, Pipes), ProcError> {
        #[cfg(windows)]
        if self.without_network_shares {
            vet(&mut self.command).map_err(ProcError::Spawn)?;
            count_spawn(&self.command);
            let tree = ProcessTree {
                job: windows_job::Job::new().map_err(ProcError::ProcessTree)?,
            };
            let started = without_shares::start_in(&tree.job, &self.command, feeds_stdin)
                .map_err(ProcError::Spawn)?;
            let process = RunningProcess {
                child: Some(Process::WithoutShares(started.process)),
                tree,
                reader: None,
                cleanup,
            };
            let pipes = Pipes {
                stdin: started.stdin.map(|pipe| Box::new(pipe) as _),
                stdout: Box::new(started.stdout),
                stderr: Box::new(started.stderr),
            };
            return Ok((process, pipes));
        }
        #[cfg(not(windows))]
        let _ = self.without_network_shares;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.command.creation_flags(CREATE_NO_WINDOW);
        }
        self.command
            .stdin(if feeds_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_process_tree(&mut self.command);
        count_spawn(&self.command);
        let mut child = start(&mut self.command).map_err(ProcError::Spawn)?;
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let process = RunningProcess::new(child, cleanup)?;
        let pipes = Pipes {
            stdin: stdin.map(|pipe| Box::new(pipe) as _),
            stdout: stdout
                .map(|pipe| Box::new(pipe) as _)
                .ok_or_else(|| supervision_error("stdout capture pipe unavailable after spawn"))?,
            stderr: stderr
                .map(|pipe| Box::new(pipe) as _)
                .ok_or_else(|| supervision_error("stderr capture pipe unavailable after spawn"))?,
        };
        Ok((process, pipes))
    }
}

impl From<Command> for Launch {
    fn from(command: Command) -> Self {
        Self {
            command,
            without_network_shares: false,
        }
    }
}

pub fn run_with_timeout(
    cmd: impl Into<Launch>,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<BoundedOutput, ProcError> {
    run_supervised(
        cmd,
        deadline,
        stdout_cap,
        None,
        StdoutCapture::Bounded,
        None,
    )
}

pub fn run_with_timeout_keeping_stderr_tail(
    cmd: impl Into<Launch>,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<BoundedOutput, ProcError> {
    run_supervised(
        cmd,
        deadline,
        stdout_cap,
        Some(Box::new(|_: &[u8]| {})),
        StdoutCapture::Bounded,
        None,
    )
}

pub fn run_with_timeout_keeping_stdout_head(
    cmd: impl Into<Launch>,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<(BoundedOutput, bool), ProcError> {
    let mut output = run_supervised(
        cmd,
        deadline,
        stdout_cap,
        Some(Box::new(|_: &[u8]| {})),
        StdoutCapture::Head,
        None,
    )?;
    let truncated = output.stdout.len() as u64 > stdout_cap;
    output.stdout.truncate(validate_capture_cap(stdout_cap)?);
    Ok((output, truncated))
}

pub fn run_with_timeout_feeding_stdin_keeping_stdout_head(
    cmd: impl Into<Launch>,
    stdin: Vec<u8>,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<(BoundedOutput, bool), ProcError> {
    let mut output = run_supervised_with_stdin(
        cmd,
        deadline,
        stdout_cap,
        Some(Box::new(|_: &[u8]| {})),
        StdoutCapture::Head,
        None,
        Some(stdin),
    )?;
    let truncated = output.stdout.len() as u64 > stdout_cap;
    output.stdout.truncate(validate_capture_cap(stdout_cap)?);
    Ok((output, truncated))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StdoutCapture {
    Bounded,
    Head,
}

pub fn run_with_timeout_tapping_stderr(
    cmd: Command,
    deadline: Duration,
    stdout_cap: u64,
    stderr_tap: impl FnMut(&[u8]) + Send + 'static,
) -> Result<BoundedOutput, ProcError> {
    run_supervised(
        cmd,
        deadline,
        stdout_cap,
        Some(Box::new(stderr_tap)),
        StdoutCapture::Bounded,
        None,
    )
}

pub fn run_cancelable_tapping_stderr(
    cmd: Command,
    deadline: Duration,
    stdout_cap: u64,
    stderr_tap: impl FnMut(&[u8]) + Send + 'static,
    cancel: &AtomicBool,
) -> Result<BoundedOutput, ProcError> {
    run_supervised(
        cmd,
        deadline,
        stdout_cap,
        Some(Box::new(stderr_tap)),
        StdoutCapture::Bounded,
        Some(cancel),
    )
}

fn run_supervised(
    cmd: impl Into<Launch>,
    deadline: Duration,
    stdout_cap: u64,
    stderr_tap: Option<StderrTap>,
    stdout_capture: StdoutCapture,
    cancel: Option<&AtomicBool>,
) -> Result<BoundedOutput, ProcError> {
    run_supervised_with_stdin(
        cmd,
        deadline,
        stdout_cap,
        stderr_tap,
        stdout_capture,
        cancel,
        None,
    )
}

fn run_supervised_with_stdin(
    launch: impl Into<Launch>,
    deadline: Duration,
    stdout_cap: u64,
    stderr_tap: Option<StderrTap>,
    stdout_capture: StdoutCapture,
    cancel: Option<&AtomicBool>,
    stdin_bytes: Option<Vec<u8>>,
) -> Result<BoundedOutput, ProcError> {
    let stdout_cap = validate_capture_cap(stdout_cap)?;
    let stderr_cap = validate_capture_cap(STDERR_CAP)?;

    let mut launch = launch.into();
    let cleanup = spawn_cleanup_worker()?;
    let (mut process, pipes) = launch.spawn(stdin_bytes.is_some(), cleanup)?;
    let start = Instant::now();

    if let Some(bytes) = stdin_bytes {
        let stdin_pipe = pipes
            .stdin
            .ok_or_else(|| supervision_error("stdin pipe unavailable after spawn"))?;
        spawn_stdin_feeder(stdin_pipe, bytes)?;
    }

    let (reader_tx, reader_rx) = mpsc::channel();
    process.attach_reader(reader_rx);
    spawn_bounded_reader(
        pipes.stdout,
        stdout_cap,
        OutputStream::Stdout,
        reader_tx.clone(),
        ReaderMode::from_capture(stdout_capture),
    )?;
    spawn_bounded_reader(
        pipes.stderr,
        stderr_cap,
        OutputStream::Stderr,
        reader_tx,
        stderr_tap.map_or(ReaderMode::Bounded, ReaderMode::Tail),
    )?;

    let mut capture = CaptureState::default();
    let status = loop {
        drain_ready_reader_messages(process.reader()?, &mut capture)?;
        match process.child_mut()?.try_wait().map_err(ProcError::Wait)? {
            Some(status) => break status,
            None => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    return Err(ProcError::Canceled);
                }
                let Some(sleep_for) = poll_sleep_duration(start, deadline) else {
                    return Err(ProcError::Timeout);
                };
                thread::sleep(sleep_for);
            }
        }
    };

    while !capture.is_complete() {
        let remaining = remaining_until(start, deadline).unwrap_or(Duration::ZERO);
        match process.reader()?.recv_timeout(remaining) {
            Ok(message) => capture.record(message)?,
            Err(RecvTimeoutError::Timeout) => return Err(ProcError::Timeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(supervision_error(
                    "output readers disconnected before reporting both streams",
                ));
            }
        }
    }

    let (stdout, stderr) = capture.finish()?;
    process.complete()?;

    Ok(BoundedOutput {
        status,
        stdout,
        stderr,
    })
}

#[cfg(unix)]
fn configure_process_tree(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn configure_process_tree(_cmd: &mut Command) {}

fn poll_sleep_duration(start: Instant, deadline: Duration) -> Option<Duration> {
    let elapsed = start.elapsed();
    if elapsed >= deadline {
        None
    } else {
        Some((deadline - elapsed).min(POLL_INTERVAL))
    }
}

fn remaining_until(start: Instant, deadline: Duration) -> Option<Duration> {
    let elapsed = start.elapsed();
    if elapsed >= deadline {
        None
    } else {
        Some(deadline - elapsed)
    }
}

fn validate_capture_cap(cap: u64) -> Result<usize, ProcError> {
    if cap.checked_add(1).is_none() {
        return Err(ProcError::InvalidOutputLimit(cap));
    }
    usize::try_from(cap).map_err(|_| ProcError::InvalidOutputLimit(cap))
}

fn supervision_error(message: &'static str) -> ProcError {
    ProcError::Supervision(io::Error::other(message))
}

enum Process {
    Child(Child),
    #[cfg(windows)]
    WithoutShares(std::os::windows::io::OwnedHandle),
}

impl Process {
    fn id(&self) -> u32 {
        match self {
            Self::Child(child) => child.id(),
            #[cfg(windows)]
            Self::WithoutShares(process) => windows_job::id_of(process),
        }
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match self {
            Self::Child(child) => child.try_wait(),
            #[cfg(windows)]
            Self::WithoutShares(process) => windows_job::exit_of(process, Duration::ZERO),
        }
    }

    fn wait(&mut self) {
        match self {
            Self::Child(child) => drop(child.wait()),
            #[cfg(windows)]
            Self::WithoutShares(process) => drop(windows_job::exit_of(process, Duration::MAX)),
        }
    }

    fn kill(&mut self) {
        match self {
            Self::Child(child) => drop(child.kill()),
            #[cfg(windows)]
            Self::WithoutShares(process) => windows_job::end(process),
        }
    }
}

struct RunningProcess {
    child: Option<Process>,
    tree: ProcessTree,
    reader: Option<Receiver<ReaderMessage>>,
    cleanup: mpsc::Sender<CleanupResources>,
}

impl RunningProcess {
    fn new(mut child: Child, cleanup: mpsc::Sender<CleanupResources>) -> Result<Self, ProcError> {
        let tree = match ProcessTree::for_child(&child) {
            Ok(tree) => tree,
            Err(source) => {
                let _ = child.kill();
                send_cleanup(&cleanup, Process::Child(child), None);
                return Err(ProcError::ProcessTree(source));
            }
        };
        Ok(Self {
            child: Some(Process::Child(child)),
            tree,
            reader: None,
            cleanup,
        })
    }

    fn child_mut(&mut self) -> Result<&mut Process, ProcError> {
        self.child
            .as_mut()
            .ok_or_else(|| supervision_error("child already consumed"))
    }

    fn attach_reader(&mut self, reader: Receiver<ReaderMessage>) {
        self.reader = Some(reader);
    }

    fn reader(&self) -> Result<&Receiver<ReaderMessage>, ProcError> {
        self.reader
            .as_ref()
            .ok_or_else(|| supervision_error("reader channel not attached"))
    }

    fn complete(mut self) -> Result<(), ProcError> {
        self.tree.disarm().map_err(ProcError::ProcessTree)?;
        self.child = None;
        Ok(())
    }

    fn terminate_and_detach(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        self.tree.terminate(&mut child);
        send_cleanup(&self.cleanup, child, self.reader.take());
    }
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        self.terminate_and_detach();
    }
}

struct CleanupResources {
    child: Process,
    reader: Option<Receiver<ReaderMessage>>,
}

fn spawn_cleanup_worker() -> Result<mpsc::Sender<CleanupResources>, ProcError> {
    let (sender, receiver) = mpsc::channel::<CleanupResources>();
    thread::Builder::new()
        .name("paneflow-process-cleanup".to_string())
        .spawn(move || {
            let Ok(mut resources) = receiver.recv() else {
                return;
            };
            resources.child.wait();
            if let Some(reader) = resources.reader {
                while reader.recv().is_ok() {}
            }
        })
        .map_err(ProcError::Supervision)?;
    Ok(sender)
}

fn send_cleanup(
    sender: &mpsc::Sender<CleanupResources>,
    child: Process,
    reader: Option<Receiver<ReaderMessage>>,
) {
    let resources = CleanupResources { child, reader };
    if let Err(mpsc::SendError(mut resources)) = sender.send(resources) {
        let _ = resources.child.try_wait();
    }
}

struct ProcessTree {
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    job: windows_job::Job,
}

impl ProcessTree {
    fn for_child(child: &Child) -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            pid: child.id(),
            #[cfg(windows)]
            job: windows_job::Job::for_child(child)?,
        })
    }

    fn terminate(&self, child: &mut Process) {
        #[cfg(unix)]
        kill_process_group(self.pid);
        #[cfg(windows)]
        let _ = self.job.terminate();
        child.kill();
    }

    fn disarm(&self) -> io::Result<()> {
        #[cfg(windows)]
        self.job.disarm()?;
        Ok(())
    }
}

pub fn isolate_process_tree(cmd: &mut Command) {
    configure_process_tree(cmd);
}

pub struct ProcessTreeHandle {
    tree: ProcessTree,
}

impl ProcessTreeHandle {
    pub fn attach(child: &Child) -> io::Result<Self> {
        Ok(Self {
            tree: ProcessTree::for_child(child)?,
        })
    }

    pub fn signal(&self, signal: i32) {
        #[cfg(unix)]
        signal_process_group(self.tree.pid, signal);
        #[cfg(windows)]
        {
            let _ = signal;
            let _ = self.tree.job.terminate();
        }
    }

    pub fn kill(&self) {
        #[cfg(unix)]
        kill_process_group(self.tree.pid);
        #[cfg(windows)]
        let _ = self.tree.job.terminate();
    }

    pub fn release(&self) -> io::Result<()> {
        self.tree.disarm()
    }
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    if let Ok(pid) = i32::try_from(pid) {
        let _ = unsafe { kill(-pid, signal) };
    }
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    if let Ok(pid) = i32::try_from(pid) {
        let _ = unsafe { kill(-pid, SIGKILL) };
    }
}

#[cfg(windows)]
mod windows_job {
    use std::io;
    use std::os::windows::io::{AsRawHandle, OwnedHandle};
    use std::os::windows::process::ExitStatusExt as _;
    use std::process::{Child, ExitStatus};
    use std::time::Duration;
    use win32job::{ExtendedLimitInfo, Job as Win32Job};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessId, TerminateProcess, WaitForSingleObject,
    };

    pub(super) fn id_of(process: &OwnedHandle) -> u32 {
        unsafe { GetProcessId(process.as_raw_handle()) }
    }

    pub(super) fn exit_of(
        process: &OwnedHandle,
        patience: Duration,
    ) -> io::Result<Option<ExitStatus>> {
        let patience = u32::try_from(patience.as_millis()).unwrap_or(u32::MAX);
        match unsafe { WaitForSingleObject(process.as_raw_handle(), patience) } {
            WAIT_TIMEOUT => return Ok(None),
            WAIT_OBJECT_0 => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(ExitStatus::from_raw(code)))
    }

    pub(super) fn end(process: &OwnedHandle) {
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    }

    pub(super) struct Job(Win32Job);

    impl Job {
        pub(super) fn new() -> io::Result<Self> {
            let mut limits = ExtendedLimitInfo::default();
            limits.limit_kill_on_job_close();
            let job = Win32Job::create_with_limit_info(&limits)
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok(Self(job))
        }

        pub(super) fn for_child(child: &Child) -> io::Result<Self> {
            let job = Self::new()?;
            job.0
                .assign_process(child.as_raw_handle() as isize)
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok(job)
        }

        pub(super) fn disarm(&self) -> io::Result<()> {
            let mut limits = self
                .0
                .query_extended_limit_info()
                .map_err(|error| io::Error::other(error.to_string()))?;
            limits.clear_limits();
            self.0
                .set_extended_limit_info(&limits)
                .map_err(|error| io::Error::other(error.to_string()))
        }

        pub(super) fn raw_handle(&self) -> HANDLE {
            self.0.handle() as HANDLE
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            if unsafe { TerminateJobObject(self.raw_handle(), 1) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
}

#[derive(Debug)]
enum ReaderFailure {
    Read(io::Error),
    LimitExceeded { cap: u64 },
}

#[derive(Debug)]
struct ReaderMessage {
    stream: OutputStream,
    result: Result<Vec<u8>, ReaderFailure>,
}

enum ReaderMode {
    Bounded,
    Head,
    Tail(StderrTap),
}

impl ReaderMode {
    fn from_capture(capture: StdoutCapture) -> Self {
        match capture {
            StdoutCapture::Bounded => Self::Bounded,
            StdoutCapture::Head => Self::Head,
        }
    }
}

fn spawn_stdin_feeder(
    mut pipe: impl Write + Send + 'static,
    bytes: Vec<u8>,
) -> Result<(), ProcError> {
    thread::Builder::new()
        .name("paneflow-process-stdin".to_string())
        .spawn(move || {
            let _ = pipe.write_all(&bytes);
        })
        .map(|_| ())
        .map_err(ProcError::Supervision)
}

fn spawn_bounded_reader<R>(
    pipe: R,
    cap: usize,
    stream: OutputStream,
    sender: mpsc::Sender<ReaderMessage>,
    mode: ReaderMode,
) -> Result<(), ProcError>
where
    R: Read + Send + 'static,
{
    thread::Builder::new()
        .name(format!("paneflow-process-{stream}"))
        .spawn(move || {
            let result = match mode {
                ReaderMode::Tail(tap) => read_tapped_tail(pipe, cap, tap),
                ReaderMode::Head => read_head(pipe, cap),
                ReaderMode::Bounded => read_bounded(pipe, cap),
            };
            let _ = sender.send(ReaderMessage { stream, result });
        })
        .map(|_| ())
        .map_err(|source| ProcError::ReaderSpawn { stream, source })
}

fn read_bounded<R>(mut pipe: R, cap: usize) -> Result<Vec<u8>, ReaderFailure>
where
    R: Read,
{
    let mut bytes = Vec::new();
    pipe.by_ref()
        .take((cap as u64) + 1)
        .read_to_end(&mut bytes)
        .map_err(ReaderFailure::Read)?;
    if bytes.len() > cap {
        return Err(ReaderFailure::LimitExceeded { cap: cap as u64 });
    }
    Ok(bytes)
}

fn read_head<R>(pipe: R, cap: usize) -> Result<Vec<u8>, ReaderFailure>
where
    R: Read,
{
    let mut bytes = Vec::new();
    pipe.take((cap as u64) + 1)
        .read_to_end(&mut bytes)
        .map_err(ReaderFailure::Read)?;
    Ok(bytes)
}

fn read_tapped_tail<R>(
    mut pipe: R,
    cap: usize,
    mut tap: StderrTap,
) -> Result<Vec<u8>, ReaderFailure>
where
    R: Read,
{
    let mut tail = Vec::new();
    let mut chunk = [0u8; TAP_CHUNK];
    loop {
        let read = pipe.read(&mut chunk).map_err(ReaderFailure::Read)?;
        if read == 0 {
            return Ok(tail);
        }
        tap(&chunk[..read]);
        tail.extend_from_slice(&chunk[..read]);
        if tail.len() > cap {
            let excess = tail.len() - cap;
            tail.drain(..excess);
        }
    }
}

#[derive(Default)]
struct CaptureState {
    stdout: Option<Vec<u8>>,
    stderr: Option<Vec<u8>>,
}

impl CaptureState {
    fn record(&mut self, message: ReaderMessage) -> Result<(), ProcError> {
        let bytes = match message.result {
            Ok(bytes) => bytes,
            Err(ReaderFailure::Read(source)) => {
                return Err(ProcError::Read {
                    stream: message.stream,
                    source,
                });
            }
            Err(ReaderFailure::LimitExceeded { cap }) => {
                return Err(ProcError::OutputLimitExceeded {
                    stream: message.stream,
                    cap,
                });
            }
        };
        let slot = match message.stream {
            OutputStream::Stdout => &mut self.stdout,
            OutputStream::Stderr => &mut self.stderr,
        };
        if slot.is_some() {
            return Err(supervision_error("reader reported the same stream twice"));
        }
        *slot = Some(bytes);
        Ok(())
    }

    fn is_complete(&self) -> bool {
        self.stdout.is_some() && self.stderr.is_some()
    }

    fn finish(mut self) -> Result<(Vec<u8>, Vec<u8>), ProcError> {
        let stdout = self
            .stdout
            .take()
            .ok_or_else(|| supervision_error("stdout reader result missing"))?;
        let stderr = self
            .stderr
            .take()
            .ok_or_else(|| supervision_error("stderr reader result missing"))?;
        Ok((stdout, stderr))
    }
}

fn drain_ready_reader_messages(
    reader: &Receiver<ReaderMessage>,
    capture: &mut CaptureState,
) -> Result<(), ProcError> {
    loop {
        match reader.try_recv() {
            Ok(message) => capture.record(message)?,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) if capture.is_complete() => return Ok(()),
            Err(TryRecvError::Disconnected) => {
                return Err(supervision_error(
                    "output readers disconnected before reporting both streams",
                ));
            }
        }
    }
}

const DETACHED_REAP_INTERVAL: Duration = Duration::from_millis(500);

static DETACHED_REAPER: OnceLock<Option<mpsc::Sender<Child>>> = OnceLock::new();

pub fn spawn_first_detached(commands: Vec<Command>) -> io::Result<()> {
    let mut first_error = None;
    for mut command in commands {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match spawn_detached(&mut command) {
            Ok(_) => return Ok(()),
            Err(error) => first_error = first_error.or(Some(error)),
        }
    }
    Err(first_error.unwrap_or_else(|| io::ErrorKind::NotFound.into()))
}

pub fn spawn_detached(command: &mut Command) -> io::Result<()> {
    spawn_detached_into(
        DETACHED_REAPER
            .get_or_init(|| start_detached_reaper(DETACHED_REAP_INTERVAL))
            .as_ref(),
        command,
    )
}

fn spawn_detached_into(
    reaper: Option<&mpsc::Sender<Child>>,
    command: &mut Command,
) -> io::Result<()> {
    count_spawn(command);
    let child = start(command)?;
    hand_to_reaper(reaper, child);
    Ok(())
}

fn hand_to_reaper(reaper: Option<&mpsc::Sender<Child>>, child: Child) {
    let child = match reaper {
        Some(sender) => match sender.send(child) {
            Ok(()) => return,
            Err(mpsc::SendError(child)) => {
                log::warn!(
                    "detached reaper stopped; waiting for pid {} on its own thread",
                    child.id()
                );
                child
            }
        },
        None => {
            log::warn!(
                "detached reaper thread is unavailable; waiting for pid {} on its own thread",
                child.id()
            );
            child
        }
    };
    wait_on_own_thread(child);
}

fn wait_on_own_thread(mut child: Child) {
    let pid = child.id();
    if let Err(error) = thread::Builder::new()
        .name("paneflow-detached-wait".to_owned())
        .spawn(move || {
            let _ = child.wait();
        })
    {
        log::error!("cannot wait for detached pid {pid}: {error}");
    }
}

fn start_detached_reaper(interval: Duration) -> Option<mpsc::Sender<Child>> {
    let (sender, receiver) = mpsc::channel::<Child>();
    thread::Builder::new()
        .name("paneflow-detached-reaper".to_owned())
        .spawn(move || reap_detached_children(&receiver, interval))
        .ok()
        .map(|_| sender)
}

fn reap_detached_children(receiver: &Receiver<Child>, interval: Duration) {
    let mut pending: Vec<Child> = Vec::new();
    let mut connected = true;
    while connected || !pending.is_empty() {
        if pending.is_empty() {
            match receiver.recv() {
                Ok(child) => pending.push(child),
                Err(_) => return,
            }
        } else {
            match receiver.recv_timeout(interval) {
                Ok(child) => pending.push(child),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => connected = false,
            }
        }
        pending.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }
}

pub struct LineSession {
    process: RunningProcess,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
}

pub fn spawn_line_session(mut cmd: Command, line_cap: usize) -> Result<LineSession, ProcError> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    configure_process_tree(&mut cmd);
    let cleanup = spawn_cleanup_worker()?;
    count_spawn(&cmd);
    let mut child = start(&mut cmd).map_err(ProcError::Spawn)?;
    let stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| supervision_error("stdout pipe unavailable after spawn"))?;
    let process = RunningProcess::new(child, cleanup)?;
    let (sender, lines) = mpsc::channel();
    thread::Builder::new()
        .name("paneflow-process-lines".to_string())
        .spawn(move || forward_lines(stdout, line_cap, &sender))
        .map_err(|source| ProcError::ReaderSpawn {
            stream: OutputStream::Stdout,
            source,
        })?;
    Ok(LineSession {
        process,
        stdin,
        lines,
    })
}

impl LineSession {
    pub fn send_line(&mut self, line: &[u8]) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
        stdin.write_all(line)?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    pub fn next_line(&self, timeout: Duration) -> Result<Option<Vec<u8>>, ProcError> {
        match self.lines.recv_timeout(timeout) {
            Ok(line) => Ok(Some(line)),
            Err(RecvTimeoutError::Timeout) => Err(ProcError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
        }
    }

    pub fn close(mut self, grace: Duration) -> bool {
        self.stdin = None;
        let start = Instant::now();
        loop {
            match self
                .process
                .child_mut()
                .and_then(|child| child.try_wait().map_err(ProcError::Wait))
            {
                Ok(Some(_)) => return true,
                Ok(None) => {}
                Err(_) => return false,
            }
            let Some(sleep_for) = poll_sleep_duration(start, grace) else {
                return false;
            };
            thread::sleep(sleep_for);
        }
    }
}

fn forward_lines(stdout: impl Read, cap: usize, sender: &mpsc::Sender<Vec<u8>>) {
    let mut reader = BufReader::new(stdout);
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader).take(limit).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let complete = line.last() == Some(&b'\n');
        if !complete && line.len() > cap {
            if !skip_rest_of_line(&mut reader) {
                return;
            }
            continue;
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if sender.send(std::mem::take(&mut line)).is_err() {
            return;
        }
    }
}

fn skip_rest_of_line(reader: &mut impl BufRead) -> bool {
    loop {
        let (consumed, found) = match reader.fill_buf() {
            Ok([]) | Err(_) => return false,
            Ok(buffer) => match buffer.iter().position(|byte| *byte == b'\n') {
                Some(end) => (end + 1, true),
                None => (buffer.len(), false),
            },
        };
        reader.consume(consumed);
        if found {
            return true;
        }
    }
}

pub struct StdioSession {
    process: RunningProcess,
    #[cfg(unix)]
    parent_life: Option<io::PipeWriter>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: StderrTail,
}

#[derive(Clone)]
pub struct StderrTail {
    state: Arc<(Mutex<StderrTailState>, Condvar)>,
}

struct StderrTailState {
    bytes: VecDeque<u8>,
    closed: bool,
}

impl StderrTail {
    fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(StderrTailState {
                    bytes: VecDeque::new(),
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StderrTailState> {
        self.state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn push(&self, chunk: &[u8]) {
        let cap = STDERR_CAP as usize;
        let mut state = self.lock();
        let keep = &chunk[chunk.len().saturating_sub(cap)..];
        let overflow = (state.bytes.len() + keep.len()).saturating_sub(cap);
        state.bytes.drain(..overflow);
        state.bytes.extend(keep);
    }

    fn close(&self) {
        self.lock().closed = true;
        self.state.1.notify_all();
    }

    pub fn snapshot(&self) -> Vec<u8> {
        self.lock().bytes.iter().copied().collect()
    }

    pub fn last_lines(&self, count: usize) -> Vec<String> {
        let text = String::from_utf8_lossy(&self.snapshot()).into_owned();
        let lines: Vec<String> = text
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        lines[lines.len().saturating_sub(count)..].to_vec()
    }

    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let state = self.lock();
        let (state, _) = self
            .state
            .1
            .wait_timeout_while(state, timeout, |state| !state.closed)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed
    }
}

pub fn spawn_stdio_session(mut cmd: Command) -> Result<StdioSession, ProcError> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    configure_process_tree(&mut cmd);
    let cleanup = spawn_cleanup_worker()?;
    count_spawn(&cmd);
    let mut child = start(&mut cmd).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            ProcError::NotFound(error)
        } else {
            ProcError::Spawn(error)
        }
    })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| supervision_error("stderr pipe unavailable after spawn"))?;
    let process = RunningProcess::new(child, cleanup)?;
    session_of(process, stdin, stdout, stderr_pipe)
}

pub fn spawn_with_supervised_pipes(command: Command) -> Result<PipedSession, ProcError> {
    #[cfg(unix)]
    {
        let mut command = command;
        let life = unix_watchdog::guard(&mut command).map_err(ProcError::ProcessTree)?;
        let mut pipes = spawn_with_only_its_pipes(command)?;
        pipes.session.parent_life = Some(life);
        Ok(pipes)
    }
    #[cfg(not(unix))]
    spawn_with_only_its_pipes(command)
}

pub fn spawn_with_only_its_pipes(cmd: Command) -> Result<PipedSession, ProcError> {
    #[cfg(windows)]
    {
        let mut cmd = cmd;
        vet(&mut cmd).map_err(ProcError::Spawn)?;
        let cleanup = spawn_cleanup_worker()?;
        count_spawn(&cmd);
        let tree = ProcessTree {
            job: windows_job::Job::new().map_err(ProcError::ProcessTree)?,
        };
        let started = without_shares::start_in(&tree.job, &cmd, true).map_err(ProcError::Spawn)?;
        let process = RunningProcess {
            child: Some(Process::WithoutShares(started.process)),
            tree,
            reader: None,
            cleanup,
        };
        Ok(PipedSession {
            stdin: started
                .stdin
                .ok_or_else(|| supervision_error("stdin pipe unavailable after spawn"))?,
            stdout: started.stdout,
            session: session_of(process, None, None, started.stderr)?,
        })
    }
    #[cfg(not(windows))]
    {
        use std::os::fd::OwnedFd;
        let mut session = spawn_stdio_session(cmd)?;
        let stdin = session
            .take_stdin()
            .ok_or_else(|| supervision_error("stdin pipe unavailable after spawn"))?;
        let stdout = session
            .take_stdout()
            .ok_or_else(|| supervision_error("stdout pipe unavailable after spawn"))?;
        Ok(PipedSession {
            stdin: OwnedFd::from(stdin).into(),
            stdout: OwnedFd::from(stdout).into(),
            session,
        })
    }
}

pub struct PipedSession {
    pub session: StdioSession,
    pub stdin: io::PipeWriter,
    pub stdout: io::PipeReader,
}

fn session_of(
    process: RunningProcess,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr_pipe: impl Read + Send + 'static,
) -> Result<StdioSession, ProcError> {
    let stderr = StderrTail::new();
    let tail = stderr.clone();
    thread::Builder::new()
        .name("paneflow-process-stderr".to_string())
        .spawn(move || keep_stderr_tail(stderr_pipe, &tail))
        .map_err(|source| ProcError::ReaderSpawn {
            stream: OutputStream::Stderr,
            source,
        })?;
    Ok(StdioSession {
        process,
        #[cfg(unix)]
        parent_life: None,
        stdin,
        stdout,
        stderr,
    })
}

fn keep_stderr_tail(mut pipe: impl Read, tail: &StderrTail) {
    let mut chunk = [0u8; TAP_CHUNK];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => tail.push(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    tail.close();
}

impl StdioSession {
    pub fn id(&self) -> Option<u32> {
        self.process.child.as_ref().map(Process::id)
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.stdout.take()
    }

    pub fn stderr_tail(&self) -> StderrTail {
        self.stderr.clone()
    }

    pub fn try_status(&mut self) -> Result<Option<ExitStatus>, ProcError> {
        self.process
            .child_mut()?
            .try_wait()
            .map_err(ProcError::Wait)
    }

    pub fn wait_for_exit(&mut self, grace: Duration) -> Option<ExitStatus> {
        let start = Instant::now();
        loop {
            match self.try_status() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            thread::sleep(poll_sleep_duration(start, grace)?);
        }
    }

    pub fn kill(&mut self) {
        self.stdin = None;
        self.process.terminate_and_detach();
        #[cfg(unix)]
        self.parent_life.take();
    }
}

#[cfg(all(test, windows))]
#[path = "../../test_support/child.rs"]
mod child_test;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spawn_on_any_thread_logs_its_lowercase_program_stem() {
        let probe =
            || Command::new(std::path::Path::new("bin").join("Paneflow-Spawn-Log-Probe.EXE"));
        let logged = || {
            spawned_programs()
                .iter()
                .filter(|stem| *stem == "paneflow-spawn-log-probe")
                .count()
        };
        let before = logged();
        let process = spawn_count();
        thread::spawn(move || run_with_timeout(probe(), Duration::from_secs(10), 1024).is_err())
            .join()
            .expect("the foreign thread ends");
        assert!(run_with_timeout(probe(), Duration::from_secs(10), 1024).is_err());
        assert_eq!(logged() - before, 2);
        assert!(spawn_count() - process >= 2);
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    }
    #[cfg(windows)]
    fn sh(script: &str) -> Command {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(script);
        c
    }

    #[cfg(unix)]
    fn stdout_command() -> Command {
        sh("printf hello")
    }

    #[cfg(windows)]
    fn stdout_command() -> Command {
        sh("echo hello")
    }

    #[cfg(unix)]
    fn sleep_command() -> Command {
        sh("sleep 30")
    }

    #[cfg(windows)]
    fn sleep_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ]);
        c
    }

    #[cfg(windows)]
    const JOB_ASSIGNED: u8 = 1;

    #[cfg(windows)]
    fn job_fixture_command(test: &str, marker: &std::path::Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--ignored", "--exact", test])
            .env("PANEFLOW_PROCESS_TEST_MARKER", marker);
        command
    }

    #[cfg(windows)]
    fn run_job_fixture(
        marker: &std::path::Path,
        parent_lingers: bool,
        deadline: Duration,
    ) -> Result<BoundedOutput, ProcError> {
        let mut command = job_fixture_command(child_test::name(job_fixture_parent), marker);
        command.env(
            "PANEFLOW_PROCESS_TEST_LINGER",
            if parent_lingers { "1" } else { "0" },
        );
        run_supervised_with_stdin(
            command,
            deadline,
            1 << 20,
            None,
            StdoutCapture::Bounded,
            None,
            Some(vec![JOB_ASSIGNED]),
        )
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "spawned by the Windows job lifetime tests"]
    fn job_fixture_parent() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};

        let mut signal = [0];
        std::io::stdin().read_exact(&mut signal).unwrap();
        assert_eq!(signal, [JOB_ASSIGNED]);
        for handle in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            assert_ne!(
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) },
                0,
                "{}",
                io::Error::last_os_error()
            );
        }

        let marker =
            std::path::PathBuf::from(std::env::var_os("PANEFLOW_PROCESS_TEST_MARKER").unwrap());
        let mut descendant = job_fixture_command(child_test::name(job_fixture_descendant), &marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert!(wait_for_marker(
            &marker.with_extension("started"),
            Duration::from_secs(5)
        ));
        if std::env::var("PANEFLOW_PROCESS_TEST_LINGER").as_deref() == Ok("1") {
            assert!(descendant.wait().unwrap().success());
        }
        drop(descendant);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "spawned by the Windows job lifetime tests"]
    fn job_fixture_descendant() {
        let marker =
            std::path::PathBuf::from(std::env::var_os("PANEFLOW_PROCESS_TEST_MARKER").unwrap());
        let starting = marker.with_extension("starting");
        std::fs::write(&starting, std::process::id().to_string()).unwrap();
        std::fs::rename(starting, marker.with_extension("started")).unwrap();
        let outcome: &[u8] =
            if wait_for_marker(&marker.with_extension("release"), Duration::from_secs(10)) {
                b"released"
            } else {
                b"fallback"
            };
        let finishing = marker.with_extension("finishing");
        std::fs::write(&finishing, outcome).unwrap();
        std::fs::rename(finishing, marker).unwrap();
    }

    #[cfg(windows)]
    fn unique_marker(name: &str) -> std::path::PathBuf {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "paneflow-process-{name}-{}-{id}.marker",
            std::process::id()
        ))
    }

    #[cfg(windows)]
    fn wait_for_marker(marker: &std::path::Path, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if marker.exists() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        marker.exists()
    }

    #[cfg(windows)]
    fn remove_marker_artifacts(marker: &std::path::Path) {
        let _ = std::fs::remove_file(marker);
        let _ = std::fs::remove_file(marker.with_extension("starting"));
        let _ = std::fs::remove_file(marker.with_extension("started"));
        let _ = std::fs::remove_file(marker.with_extension("release"));
        let _ = std::fs::remove_file(marker.with_extension("finishing"));
    }

    #[test]
    fn a_raised_cancel_flag_stops_a_running_process_well_before_its_deadline() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        let raiser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            trigger.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        let result = run_cancelable_tapping_stderr(
            sleep_command(),
            Duration::from_secs(60),
            1024,
            |_: &[u8]| {},
            &cancel,
        );
        raiser.join().unwrap();
        assert!(matches!(result, Err(ProcError::Canceled)));
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn tapped_reader_streams_every_chunk_and_keeps_only_the_tail() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let tail = read_tapped_tail(
            std::io::Cursor::new(b"abcdef".to_vec()),
            3,
            Box::new(move |chunk: &[u8]| sink.lock().unwrap().extend_from_slice(chunk)),
        )
        .unwrap();
        assert_eq!(seen.lock().unwrap().as_slice(), b"abcdef");
        assert_eq!(tail, b"def");
    }

    #[test]
    fn bounded_reader_rejects_overflow() {
        let read = read_bounded(std::io::Cursor::new(b"abcdef".to_vec()), 3);
        assert!(matches!(read, Err(ReaderFailure::LimitExceeded { cap: 3 })));
    }

    #[test]
    fn completes_under_deadline_and_captures_stdout() {
        let out = run_with_timeout(stdout_command(), Duration::from_secs(5), 1 << 20)
            .expect("fast command should complete");
        assert!(out.status.success());
        assert!(
            out.stdout.starts_with(b"hello"),
            "stdout was {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn sleeping_child_is_killed_at_the_deadline() {
        let start = Instant::now();
        let res = run_with_timeout(sleep_command(), Duration::from_millis(150), 1 << 20);
        assert!(
            matches!(res, Err(ProcError::Timeout)),
            "expected Timeout, got {res:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "must not wait for the child to finish on its own"
        );
    }

    #[cfg(windows)]
    #[test]
    fn successful_run_disarms_job_before_closing_it() {
        let marker = unique_marker("success");
        remove_marker_artifacts(&marker);

        let output = run_job_fixture(&marker, false, Duration::from_secs(5))
            .expect("parent should exit successfully before its detached descendant");
        assert!(output.status.success());
        assert!(marker.with_extension("started").exists());
        assert!(
            !marker.exists(),
            "the descendant must still be waiting for release"
        );
        std::fs::write(marker.with_extension("release"), b"release").unwrap();
        assert!(
            wait_for_marker(&marker, Duration::from_secs(5)),
            "closing a successful run's Job Object must not kill its descendant"
        );
        assert_eq!(std::fs::read(&marker).unwrap(), b"released");

        remove_marker_artifacts(&marker);
    }

    #[cfg(windows)]
    #[test]
    fn timed_out_run_kills_job_descendants() {
        let marker = unique_marker("timeout");
        remove_marker_artifacts(&marker);

        thread::scope(|scope| {
            let observer = scope.spawn(|| {
                let started = marker.with_extension("started");
                assert!(
                    wait_for_marker(&started, Duration::from_secs(5)),
                    "the descendant must start before the timeout exercises Job Object termination"
                );
                let descendant = std::fs::read_to_string(started).unwrap().parse().unwrap();
                let process = WatchedProcess::open(descendant)
                    .expect("the descendant must be observable before Job Object termination");
                assert!(
                    !process.exits_within(Duration::ZERO),
                    "the descendant must still be running"
                );
                assert!(
                    process.exits_within(Duration::from_secs(60)),
                    "the descendant {descendant} never ended"
                );
            });
            let result = run_job_fixture(&marker, true, Duration::from_secs(3));
            assert!(matches!(result, Err(ProcError::Timeout)));
            observer.join().unwrap();
        });
        assert!(
            !marker.exists(),
            "a descendant in the timed-out Job Object must not survive to write the marker"
        );

        remove_marker_artifacts(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn stdout_cap_fails_without_oom_or_hang() {
        let start = Instant::now();
        let result = run_with_timeout(
            sh("head -c 1000000 /dev/zero"),
            Duration::from_secs(30),
            4096,
        );
        assert!(matches!(
            result,
            Err(ProcError::OutputLimitExceeded {
                stream: OutputStream::Stdout,
                cap: 4096
            })
        ));
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "overflow must terminate the run promptly"
        );
    }

    #[test]
    fn a_loud_stderr_fails_the_run_at_the_stderr_cap() {
        let result = run_with_timeout(loud_stderr_command(), Duration::from_secs(30), 1 << 20);
        assert!(
            matches!(
                result,
                Err(ProcError::OutputLimitExceeded {
                    stream: OutputStream::Stderr,
                    cap: STDERR_CAP
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn bounded_reader_preserves_read_errors() {
        struct FailingReader;

        impl Read for FailingReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("forced read failure"))
            }
        }

        let read = read_bounded(FailingReader, 16);
        assert!(matches!(read, Err(ReaderFailure::Read(_))));
    }

    #[cfg(unix)]
    #[test]
    fn descendant_pipe_holder_is_bounded_by_deadline() {
        let start = Instant::now();
        let res = run_with_timeout(
            sh("(sleep 30) & printf parent-exited"),
            Duration::from_millis(200),
            1 << 20,
        );
        assert!(
            matches!(res, Err(ProcError::Timeout)),
            "expected Timeout, got {res:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "must not wait for a descendant that inherited stdout"
        );
    }

    #[test]
    fn nonzero_exit_status_is_reported_not_an_error() {
        let out = run_with_timeout(sh("exit 3"), Duration::from_secs(5), 1 << 20)
            .expect("a clean nonzero exit is an Output, not a ProcError");
        assert!(!out.status.success());
    }

    #[test]
    fn spawn_detached_reports_spawn_failure() {
        let err = spawn_detached(&mut Command::new("paneflow-no-such-binary-4f2a"))
            .expect_err("a missing binary must surface as a spawn error");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(target_os = "linux")]
    fn zombie_child_count() -> usize {
        let me = std::process::id();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return 0;
        };
        entries
            .filter_map(Result::ok)
            .filter(|entry| {
                let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                    return false;
                };
                let Some(close) = stat.rfind(')') else {
                    return false;
                };
                let mut fields = stat[close + 1..].split_whitespace();
                let state = fields.next();
                let ppid = fields.next().and_then(|value| value.parse::<u32>().ok());
                state == Some("Z") && ppid == Some(me)
            })
            .count()
    }

    #[cfg(target_os = "linux")]
    fn wait_for_no_zombies(what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let zombies = zombie_child_count();
            if zombies == 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what} left {zombies} zombie children unreaped"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_is_still_reaped_when_the_reaper_is_missing_or_gone() {
        let missing = Command::new("true")
            .spawn()
            .expect("`true` must be spawnable");
        hand_to_reaper(None, missing);
        let (gone, receiver) = mpsc::channel::<Child>();
        drop(receiver);
        let orphan = Command::new("true")
            .spawn()
            .expect("`true` must be spawnable");
        hand_to_reaper(Some(&gone), orphan);
        wait_for_no_zombies("a missing or stopped reaper");
    }

    #[test]
    fn a_stdout_past_the_cap_keeps_its_head_and_reports_the_truncation() {
        let (out, truncated) = run_with_timeout_keeping_stdout_head(
            loud_stdout_command(),
            Duration::from_secs(30),
            4096,
        )
        .expect("a long stdout is truncated, not an error");
        assert!(truncated);
        assert_eq!(out.stdout.len(), 4096);
        assert!(out.stdout.iter().all(|byte| *byte == b'x'));

        let (short, truncated) =
            run_with_timeout_keeping_stdout_head(stdout_command(), Duration::from_secs(5), 4096)
                .expect("a short stdout is complete");
        assert!(!truncated);
        assert!(short.stdout.starts_with(b"hello"));
    }

    #[cfg(unix)]
    fn loud_stdout_command() -> Command {
        sh("head -c 1048576 /dev/zero | tr '\\0' x")
    }

    #[cfg(windows)]
    fn loud_stdout_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Out.Write('x' * 1048576)",
        ]);
        c
    }

    #[test]
    fn stderr_past_the_capture_cap_keeps_its_tail_instead_of_failing() {
        let out = run_with_timeout_keeping_stderr_tail(
            loud_stderr_command(),
            Duration::from_secs(30),
            1 << 20,
        )
        .expect("a loud stderr must not fail the run");
        assert!(out.status.success());
        assert_eq!(out.stderr.len() as u64, STDERR_CAP);
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .trim_end()
                .ends_with("tail-marker"),
            "the retained stderr must be the tail"
        );
    }

    #[cfg(unix)]
    fn loud_stderr_command() -> Command {
        sh("head -c 1048576 /dev/zero | tr '\\0' x >&2; echo tail-marker >&2")
    }

    #[cfg(windows)]
    fn loud_stderr_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Error.Write('x' * 1048576); [Console]::Error.WriteLine('tail-marker')",
        ]);
        c
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_detached_reaps_short_lived_children() {
        let reaper = start_detached_reaper(Duration::from_millis(20));
        for _ in 0..4 {
            spawn_detached_into(reaper.as_ref(), &mut Command::new("true"))
                .expect("`true` must be spawnable");
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let zombies = zombie_child_count();
            if zombies == 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "spawn_detached left {zombies} zombie children unreaped"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    fn line_echo_command() -> Command {
        sh("while IFS= read -r l; do printf '%s\\n' xxxxxxxxxxxxxxxxxxxx; printf 'got %s\\n' \"$l\"; done")
    }

    #[cfg(windows)]
    fn line_echo_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "while (($l = [Console]::In.ReadLine()) -ne $null) { [Console]::Out.WriteLine('x' * 20); [Console]::Out.WriteLine('got ' + $l) }",
        ]);
        c
    }

    #[test]
    fn a_line_session_answers_each_line_skips_oversized_ones_and_exits_on_stdin_close() {
        let mut session = spawn_line_session(line_echo_command(), 10).unwrap();
        session.send_line(b"a").unwrap();
        assert_eq!(
            session.next_line(Duration::from_secs(20)).unwrap(),
            Some(b"got a".to_vec())
        );
        session.send_line(b"b").unwrap();
        assert_eq!(
            session.next_line(Duration::from_secs(20)).unwrap(),
            Some(b"got b".to_vec())
        );
        assert!(session.close(Duration::from_secs(10)));
    }

    #[cfg(unix)]
    fn stdin_copy_command() -> Command {
        sh("cat")
    }

    #[cfg(windows)]
    fn stdin_copy_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
        ]);
        c
    }

    #[test]
    fn fed_stdin_larger_than_a_pipe_buffer_comes_back_whole_or_as_its_head() {
        let input: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let (whole, truncated) = run_with_timeout_feeding_stdin_keeping_stdout_head(
            stdin_copy_command(),
            input.clone(),
            Duration::from_secs(60),
            4 * 1024 * 1024,
        )
        .unwrap();
        assert!(whole.status.success());
        assert!(!truncated);
        assert!(whole.stdout == input, "{} bytes back", whole.stdout.len());

        let (head, truncated) = run_with_timeout_feeding_stdin_keeping_stdout_head(
            stdin_copy_command(),
            input.clone(),
            Duration::from_secs(60),
            1024,
        )
        .unwrap();
        assert!(truncated);
        assert!(head.stdout == input[..1024]);
    }

    #[test]
    fn a_child_that_never_reads_its_fed_stdin_still_times_out() {
        let result = run_with_timeout_feeding_stdin_keeping_stdout_head(
            sleep_command(),
            vec![b'x'; 4 * 1024 * 1024],
            Duration::from_millis(100),
            1024,
        );
        assert!(matches!(result, Err(ProcError::Timeout)), "{result:?}");
    }

    #[test]
    fn a_line_session_that_ignores_stdin_close_is_reported_and_killed() {
        let session = spawn_line_session(sleep_command(), 1024).unwrap();
        assert!(matches!(
            session.next_line(Duration::from_millis(100)),
            Err(ProcError::Timeout)
        ));
        let start = Instant::now();
        assert!(!session.close(Duration::from_millis(200)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_stdio_session_carries_raw_bytes_both_ways_with_no_newline_framing() {
        let mut session = spawn_stdio_session(stdin_copy_command()).unwrap();
        let mut stdin = session.take_stdin().unwrap();
        let mut stdout = session.take_stdout().unwrap();
        let payload = b"Content-Length: 2\r\n\r\n{}\0no newline";
        stdin.write_all(payload).unwrap();
        drop(stdin);
        let mut received = Vec::new();
        stdout.read_to_end(&mut received).unwrap();
        assert_eq!(received, payload);
    }

    #[test]
    fn a_stdio_session_for_a_missing_command_reports_not_found() {
        let result = spawn_stdio_session(Command::new("paneflow-no-such-language-server-xyz"));
        assert!(
            matches!(result, Err(ProcError::NotFound(_))),
            "{:?}",
            result.err()
        );
    }

    #[cfg(unix)]
    fn exit_at_once_command() -> Command {
        sh("exit 3")
    }

    #[cfg(windows)]
    fn exit_at_once_command() -> Command {
        sh("exit 3")
    }

    #[test]
    fn a_stdio_child_that_exits_at_once_gives_end_of_file_and_its_status() {
        let mut session = spawn_stdio_session(exit_at_once_command()).unwrap();
        let mut stdout = session.take_stdout().unwrap();
        let mut received = Vec::new();
        assert_eq!(stdout.read_to_end(&mut received).unwrap(), 0);
        let status = session.wait_for_exit(Duration::from_secs(30)).unwrap();
        assert_eq!(status.code(), Some(3));
    }

    #[cfg(unix)]
    fn loud_stderr_then_marker_command() -> Command {
        sh("head -c 100000 /dev/zero | tr '\\0' e >&2; printf '\\nlast line\\n' >&2")
    }

    #[cfg(windows)]
    fn loud_stderr_then_marker_command() -> Command {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Error.Write('e' * 100000); [Console]::Error.Write(\"`nlast line`n\")",
        ]);
        c
    }

    #[test]
    fn a_stdio_session_keeps_the_last_stderr_bytes_up_to_the_cap() {
        let mut session = spawn_stdio_session(loud_stderr_then_marker_command()).unwrap();
        let tail = session.stderr_tail();
        assert!(session.wait_for_exit(Duration::from_secs(60)).is_some());
        assert!(tail.wait_closed(Duration::from_secs(60)));
        let bytes = tail.snapshot();
        assert_eq!(bytes.len() as u64, STDERR_CAP);
        assert!(bytes.ends_with(b"last line\n"));
        assert_eq!(
            tail.last_lines(1).last().map(String::as_str),
            Some("last line")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stdio_child_leads_its_own_process_group() {
        unsafe extern "C" {
            fn getpgid(pid: i32) -> i32;
        }
        let session = spawn_stdio_session(sleep_command()).unwrap();
        let pid = i32::try_from(session.id().unwrap()).unwrap();
        assert_eq!(unsafe { getpgid(pid) }, pid);
    }

    #[cfg(unix)]
    fn child_with_descendant_holding_stdout_command() -> Command {
        sh("sleep 300 & sleep 300")
    }

    #[cfg(windows)]
    fn child_with_descendant_holding_stdout_command() -> Command {
        sh("start /b ping -n 300 127.0.0.1 >NUL & ping -n 300 127.0.0.1 >NUL")
    }

    #[test]
    fn dropping_a_stdio_session_kills_the_child_and_its_descendants() {
        let mut session =
            spawn_stdio_session(child_with_descendant_holding_stdout_command()).unwrap();
        let mut stdout = session.take_stdout().unwrap();
        thread::sleep(Duration::from_millis(200));
        drop(session);
        let (sender, closed) = mpsc::channel();
        thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = stdout.read_to_end(&mut sink);
            let _ = sender.send(());
        });
        assert!(
            closed.recv_timeout(Duration::from_secs(120)).is_ok(),
            "a descendant still holds the stdout pipe after the session was dropped"
        );
    }

    #[cfg(windows)]
    const CONSOLE_WINDOW_THEN_DESCENDANT_SCRIPT: &str = "Add-Type -Namespace PaneflowProbe \
         -Name Console -MemberDefinition \
         '[DllImport(\"kernel32.dll\")] public static extern IntPtr GetConsoleWindow(); \
         [DllImport(\"kernel32.dll\")] public static extern uint GetConsoleProcessList(uint[] ids, uint count);'; \
         $attached = [PaneflowProbe.Console]::GetConsoleProcessList((New-Object UInt32[] 64), 64); \
         $window = [PaneflowProbe.Console]::GetConsoleWindow(); \
         [Console]::Out.WriteLine(\"window=$window attached=$attached\"); \
         [Console]::Out.Flush(); \
         Start-Process -FilePath ping.exe -ArgumentList '-n','300','127.0.0.1' -NoNewWindow; \
         Start-Sleep -Seconds 300";

    #[cfg(windows)]
    fn job_process_ids(job: windows_sys::Win32::Foundation::HANDLE) -> Vec<u32> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        };
        #[repr(C)]
        struct ProcessIds {
            header: JOBOBJECT_BASIC_PROCESS_ID_LIST,
            more: [usize; 255],
        }
        let mut ids = ProcessIds {
            header: unsafe { std::mem::zeroed() },
            more: [0; 255],
        };
        let queried = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                std::ptr::from_mut(&mut ids).cast(),
                u32::try_from(std::mem::size_of::<ProcessIds>()).unwrap(),
                std::ptr::null_mut(),
            )
        };
        assert_ne!(queried, 0, "{}", io::Error::last_os_error());
        let count = ids.header.NumberOfProcessIdsInList as usize;
        std::iter::once(ids.header.ProcessIdList[0])
            .chain(ids.more)
            .take(count)
            .map(|id| u32::try_from(id).unwrap())
            .collect()
    }

    #[cfg(windows)]
    struct WatchedProcess {
        pid: u32,
        image: String,
        handle: windows_sys::Win32::Foundation::HANDLE,
    }

    #[cfg(windows)]
    impl WatchedProcess {
        fn open(pid: u32) -> Option<Self> {
            use windows_sys::Win32::System::Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            };
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
            if handle.is_null() {
                return None;
            }
            let mut path = [0_u16; 1024];
            let mut length = u32::try_from(path.len()).unwrap();
            let named = unsafe {
                QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    path.as_mut_ptr(),
                    &raw mut length,
                )
            };
            let image = if named == 0 {
                String::new()
            } else {
                let path = String::from_utf16_lossy(&path[..length as usize]);
                path.rsplit('\\')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
            };
            Some(Self { pid, image, handle })
        }

        fn exits_within(&self, timeout: Duration) -> bool {
            use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
            use windows_sys::Win32::System::Threading::WaitForSingleObject;
            let millis = u32::try_from(timeout.as_millis()).unwrap();
            unsafe { WaitForSingleObject(self.handle, millis) == WAIT_OBJECT_0 }
        }
    }

    #[cfg(windows)]
    impl Drop for WatchedProcess {
        fn drop(&mut self) {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_child_with_only_its_pipes_talks_and_never_holds_another_inheritable_handle() {
        use std::io::BufRead;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};

        let (mut kept, given) = io::pipe().unwrap();
        assert_ne!(
            unsafe {
                SetHandleInformation(
                    given.as_raw_handle(),
                    HANDLE_FLAG_INHERIT,
                    HANDLE_FLAG_INHERIT,
                )
            },
            0
        );
        let mut command = Command::new("findstr.exe");
        command.arg("h");
        let PipedSession {
            mut session,
            mut stdin,
            stdout,
        } = spawn_with_only_its_pipes(command).unwrap();
        drop(given);
        let (sender, closed) = mpsc::channel();
        thread::spawn(move || sender.send(kept.read(&mut [0]).unwrap()));
        assert_eq!(closed.recv_timeout(Duration::from_secs(60)), Ok(0));
        stdin.write_all(b"hello\r\n").unwrap();
        drop(stdin);
        let mut line = String::new();
        std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "hello");
        assert!(session
            .wait_for_exit(Duration::from_secs(60))
            .unwrap()
            .success());
    }

    #[cfg(windows)]
    #[test]
    fn a_stdio_child_has_no_console_window_and_its_whole_job_leaves_the_task_list_on_drop() {
        use std::io::BufRead;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            IsProcessInJob, JobObjectBasicLimitInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(CONSOLE_WINDOW_THEN_DESCENDANT_SCRIPT);
        let mut session = spawn_stdio_session(command).unwrap();
        let stdout = session.take_stdout().unwrap();
        let (sender, first_line) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        let console = first_line.recv_timeout(Duration::from_secs(120)).unwrap();
        assert_eq!(
            console.trim(),
            "window=0 attached=1",
            "the child of spawn_stdio_session must own a console of its own with no window"
        );

        let job = session.process.tree.job.raw_handle();
        let child = match session.process.child.as_ref().unwrap() {
            Process::Child(child) => child.as_raw_handle(),
            Process::WithoutShares(process) => process.as_raw_handle(),
        };
        let mut in_job = 0;
        assert_ne!(
            unsafe { IsProcessInJob(child.cast(), job, &raw mut in_job) },
            0
        );
        assert_ne!(in_job, 0, "the child is not in the session's job");
        let mut limits: JOBOBJECT_BASIC_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let queried = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicLimitInformation,
                std::ptr::from_mut(&mut limits).cast(),
                u32::try_from(std::mem::size_of::<JOBOBJECT_BASIC_LIMIT_INFORMATION>()).unwrap(),
                std::ptr::null_mut(),
            )
        };
        assert_ne!(queried, 0, "{}", io::Error::last_os_error());
        assert_ne!(
            limits.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            0,
            "the session's job does not kill its processes on close"
        );

        let deadline = Instant::now() + Duration::from_secs(120);
        let tree = loop {
            let tree: Vec<WatchedProcess> = job_process_ids(job)
                .into_iter()
                .filter_map(WatchedProcess::open)
                .collect();
            if tree.iter().any(|process| process.image == "ping.exe") {
                break tree;
            }
            assert!(
                Instant::now() < deadline,
                "the descendant never joined the job: {:?}",
                tree.iter()
                    .map(|process| (process.pid, process.image.as_str()))
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(10));
        };

        drop(session);
        let outlived: Vec<(u32, &str)> = tree
            .iter()
            .filter(|process| !process.exits_within(Duration::from_secs(120)))
            .map(|process| (process.pid, process.image.as_str()))
            .collect();
        assert!(
            outlived.is_empty(),
            "still running two minutes after the drop: {outlived:?}"
        );
    }
}
