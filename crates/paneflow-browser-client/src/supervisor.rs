use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use paneflow_browser_proto::surface::{HistoryStep, Input, View};
use paneflow_browser_proto::{
    Command as HostCommand, CommandError, ENDPOINT_ARG, Event, ExitReason, GPU_FRAMES_ARG,
    GpuSupport, Hello, HostMessage, OriginDecision, PROFILES_ARG, PROTOCOL_VERSION, ProfileName,
    READY_LINE, Reply, RequestId, TabId, Welcome, WindowMessage, check_version, read_message,
    write_message,
};

use crate::frames::{BrowserFrame, FrameStats, FrameStore, FrameWaker, GpuHandle};
use crate::shared_memory::{FdReader, StreamReader};
use crate::transport::{self, Stream};
use crate::{
    ClientEvent, HOST_STOPPED_MESSAGE, HostConfig, HostInfo, TabStatus, Ticket, host_environment,
};

const STDERR_TAIL_BYTES: usize = 8 * 1024;
const STDERR_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

type Answer = Sender<Result<Reply, CommandError>>;

struct Pending {
    answer: Answer,
    opens: Option<TabId>,
}

struct TabRecord {
    profile: ProfileName,
    url: String,
    status: TabStatus,
    unknown_to_host: bool,
    guarded: bool,
}

enum HostState {
    Stopped,
    Starting {
        generation: u64,
        queue: Vec<(RequestId, HostCommand)>,
    },
    Running {
        generation: u64,
        pid: u32,
        engine: String,
        sandbox: bool,
        gpu: GpuSupport,
        runtime: Option<String>,
        writer: Sender<WindowMessage>,
    },
}

struct State {
    host: HostState,
    tabs: BTreeMap<TabId, TabRecord>,
    pending: HashMap<RequestId, Pending>,
    next_tab: u64,
    next_request: u64,
    next_generation: u64,
    gpu_device: Option<[u8; 16]>,
}

struct Shared {
    config: HostConfig,
    state: Mutex<State>,
    events: Sender<ClientEvent>,
    frames: FrameStore,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn emit(&self, event: ClientEvent) {
        let _ = self.events.send(event);
    }
}

#[derive(Clone)]
pub struct BrowserClient {
    shared: Arc<Shared>,
}

impl BrowserClient {
    pub fn new(config: HostConfig) -> (Self, Receiver<ClientEvent>) {
        let (events, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            config,
            state: Mutex::new(State {
                host: HostState::Stopped,
                tabs: BTreeMap::new(),
                pending: HashMap::new(),
                next_tab: 1,
                next_request: 1,
                next_generation: 1,
                gpu_device: None,
            }),
            events,
            frames: FrameStore::default(),
        });
        (Self { shared }, receiver)
    }

    pub fn set_frame_waker(&self, waker: Option<FrameWaker>) {
        self.shared.frames.set_waker(waker);
    }

    pub fn take_frame(&self, tab: TabId) -> Option<BrowserFrame> {
        self.shared.frames.take(tab)
    }

    pub fn hold_pixels(&self, tab: TabId, held: bool) {
        self.shared.frames.hold_pixels(tab, held);
    }

    pub fn frame_stats(&self, tab: TabId) -> FrameStats {
        self.shared.frames.stats(tab)
    }

    pub fn set_gpu_device(&self, device: Option<[u8; 16]>) {
        self.shared.lock().gpu_device = device;
    }

    pub fn present(&self, tab: TabId, view: Option<View>, gpu: bool) -> Ticket {
        self.present_with(tab, view, gpu, Vec::new())
    }

    pub fn present_with(
        &self,
        tab: TabId,
        view: Option<View>,
        gpu: bool,
        modifiers: Vec<u64>,
    ) -> Ticket {
        if view.is_none() {
            self.shared.frames.drop_surface(tab);
        }
        let mut state = self.shared.lock();
        self.submit_for_tab(
            &mut state,
            tab,
            HostCommand::Present {
                tab,
                view,
                gpu,
                modifiers,
            },
        )
    }

    pub fn release_frame(&self, tab: TabId, generation: u64, slot: u32) {
        let mut state = self.shared.lock();
        send_quietly(
            &mut state,
            HostCommand::ReleaseFrame {
                tab,
                generation,
                slot,
            },
        );
    }

    pub fn input(&self, tab: TabId, input: Input) {
        let mut state = self.shared.lock();
        send_quietly(&mut state, HostCommand::Input { tab, input });
    }

    pub fn history(&self, tab: TabId, step: HistoryStep) -> Ticket {
        let mut state = self.shared.lock();
        self.submit_for_tab(&mut state, tab, HostCommand::History { tab, step })
    }

    pub fn zoom(&self, tab: TabId, percent: u16) -> Ticket {
        let mut state = self.shared.lock();
        self.submit_for_tab(&mut state, tab, HostCommand::Zoom { tab, percent })
    }

    pub fn security(&self, tab: TabId) -> Ticket {
        let mut state = self.shared.lock();
        self.submit_for_tab(&mut state, tab, HostCommand::Security { tab })
    }

    pub fn inspect(&self, tab: TabId) -> (TabId, Ticket) {
        let mut state = self.shared.lock();
        let inspector = TabId(state.next_tab);
        state.next_tab += 1;
        let ticket = self.submit_for_tab(&mut state, tab, HostCommand::Inspect { tab, inspector });
        (inspector, ticket)
    }

    pub fn stop(&self, tab: TabId) -> Ticket {
        let mut state = self.shared.lock();
        self.submit_for_tab(&mut state, tab, HostCommand::Stop { tab })
    }

    pub fn answer_dialog(
        &self,
        tab: TabId,
        dialog: u64,
        accept: bool,
        text: Option<String>,
    ) -> Ticket {
        let mut state = self.shared.lock();
        let command = HostCommand::AnswerDialog {
            tab,
            dialog,
            accept,
            text,
        };
        self.submit_for_tab(&mut state, tab, command)
    }

    pub fn answer_files(&self, tab: TabId, request: u64, paths: Option<Vec<String>>) -> Ticket {
        let mut state = self.shared.lock();
        let command = HostCommand::AnswerFiles {
            tab,
            request,
            paths,
        };
        self.submit_for_tab(&mut state, tab, command)
    }

    pub fn host_pid(&self) -> Option<u32> {
        match self.shared.lock().host {
            HostState::Running { pid, .. } => Some(pid),
            _ => None,
        }
    }

    pub fn host_info(&self) -> Option<HostInfo> {
        match &self.shared.lock().host {
            HostState::Running {
                pid,
                engine,
                sandbox,
                gpu,
                runtime,
                ..
            } => Some(HostInfo {
                pid: *pid,
                engine: engine.clone(),
                sandbox: *sandbox,
                gpu: gpu.clone(),
                runtime: runtime.clone(),
            }),
            _ => None,
        }
    }

    pub fn binary(&self) -> std::path::PathBuf {
        match &self.shared.config.runtime {
            Some(store) => match store.status(PROTOCOL_VERSION) {
                paneflow_browser_runtime::RuntimeStatus::Installed(runtime) => runtime.binary,
                _ => store.root().to_path_buf(),
            },
            None => self.shared.config.binary.clone(),
        }
    }

    pub fn runtime_store(&self) -> Option<&paneflow_browser_runtime::Store> {
        self.shared.config.runtime.as_ref()
    }

    pub fn runtime_status(&self) -> Option<paneflow_browser_runtime::RuntimeStatus> {
        self.shared
            .config
            .runtime
            .as_ref()
            .map(|store| store.status(PROTOCOL_VERSION))
    }

    pub fn installed(&self) -> bool {
        match &self.shared.config.runtime {
            Some(store) => store.status(PROTOCOL_VERSION).installed().is_some(),
            None => self.shared.config.binary.is_file(),
        }
    }

    pub fn tab_status(&self, tab: TabId) -> Option<TabStatus> {
        self.shared
            .lock()
            .tabs
            .get(&tab)
            .map(|record| record.status.clone())
    }

    pub fn tabs(&self) -> Vec<TabId> {
        self.shared.lock().tabs.keys().copied().collect()
    }

    pub fn open_tab(&self, profile: ProfileName, url: impl Into<String>) -> (TabId, Ticket) {
        self.open_tab_guarded(profile, url, true)
    }

    pub fn open_tab_guarded(
        &self,
        profile: ProfileName,
        url: impl Into<String>,
        guarded: bool,
    ) -> (TabId, Ticket) {
        let url = url.into();
        let mut state = self.shared.lock();
        let tab = TabId(state.next_tab);
        state.next_tab += 1;
        state.tabs.insert(
            tab,
            TabRecord {
                profile: profile.clone(),
                url: url.clone(),
                status: TabStatus::Starting,
                unknown_to_host: false,
                guarded,
            },
        );
        let command = HostCommand::OpenTab {
            tab,
            profile,
            url,
            guarded,
        };
        let ticket = self.submit(&mut state, command);
        (tab, ticket)
    }

    pub fn guard(&self, tab: TabId, guarded: bool) -> Ticket {
        let mut state = self.shared.lock();
        if let Some(record) = state.tabs.get_mut(&tab) {
            record.guarded = guarded;
        }
        self.submit_for_tab(&mut state, tab, HostCommand::Guard { tab, guarded })
    }

    pub fn navigate(&self, tab: TabId, url: impl Into<String>) -> Ticket {
        let url = url.into();
        let mut state = self.shared.lock();
        if let Some(record) = state.tabs.get_mut(&tab) {
            record.url = url.clone();
        }
        self.submit_for_tab(&mut state, tab, HostCommand::Navigate { tab, url })
    }

    pub fn reload(&self, tab: TabId) -> Ticket {
        let mut state = self.shared.lock();
        if let Some(record) = state
            .tabs
            .get_mut(&tab)
            .filter(|record| record.unknown_to_host)
        {
            record.status = TabStatus::Starting;
            record.unknown_to_host = false;
            let command = HostCommand::OpenTab {
                tab,
                profile: record.profile.clone(),
                url: record.url.clone(),
                guarded: record.guarded,
            };
            return self.submit(&mut state, command);
        }
        self.submit_for_tab(&mut state, tab, HostCommand::Reload { tab })
    }

    pub fn close_tab(&self, tab: TabId) -> Ticket {
        let mut state = self.shared.lock();
        let unknown_to_host = state
            .tabs
            .get(&tab)
            .is_some_and(|record| record.unknown_to_host);
        if unknown_to_host || matches!(state.host, HostState::Stopped) {
            return match state.tabs.remove(&tab) {
                Some(_) => answered(Ok(Reply::Done)),
                None => answered(Err(CommandError::TabClosed { tab })),
            };
        }
        self.submit_for_tab(&mut state, tab, HostCommand::CloseTab { tab })
    }

    pub fn devtools(
        &self,
        tab: TabId,
        method: impl Into<String>,
        params: serde_json::Value,
    ) -> Ticket {
        let mut state = self.shared.lock();
        let command = HostCommand::DevTools {
            tab,
            method: method.into(),
            params,
        };
        self.submit_for_tab(&mut state, tab, command)
    }

    pub fn decide_origin(
        &self,
        tab: TabId,
        origin: impl Into<String>,
        decision: OriginDecision,
    ) -> Ticket {
        let mut state = self.shared.lock();
        let command = HostCommand::DecideOrigin {
            tab,
            origin: origin.into(),
            decision,
        };
        self.submit_for_tab(&mut state, tab, command)
    }

    pub fn shutdown(&self) -> Ticket {
        let mut state = self.shared.lock();
        if matches!(state.host, HostState::Stopped) {
            return answered(Ok(Reply::Done));
        }
        self.submit(&mut state, HostCommand::Shutdown)
    }

    fn submit_for_tab(&self, state: &mut State, tab: TabId, command: HostCommand) -> Ticket {
        let unknown_to_host = state
            .tabs
            .get(&tab)
            .is_some_and(|record| record.unknown_to_host);
        if unknown_to_host || matches!(state.host, HostState::Stopped) {
            let Some(record) = state.tabs.get(&tab) else {
                return answered(Err(CommandError::TabClosed { tab }));
            };
            let error = match &record.status {
                TabStatus::Crashed { reason } | TabStatus::Failed { reason } => {
                    CommandError::TabCrashed {
                        tab,
                        reason: reason.clone(),
                    }
                }
                _ => CommandError::HostUnavailable {
                    reason: HOST_STOPPED_MESSAGE.to_string(),
                },
            };
            return answered(Err(error));
        }
        self.submit(state, command)
    }

    fn submit(&self, state: &mut State, command: HostCommand) -> Ticket {
        let id = RequestId(state.next_request);
        state.next_request += 1;
        let (answer, receiver) = mpsc::channel();
        let opens = match &command {
            HostCommand::OpenTab { tab, .. } => Some(*tab),
            _ => None,
        };
        state.pending.insert(id, Pending { answer, opens });
        match &mut state.host {
            HostState::Running { writer, .. } => {
                let _ = writer.send(WindowMessage::Request { id, command });
            }
            HostState::Starting { queue, .. } => queue.push((id, command)),
            HostState::Stopped => {
                let generation = state.next_generation;
                state.next_generation += 1;
                state.host = HostState::Starting {
                    generation,
                    queue: vec![(id, command)],
                };
                let shared = Arc::clone(&self.shared);
                let spawned = std::thread::Builder::new()
                    .name("browser-host-start".into())
                    .spawn(move || start_host(&shared, generation));
                if let Err(error) = spawned {
                    let reason = format!("cannot start the browser engine thread: {error}");
                    fail_start(&self.shared, state, generation, &reason);
                }
            }
        }
        Ticket::new(receiver)
    }
}

fn send_quietly(state: &mut State, command: HostCommand) {
    let HostState::Running { writer, .. } = &state.host else {
        return;
    };
    let writer = writer.clone();
    let id = RequestId(state.next_request);
    state.next_request += 1;
    let _ = writer.send(WindowMessage::Request { id, command });
}

fn answered(result: Result<Reply, CommandError>) -> Ticket {
    let (answer, receiver) = mpsc::channel();
    let _ = answer.send(result);
    Ticket::new(receiver)
}

struct Started {
    child: Child,
    pid: u32,
    welcome: Welcome,
    stream: Stream,
    stderr_tail: Arc<Mutex<VecDeque<u8>>>,
    runtime: Option<String>,
    job: transport::HostJob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Runtime,
    Environment,
}

struct StartFailure {
    reason: String,
    fault: Fault,
    refused: bool,
}

impl StartFailure {
    fn runtime(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            fault: Fault::Runtime,
            refused: false,
        }
    }
}

fn start_host(shared: &Arc<Shared>, generation: u64) {
    let gpu_device = shared.lock().gpu_device;
    match start_runtime(shared, gpu_device) {
        Ok(started) => adopt(shared, generation, started),
        Err(reason) => {
            let mut state = shared.lock();
            fail_start(shared, &mut state, generation, &reason);
        }
    }
}

fn start_runtime(shared: &Shared, gpu_device: Option<[u8; 16]>) -> Result<Started, String> {
    let config = &shared.config;
    let Some(store) = &config.runtime else {
        return launch(config, &config.binary, gpu_device).map_err(|failure| failure.reason);
    };
    let plan = store
        .prepare_launch(PROTOCOL_VERSION)
        .map_err(|status| not_installed(&status))?;
    match launch(config, &plan.binary, gpu_device) {
        Ok(mut started) => {
            if let Err(error) = store.confirm(&plan) {
                log::warn!(
                    "browser runtime: cannot record that {} completed its handshake: {error}",
                    plan.version
                );
            }
            started.runtime = Some(plan.version);
            Ok(started)
        }
        Err(failure) if plan.trial && failure.fault == Fault::Runtime => {
            let restored = store
                .roll_back(&plan, PROTOCOL_VERSION)
                .unwrap_or_else(|error| {
                    log::warn!(
                        "browser runtime: cannot roll back {}: {error}",
                        plan.version
                    );
                    None
                });
            log::warn!(
                "browser runtime: {} failed its handshake and was rolled back to {}: {}",
                plan.version,
                restored
                    .as_ref()
                    .map_or("nothing", |previous| previous.version.as_str()),
                failure.reason
            );
            shared.emit(ClientEvent::RuntimeRolledBack {
                version: plan.version.clone(),
                restored: restored.as_ref().map(|previous| previous.version.clone()),
                reason: failure.reason.clone(),
            });
            let Some(previous) = restored else {
                return Err(failure.reason);
            };
            let mut started =
                launch(config, &previous.binary, gpu_device).map_err(|failure| failure.reason)?;
            started.runtime = Some(previous.version);
            Ok(started)
        }
        Err(failure) => Err(failure.reason),
    }
}

pub const INSTALL_COMMAND: &str = "paneflow browser install";

fn not_installed(status: &paneflow_browser_runtime::RuntimeStatus) -> String {
    format!(
        "the browser engine is not installed ({}); run `{INSTALL_COMMAND}` to show the install prompt in the Paneflow window",
        status.describe(PROTOCOL_VERSION)
    )
}

fn fail_start(shared: &Shared, state: &mut State, generation: u64, reason: &str) {
    if !matches!(&state.host, HostState::Starting { generation: current, .. } if *current == generation)
    {
        return;
    }
    let HostState::Starting { queue, .. } = std::mem::replace(&mut state.host, HostState::Stopped)
    else {
        return;
    };
    let error = CommandError::HostUnavailable {
        reason: reason.to_string(),
    };
    for (id, command) in queue {
        if let Some(pending) = state.pending.remove(&id) {
            let _ = pending.answer.send(Err(error.clone()));
        }
        if let HostCommand::OpenTab { tab, .. } = command
            && let Some(record) = state.tabs.get_mut(&tab)
        {
            record.status = TabStatus::Failed {
                reason: reason.to_string(),
            };
            record.unknown_to_host = true;
        }
    }
    shared.emit(ClientEvent::HostFailed {
        reason: reason.to_string(),
    });
}

fn launch(
    config: &HostConfig,
    binary: &std::path::Path,
    gpu_device: Option<[u8; 16]>,
) -> Result<Started, StartFailure> {
    if let Some(missing) = crate::binary::missing_engine_file(binary, cfg!(windows)) {
        return Err(StartFailure::runtime(format!(
            "the browser engine is not installed ({} does not exist); run `{INSTALL_COMMAND}` to show the install prompt in the Paneflow window",
            missing.display()
        )));
    }
    let endpoint = paneflow_home::browser_endpoint_path(
        &config.home,
        std::process::id(),
        next_endpoint_instance(),
    );
    let profiles = config.profiles_dir();
    let listener = transport::listen(&endpoint).map_err(|error| {
        StartFailure::runtime(format!(
            "cannot open the browser engine's endpoint {}: {error}",
            endpoint.display()
        ))
    })?;
    let mut command = Command::new(binary);
    command
        .arg(format!("{ENDPOINT_ARG}={}", endpoint.display()))
        .arg(format!("{PROFILES_ARG}={}", profiles.display()));
    if let Some(device) = gpu_device {
        let hex: String = device.iter().map(|byte| format!("{byte:02x}")).collect();
        command.arg(format!("{GPU_FRAMES_ARG}={hex}"));
        #[cfg(target_os = "macos")]
        match crate::surfaces::inbox() {
            Ok(inbox) => {
                command.arg(format!(
                    "{}={}",
                    paneflow_browser_proto::SURFACE_PORT_ARG,
                    inbox.name()
                ));
            }
            Err(reason) => log::warn!("browser host: GPU frames stay off: {reason}"),
        }
    }
    command
        .env_clear()
        .envs(host_environment(config.window_environment.clone()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    transport::detach(&mut command);
    let mut child = command.spawn().map_err(|error| {
        StartFailure::runtime(format!(
            "cannot start the browser engine {}: {error}",
            binary.display()
        ))
    })?;
    let pid = child.id();
    let job = match transport::contain(&child) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(StartFailure::runtime(format!(
                "cannot tie the browser engine to the window: {error}"
            )));
        }
    };
    let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_BYTES)));
    let stderr_closed = match child.stderr.take() {
        Some(stderr) => drain_stderr(stderr, Arc::clone(&stderr_tail)),
        None => mpsc::channel().1,
    };
    let ready = child.stdout.take().map(wait_ready);
    let ready = match ready {
        Some(receiver) => receiver.recv_timeout(config.start_deadline).ok(),
        None => None,
    };
    if ready != Some(true) {
        let _ = child.kill();
        let status = child.wait().ok();
        let _ = stderr_closed.recv_timeout(STDERR_SETTLE);
        return Err(StartFailure::runtime(start_failure(
            "the browser engine did not get ready",
            status,
            &stderr_tail,
        )));
    }
    let handshake = connect_and_greet(listener, &endpoint, pid, config);
    match handshake {
        Ok((stream, welcome)) => Ok(Started {
            child,
            pid,
            welcome,
            stream,
            stderr_tail,
            runtime: None,
            job,
        }),
        Err(failure) => {
            let status = match child.try_wait() {
                Ok(Some(status)) => Some(status),
                _ => {
                    let _ = child.kill();
                    child.wait().ok()
                }
            };
            let reason = if failure.refused {
                failure.reason
            } else {
                let _ = stderr_closed.recv_timeout(STDERR_SETTLE);
                start_failure(&failure.reason, status, &stderr_tail)
            };
            Err(StartFailure {
                reason,
                fault: failure.fault,
                refused: failure.refused,
            })
        }
    }
}

fn start_failure(
    reason: &str,
    status: Option<std::process::ExitStatus>,
    stderr_tail: &Mutex<VecDeque<u8>>,
) -> String {
    let tail = stderr_text(stderr_tail);
    let mut message = reason.to_string();
    if let Some(status) = status {
        message.push_str(&format!(" ({status})"));
    }
    if let Some(line) = tail
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty() && !is_engine_log_line(line))
    {
        message.push_str(": ");
        message.push_str(line.trim());
    }
    message
}

fn is_engine_log_line(line: &str) -> bool {
    let Some(header) = line
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(header, _)| header)
    else {
        return false;
    };
    let level = header.split(':').any(|field| {
        matches!(
            field,
            "VERBOSE1" | "VERBOSE2" | "INFO" | "WARNING" | "ERROR" | "FATAL"
        )
    });
    let source = [".cc", ".mm", ".h"]
        .iter()
        .any(|extension| header.contains(extension));
    level && source
}

fn stderr_text(stderr_tail: &Mutex<VecDeque<u8>>) -> String {
    let bytes: Vec<u8> = stderr_tail
        .lock()
        .map(|tail| tail.iter().copied().collect())
        .unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn drain_stderr(
    mut stderr: impl Read + Send + 'static,
    tail: Arc<Mutex<VecDeque<u8>>>,
) -> Receiver<()> {
    let (closed, receiver) = mpsc::channel::<()>();
    let _ = std::thread::Builder::new()
        .name("browser-host-stderr".into())
        .spawn(move || {
            let _closed = closed;
            let mut buffer = [0u8; 4096];
            while let Ok(read) = stderr.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                let chunk = buffer.get(..read).unwrap_or_default();
                log::debug!(
                    "browser host: {}",
                    String::from_utf8_lossy(chunk).trim_end()
                );
                if let Ok(mut tail) = tail.lock() {
                    tail.extend(chunk.iter().copied());
                    let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                    tail.drain(..excess);
                }
            }
        });
    receiver
}

fn wait_ready(stdout: impl Read + Send + 'static) -> Receiver<bool> {
    let (ready, receiver) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("browser-host-stdout".into())
        .spawn(move || {
            let mut signalled = false;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if !signalled && line.trim() == READY_LINE {
                    signalled = true;
                    let _ = ready.send(true);
                } else {
                    log::debug!("browser host: {line}");
                }
            }
            if !signalled {
                let _ = ready.send(false);
            }
        });
    receiver
}

fn next_endpoint_instance() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn connect_and_greet(
    listener: transport::Endpoint,
    endpoint: &std::path::Path,
    host_pid: u32,
    config: &HostConfig,
) -> Result<(Stream, Welcome), StartFailure> {
    let mut stream =
        transport::connect(listener, host_pid, config.start_deadline).map_err(|error| {
            StartFailure::runtime(format!(
                "cannot reach the browser engine at {}: {error}",
                endpoint.display()
            ))
        })?;
    write_message(
        &mut stream,
        &WindowMessage::Hello(Hello::with_idle_exit(config.idle_exit)),
    )
    .map_err(|error| StartFailure::runtime(format!("cannot greet the browser engine: {error}")))?;
    let _ = transport::set_read_timeout(&stream, Some(config.start_deadline));
    let answer = read_message::<HostMessage, _>(&mut stream).map_err(|error| {
        StartFailure::runtime(format!(
            "the browser engine did not answer its handshake: {error}"
        ))
    })?;
    let _ = transport::set_read_timeout(&stream, None);
    match answer {
        HostMessage::Welcome(welcome) => {
            check_version(PROTOCOL_VERSION, welcome.protocol_version)
                .map_err(|refusal| StartFailure::runtime(refusal.to_string()))?;
            Ok((stream, welcome))
        }
        HostMessage::Refused(refusal) => Err(StartFailure {
            fault: if refusal.is_environment() {
                Fault::Environment
            } else {
                Fault::Runtime
            },
            reason: refusal.to_string(),
            refused: true,
        }),
        other => Err(StartFailure::runtime(format!(
            "the browser engine answered its handshake with {other:?}"
        ))),
    }
}

fn adopt(shared: &Arc<Shared>, generation: u64, started: Started) {
    let Started {
        mut child,
        pid,
        welcome,
        stream,
        stderr_tail,
        runtime,
        job,
    } = started;
    let (writer, outgoing) = mpsc::channel::<WindowMessage>();
    let write_half = transport::try_clone(&stream);
    let Ok(mut write_half) = write_half else {
        let _ = child.kill();
        let _ = child.wait();
        let mut state = shared.lock();
        fail_start(
            shared,
            &mut state,
            generation,
            "cannot split the browser engine connection",
        );
        return;
    };
    let spawned_writer = std::thread::Builder::new()
        .name("browser-host-writer".into())
        .spawn(move || {
            for message in outgoing {
                if write_message(&mut write_half, &message).is_err() {
                    break;
                }
            }
        });
    if spawned_writer.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        let mut state = shared.lock();
        fail_start(
            shared,
            &mut state,
            generation,
            "cannot start the browser engine writer",
        );
        return;
    }

    {
        let mut state = shared.lock();
        let queue = match std::mem::replace(
            &mut state.host,
            HostState::Running {
                generation,
                pid,
                engine: welcome.engine,
                sandbox: welcome.sandbox,
                gpu: welcome.gpu,
                runtime,
                writer: writer.clone(),
            },
        ) {
            HostState::Starting { queue, .. } => queue,
            _ => Vec::new(),
        };
        for (id, command) in queue {
            let _ = writer.send(WindowMessage::Request { id, command });
        }
    }
    shared.emit(ClientEvent::HostStarted { pid });

    let reader_shared = Arc::clone(shared);
    let spawned_reader = std::thread::Builder::new()
        .name("browser-host-reader".into())
        .spawn(move || {
            let _job = job;
            let mut reader = host_reader(stream, &child);
            let mut exiting = None;
            while let Ok(message) = read_message::<HostMessage, _>(&mut reader) {
                if let HostMessage::Event(Event::Exiting { reason }) = &message {
                    exiting = Some(*reason);
                }
                if let Some(message) = present(&reader_shared, &mut reader, pid, message) {
                    deliver(&reader_shared, message);
                }
            }
            transport::close(reader.stream());
            let status = child.wait().ok();
            host_gone(&reader_shared, generation, exiting, status, &stderr_tail);
        });
    if spawned_reader.is_err() {
        log::warn!("browser host: cannot start the reader thread");
    }
}

#[cfg(unix)]
fn host_reader(stream: Stream, _child: &Child) -> StreamReader {
    FdReader::new(stream)
}

#[cfg(windows)]
fn host_reader(stream: Stream, child: &Child) -> StreamReader {
    use std::os::windows::io::AsHandle;
    let source = child.as_handle().try_clone_to_owned().ok();
    FdReader::from_process(stream, source)
}

#[cfg(target_os = "macos")]
fn gpu_handles(
    _reader: &mut StreamReader,
    tab: TabId,
    generation: u64,
    count: usize,
    host_pid: u32,
) -> Result<Vec<GpuHandle>, String> {
    let surfaces =
        crate::surfaces::inbox()?.take(tab, generation, host_pid, crate::surfaces::POOL_ARRIVAL)?;
    if surfaces.len() != count {
        return Err(format!(
            "the GPU frame pool sent {} surfaces for {count}",
            surfaces.len()
        ));
    }
    Ok(surfaces.into_iter().map(GpuHandle::Surface).collect())
}

#[cfg(not(target_os = "macos"))]
fn gpu_handles(
    reader: &mut StreamReader,
    _tab: TabId,
    _generation: u64,
    count: usize,
    _host_pid: u32,
) -> Result<Vec<GpuHandle>, String> {
    reader
        .take_fds(count)
        .map(|fds| fds.into_iter().map(GpuHandle::Fd).collect())
        .ok_or_else(|| "the GPU frame slots arrived without their handles".to_string())
}

fn present(
    shared: &Shared,
    reader: &mut StreamReader,
    host_pid: u32,
    message: HostMessage,
) -> Option<HostMessage> {
    match message {
        HostMessage::Event(Event::Surface {
            tab,
            generation,
            width,
            height,
            stride,
            slots,
        }) => {
            let adopted = reader
                .take_fds(slots as usize)
                .ok_or_else(|| "the frame slots arrived without their descriptors".to_string())
                .and_then(|fds| {
                    shared
                        .frames
                        .adopt_surface(tab, generation, width, height, stride, fds)
                });
            match adopted {
                Ok(()) => None,
                Err(reason) => Some(HostMessage::Event(Event::PresentationFailed {
                    tab,
                    reason,
                })),
            }
        }
        HostMessage::Event(Event::GpuSurface {
            tab,
            generation,
            width,
            height,
            fourcc,
            modifier,
            planes,
            slots,
        }) => {
            let count = planes.len().saturating_mul(slots as usize);
            let adopted = gpu_handles(reader, tab, generation, count, host_pid).and_then(|fds| {
                shared.frames.adopt_gpu_pool(
                    tab, generation, width, height, fourcc, modifier, planes, fds, slots,
                )
            });
            match adopted {
                Ok(()) => None,
                Err(reason) => Some(HostMessage::Event(Event::PresentationFallback {
                    tab,
                    reason,
                })),
            }
        }
        HostMessage::Event(Event::Frame(frame)) => {
            let releases = shared.frames.accept(&frame);
            if !releases.is_empty() {
                let mut state = shared.lock();
                for release in releases {
                    send_quietly(
                        &mut state,
                        HostCommand::ReleaseFrame {
                            tab: release.tab,
                            generation: release.generation,
                            slot: release.slot,
                        },
                    );
                }
            }
            None
        }
        HostMessage::Event(Event::Closed { tab }) => {
            shared.frames.forget(tab);
            Some(HostMessage::Event(Event::Closed { tab }))
        }
        HostMessage::Handles { handles } => {
            if let Err(reason) = reader.adopt_handles(&handles) {
                log::warn!("browser host: {reason}");
            }
            None
        }
        other => Some(other),
    }
}

fn deliver(shared: &Shared, message: HostMessage) {
    match message {
        HostMessage::Reply { id, outcome } => {
            let result = outcome.into_result();
            let answer = {
                let mut state = shared.lock();
                let pending = state.pending.remove(&id);
                if let (
                    Some(Pending {
                        opens: Some(tab), ..
                    }),
                    Err(error),
                ) = (&pending, &result)
                    && let Some(record) = state.tabs.get_mut(tab)
                {
                    record.status = TabStatus::Failed {
                        reason: error.to_string(),
                    };
                    record.unknown_to_host = true;
                }
                pending.map(|pending| pending.answer)
            };
            if let Some(answer) = answer {
                let _ = answer.send(result);
            }
        }
        HostMessage::Event(event) => {
            record_event(&mut shared.lock(), &event);
            shared.emit(ClientEvent::Browser(event));
        }
        HostMessage::Welcome(_) | HostMessage::Refused(_) | HostMessage::Handles { .. } => {}
    }
}

fn record_event(state: &mut State, event: &Event) {
    let Some(tab) = event.tab() else { return };
    if let Event::Closed { .. } = event {
        state.tabs.remove(&tab);
        return;
    }
    let Some(record) = state.tabs.get_mut(&tab) else {
        return;
    };
    let status = match event {
        Event::LoadStarted { url, .. } => TabStatus::Loading { url: url.clone() },
        Event::Loaded {
            url, http_status, ..
        } => TabStatus::Loaded {
            url: url.clone(),
            http_status: *http_status,
        },
        Event::OriginDecisionRequested { origin, url, .. } => TabStatus::AwaitingDecision {
            origin: origin.clone(),
            url: url.clone(),
        },
        Event::NavigationRefused { url, refusal, .. } => TabStatus::Refused {
            url: url.clone(),
            refusal: refusal.clone(),
        },
        Event::Crashed { reason, .. } => TabStatus::Crashed {
            reason: reason.clone(),
        },
        _ => return,
    };
    if let TabStatus::Loading { url } | TabStatus::Loaded { url, .. } = &status
        && url != "about:blank"
    {
        record.url = url.clone();
    }
    record.status = status;
}

fn host_gone(
    shared: &Shared,
    generation: u64,
    exiting: Option<ExitReason>,
    status: Option<std::process::ExitStatus>,
    stderr_tail: &Mutex<VecDeque<u8>>,
) {
    let mut crashed = Vec::new();
    let reason = {
        let mut state = shared.lock();
        let current =
            matches!(&state.host, HostState::Running { generation: g, .. } if *g == generation);
        if !current {
            return;
        }
        state.host = HostState::Stopped;
        let reason = match exiting {
            Some(_) => HOST_STOPPED_MESSAGE.to_string(),
            None => start_failure(HOST_STOPPED_MESSAGE, status, stderr_tail),
        };
        for (_, pending) in state.pending.drain() {
            let _ = pending.answer.send(Err(CommandError::HostUnavailable {
                reason: reason.clone(),
            }));
        }
        for (tab, record) in state.tabs.iter_mut() {
            shared.frames.drop_surface(*tab);
            record.status = TabStatus::Crashed {
                reason: reason.clone(),
            };
            record.unknown_to_host = true;
            crashed.push(*tab);
        }
        reason
    };
    for tab in crashed {
        shared.emit(ClientEvent::Browser(Event::Crashed {
            tab,
            reason: reason.clone(),
        }));
    }
    match exiting {
        Some(reason) => shared.emit(ClientEvent::HostExited { reason }),
        None => shared.emit(ClientEvent::HostCrashed { reason }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_bootstrap_file_is_named_and_starts_nothing() {
        let runtime = tempfile::tempdir().unwrap();
        let bootstrap = runtime.path().join("paneflow-browser-host.exe");
        let engine = runtime.path().join("paneflow-browser-host.dll");
        std::fs::write(&engine, b"engine").unwrap();
        assert_eq!(
            crate::binary::missing_engine_file(&bootstrap, true),
            Some(bootstrap.clone())
        );
        std::fs::write(&bootstrap, b"bootstrap").unwrap();
        std::fs::remove_file(&engine).unwrap();
        assert_eq!(
            crate::binary::missing_engine_file(&bootstrap, true),
            Some(engine.clone())
        );
        assert_eq!(crate::binary::missing_engine_file(&bootstrap, false), None);

        let home = tempfile::tempdir().unwrap();
        let config = HostConfig::for_home(home.path().to_path_buf());
        let absent = runtime
            .path()
            .join("absent")
            .join("paneflow-browser-host.exe");
        let Err(failure) = launch(&config, &absent, None) else {
            panic!("an engine without its bootstrap executable started");
        };
        assert!(
            failure.reason.contains(&absent.display().to_string()),
            "{}",
            failure.reason
        );
        let next = paneflow_home::browser_endpoint_path(
            home.path(),
            std::process::id(),
            next_endpoint_instance(),
        );
        let previous = paneflow_home::browser_endpoint_path(
            home.path(),
            std::process::id(),
            next_endpoint_instance() - 2,
        );
        assert!(!previous.exists() && !next.exists());
    }

    #[test]
    fn a_crash_reason_names_the_host_s_own_last_line_and_skips_chromium_s_logs() {
        let tail = Mutex::new(VecDeque::from(
            b"paneflow-browser-host: the profile directory is locked\n\
              [22666:1260166:1206/010000.037495:ERROR:services/on_device_model/ml/gpu_blocklist.cc:120] Unable to get gpu adapter\n\
              [1206/010000.1:WARNING:x.cc(1)] y\n"
                .to_vec(),
        ));
        let reason = start_failure(HOST_STOPPED_MESSAGE, None, &tail);
        assert_eq!(
            reason,
            format!(
                "{HOST_STOPPED_MESSAGE}: paneflow-browser-host: the profile directory is locked"
            )
        );
        let only_logs = Mutex::new(VecDeque::from(
            b"[22666:1260166:1206/010000.037495:ERROR:gpu_blocklist.cc:120] Unable to get gpu adapter\n"
                .to_vec(),
        ));
        assert_eq!(
            start_failure(HOST_STOPPED_MESSAGE, None, &only_logs),
            HOST_STOPPED_MESSAGE
        );
        assert!(!is_engine_log_line(
            "[sandbox] the Chromium sandbox cannot start"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_gpu_pool_that_never_reaches_the_window_moves_its_tab_to_the_cpu_path_with_the_reason() {
        let home = std::env::temp_dir().join(format!("paneflow-fallback-{}", std::process::id()));
        let (client, _events) = BrowserClient::new(HostConfig::for_home(home));
        let (window_end, _host_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut reader = StreamReader::new(window_end);
        let tab = TabId(7);
        let pool = HostMessage::Event(Event::GpuSurface {
            tab,
            generation: 1,
            width: 64,
            height: 32,
            fourcc: u32::from_le_bytes(*b"AR24"),
            modifier: 0,
            planes: vec![paneflow_browser_proto::PlaneLayout {
                offset: 0,
                stride: 256,
            }],
            slots: 3,
        });
        let unrelated_host = std::process::id().wrapping_add(1);
        let Some(HostMessage::Event(Event::PresentationFallback { tab: fell, reason })) =
            present(&client.shared, &mut reader, unrelated_host, pool)
        else {
            panic!("a pool whose transfer failed did not produce a presentation fallback");
        };
        assert_eq!(fell, tab);
        assert!(!reason.is_empty());
        assert!(client.take_frame(tab).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_gpu_texture_handle_the_window_cannot_take_moves_its_tab_to_the_cpu_path_with_the_reason() {
        use std::os::windows::io::BorrowedHandle;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let home = std::env::temp_dir().join(format!("paneflow-fallback-{}", std::process::id()));
        let (client, _events) = BrowserClient::new(HostConfig::for_home(home));
        let name = std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-supervisor-test-{}",
            std::process::id()
        ));
        let mut server = paneflow_browser_proto::pipe::PipeServer::create(&name).unwrap();
        let _host_end = paneflow_browser_proto::pipe::connect(&name).unwrap();
        let window_end = server
            .accept(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let engine = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) }
            .try_clone_to_owned()
            .unwrap();
        let mut reader = FdReader::from_process(window_end, Some(engine));
        let closed = HostMessage::Handles {
            handles: vec![0x7fff_fff0, 0x7fff_fff4, 0x7fff_fff8],
        };
        assert!(present(&client.shared, &mut reader, 1, closed).is_none());
        let tab = TabId(7);
        let pool = HostMessage::Event(Event::GpuSurface {
            tab,
            generation: 1,
            width: 64,
            height: 32,
            fourcc: u32::from_le_bytes(*b"AR24"),
            modifier: 0,
            planes: vec![paneflow_browser_proto::PlaneLayout {
                offset: 0,
                stride: 256,
            }],
            slots: 3,
        });
        let Some(HostMessage::Event(Event::PresentationFallback { tab: fell, reason })) =
            present(&client.shared, &mut reader, 1, pool)
        else {
            panic!(
                "a pool whose handles could not be taken did not produce a presentation fallback"
            );
        };
        assert_eq!(fell, tab);
        assert!(
            reason.contains("GPU frame slots arrived without"),
            "{reason}"
        );
        assert!(client.take_frame(tab).is_none());
    }
}
