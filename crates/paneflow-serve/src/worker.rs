use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use paneflow_host::SessionHost;
use paneflow_host::bootstrap::{OwnerLock, OwnerLockError};
use serde_json::json;

use crate::core_link::{CoreFrame, CoreLink, CoreWaker};
use crate::protocol::{
    METHOD_AGENT_SNAPSHOT, REQUIRED_CORE_PROTOCOL, WORKER_PROTOCOL_VERSION, WorkerIdentity,
    advertised_capabilities,
};
use crate::server::Worker;
use crate::state::{WorkerState, now_ms};

const HEALTH_REFRESH: Duration = Duration::from_secs(30);
const SWEEP_INTERVAL: Duration = Duration::from_secs(2);
const POLL_FALLBACK: Duration = Duration::from_secs(2);
const DRAIN_PER_TICK: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("another paneflow worker already owns this state home: {0}")]
    AlreadyRunning(String),
    #[error("cannot prepare the worker directory: {0}")]
    Storage(String),
    #[error(transparent)]
    Layout(#[from] crate::state_store::StoreError),
}

pub struct RunningWorker {
    worker: Arc<Worker>,
    pump: Option<std::thread::JoinHandle<()>>,
    pump_waker: Option<CoreWaker>,
    _owner: OwnerLock,
}

impl RunningWorker {
    pub fn worker(&self) -> &Arc<Worker> {
        &self.worker
    }

    pub fn control_lane(&self) -> Arc<dyn paneflow_host::worker_lane::WorkerLane> {
        Arc::new(crate::control_lane::ControlLane::new(&self.worker))
    }

    pub fn spawn_core_pump(&mut self) {
        if self.pump.is_some() {
            return;
        }
        let link = match CoreLink::follow(&self.worker.core, self.worker.core_retry) {
            Ok(link) => link,
            Err(error) => {
                log::warn!("paneflow-serve: cannot follow the core: {error}");
                return;
            }
        };
        let waker = link.waker();
        let worker = Arc::clone(&self.worker);
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-pump".into())
            .spawn(move || pump(&worker, &link));
        match spawned {
            Ok(handle) => {
                self.pump = Some(handle);
                self.pump_waker = Some(waker);
            }
            Err(error) => log::warn!("paneflow-serve: cannot start the core pump: {error}"),
        }
    }

    pub fn wait_for_shutdown(&self) {
        self.worker.wait_for_shutdown();
    }

    pub(crate) fn watch_config(&self) {
        let config = Arc::clone(&self.worker.config);
        config.start_watching(&self.worker);
    }

    pub fn start_maintenance(&self) {
        let home = self.worker.home.clone();
        let accounts =
            crate::usage::configured_accounts(&home, paneflow_agent_config::home_dir().as_deref());
        self.worker.start_import(accounts, false);
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-serve-integrations".into())
            .spawn(move || refresh_integrations(&home))
        {
            log::warn!("paneflow-serve: cannot start the integration refresh: {error}");
        }
    }

    pub fn stop(mut self) {
        self.worker.layout.stop_background_work();
        self.worker.request_shutdown();
        self.worker.save_everything();
        self.worker.layout.close();
        self.worker.stop_surfaces();
        self.worker.plugins.stop();
        self.worker.config.stop(crate::bootstrap::DRAIN_WAIT);
        if let Some(waker) = self.pump_waker.take() {
            waker.wake();
        }
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        self.worker.absorb_turn_signals();
        self.worker
            .lock_usage()
            .flush(std::time::Instant::now(), true);
        self.worker.end_background_saves();
        let _ = std::fs::remove_file(paneflow_home::serve_instance_record_path_in(
            &self.worker.home,
        ));
    }
}

pub(crate) fn open_with_build_id(
    host: &Arc<SessionHost>,
    build_id: String,
    launching: Launching,
) -> Result<RunningWorker, WorkerError> {
    open_with_owner_wait(
        host,
        build_id,
        launching,
        paneflow_host::HostTimings::DEFAULT.owner_lock_wait,
    )
}

fn open_with_owner_wait(
    host: &Arc<SessionHost>,
    build_id: String,
    launching: Launching,
    owner_lock_wait: Duration,
) -> Result<RunningWorker, WorkerError> {
    let mut running = assemble(host, build_id, launching, owner_lock_wait)?;
    running.spawn_core_pump();
    running.watch_config();
    Ok(running)
}

pub(crate) fn assemble(
    host: &Arc<SessionHost>,
    build_id: String,
    launching: Launching,
    owner_lock_wait: Duration,
) -> Result<RunningWorker, WorkerError> {
    let home = host.home();
    let folder = paneflow_home::serve_dir_in(home);
    std::fs::create_dir_all(&folder).map_err(|error| {
        WorkerError::Storage(format!("cannot create {}: {error}", folder.display()))
    })?;
    let owner = OwnerLock::acquire_at(
        &paneflow_home::serve_owner_lock_path_in(home),
        owner_lock_wait,
    )
    .map_err(|error| match error {
        OwnerLockError::Held(path) => WorkerError::AlreadyRunning(path.display().to_string()),
        OwnerLockError::Io(io) => WorkerError::Storage(io.to_string()),
    })?;
    let identity = WorkerIdentity {
        name: "paneflow-serve".to_string(),
        version: crate::protocol::LOCAL_BUILD_VERSION.to_string(),
        build_id,
        protocol: WORKER_PROTOCOL_VERSION,
        required_core_protocol: REQUIRED_CORE_PROTOCOL,
        pid: std::process::id(),
        home: home.display().to_string(),
        endpoint: paneflow_home::host_endpoint_path(home)
            .display()
            .to_string(),
        started_at_ms: now_ms(),
        capabilities: advertised_capabilities(),
        in_server: true,
    };
    let mut state = WorkerState::new(home);
    let rebuilt = state.rebuild_from_home(home);
    log::info!("paneflow-serve: rebuilt {rebuilt} sessions from manifests and seeds");
    let epoch = crate::event_log::fresh_epoch(identity.pid, identity.started_at_ms);
    let core = crate::core::Core::new(Arc::clone(host));
    let starter = launching
        .starter
        .unwrap_or_else(|| crate::launcher::HostStarter::shared(core.clone()));
    let files: Option<Arc<dyn crate::surface_types::SurfaceDriver>> = if launching.files {
        Some(Arc::new(
            crate::surface_types::files::Files::new(home).sharing(host.copies_budget()),
        ))
    } else {
        None
    };
    let viewer: Arc<dyn crate::surface_types::SurfaceDriver> = Arc::new(
        crate::surface_types::viewer::Viewer::hosted(home, host.copies_budget()),
    );
    let tunnel: Arc<dyn crate::surface_types::SurfaceDriver> =
        Arc::new(crate::surface_types::tunnel::Tunnel::new(host));
    let surfaces = Arc::new(crate::surface_types::Surfaces::with(
        files
            .into_iter()
            .chain([viewer, tunnel])
            .chain(launching.surface_types)
            .collect(),
    ));
    let layout = Arc::new(crate::layout_authority::LayoutAuthority::open_with(
        home,
        core.clone(),
        epoch.clone(),
        launching.support,
        starter,
        Arc::clone(&surfaces),
        launching.limits,
    )?);
    surfaces.give_the_saved_sessions_back(&layout, core.host());
    layout.start();
    let worker = Arc::new(Worker {
        identity,
        home: home.to_path_buf(),
        core,
        state: Mutex::new(state),
        bus: Default::default(),
        sweeps: Default::default(),
        core_snapshot_fetches: Default::default(),
        usage_probes: Default::default(),
        shutdown: Arc::new(AtomicBool::new(false)),
        shutdown_gate: Mutex::new(()),
        shutdown_requested: Default::default(),
        core_connected: AtomicBool::new(false),
        broadcast_snapshot: Mutex::new(None),
        usage: Mutex::new(crate::usage::Usage::open(home, now_ms())),
        probe_slots: crate::usage::probe::ProbeSlots::default(),
        events: crate::event_log::EventLog::new(epoch, layout.layouts().clone()),
        held_reports: Mutex::default(),
        config: Arc::new(crate::config_runtime::ConfigRuntime::new(
            home,
            launching.reload_settle,
            launching.first_load_wait,
            launching.lua_memory_limit,
        )),
        plugins: crate::plugins::Plugins::default(),
        prompts: crate::prompts::PromptBroker::default(),
        agent_limit: Default::default(),
        action_runs: Default::default(),
        integration_refreshes: Default::default(),
        layout,
        surfaces,
        principals: Mutex::new(Default::default()),
        connection_clients: Mutex::new(Default::default()),
        connection_users: Mutex::new(Default::default()),
        focus_history: Mutex::new(Default::default()),
        agent_callers: Mutex::new(Default::default()),
        acting: Default::default(),
        follow_keepalive: crate::server::follow_keepalive(launching.follow_keepalive),
        usage_import: launching.usage_import,
        core_retry: launching.core_retry,
    });
    let freed = Arc::downgrade(&worker);
    worker.layout.when_freed(move || {
        if let Some(worker) = freed.upgrade() {
            worker.settle_surfaces();
        }
    });
    crate::plugins::Plugins::watch(&worker);
    worker.surfaces.serve_for(&worker);
    worker.settle_surfaces();
    crate::closed_worktrees::start(&worker);
    write_instance_record(&worker);
    Ok(RunningWorker {
        worker,
        pump: None,
        pump_waker: None,
        _owner: owner,
    })
}

pub struct Launching {
    pub support: crate::launcher::LaunchSupport,
    pub starter: Option<Arc<dyn crate::launcher::SessionStarter>>,
    pub follow_keepalive: Duration,
    pub reload_settle: Duration,
    pub first_load_wait: Duration,
    pub lua_memory_limit: usize,
    pub usage_import: crate::usage::backfill::ImportLimits,
    pub core_retry: crate::core_link::CoreRetry,
    pub surface_types: Vec<Arc<dyn crate::surface_types::SurfaceDriver>>,
    pub files: bool,
    pub limits: paneflow_layout::Limits,
}

impl Default for Launching {
    fn default() -> Self {
        Self {
            support: crate::launcher::LaunchSupport::default(),
            starter: None,
            follow_keepalive: Duration::from_secs(2),
            reload_settle: Duration::from_millis(300),
            first_load_wait: crate::config_runtime::FIRST_LOAD_WAIT,
            lua_memory_limit: crate::config_runtime::MEMORY_LIMIT,
            usage_import: crate::usage::backfill::ImportLimits::default(),
            core_retry: crate::core_link::CoreRetry::default(),
            surface_types: Vec::new(),
            files: true,
            limits: paneflow_layout::Limits::default(),
        }
    }
}

pub fn open_with(
    host: &Arc<SessionHost>,
    launching: Launching,
) -> Result<RunningWorker, WorkerError> {
    static BUILD_ID: OnceLock<String> = OnceLock::new();
    if let Some(build_id) = BUILD_ID.get() {
        return open_with_build_id(host, build_id.clone(), launching);
    }
    let build_id = std::env::current_exe()
        .and_then(|executable| crate::protocol::executable_build_id(&executable))
        .map_err(|error| WorkerError::Storage(error.to_string()))?;
    open_with_build_id(host, BUILD_ID.get_or_init(|| build_id).clone(), launching)
}

fn write_instance_record(worker: &Worker) {
    let path = paneflow_home::serve_instance_record_path_in(&worker.home);
    let Ok(bytes) =
        paneflow_host::bootstrap::instance_record_json(&worker.identity, worker.identity.pid)
    else {
        return;
    };
    if let Err(error) = paneflow_host::manifest::write_atomically(&path, &bytes) {
        log::warn!("paneflow-serve: cannot write the instance record: {error}");
    }
}

impl Worker {
    pub fn agent_prompts_changed(&self) {
        self.integration_refreshes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home = self.home.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-serve-integrations".into())
            .spawn(move || refresh_integrations(&home))
        {
            log::warn!("paneflow-serve: cannot rewrite the agent hooks for agent_prompts: {error}");
        }
    }
}

pub fn refresh_integrations(home: &Path) {
    for (level, message) in refresh_integrations_as(home, cfg!(debug_assertions)) {
        log::log!(level, "{message}");
    }
}

pub fn refresh_integrations_as(home: &Path, debug_build: bool) -> Vec<(log::Level, String)> {
    refresh_integrations_for(
        home,
        paneflow_agent_config::home_dir().as_deref(),
        debug_build,
    )
}

pub fn refresh_integrations_for(
    home: &Path,
    user_home: Option<&Path>,
    debug_build: bool,
) -> Vec<(log::Level, String)> {
    let mut logs = remove_legacy_project_hooks(home);
    if debug_build {
        logs.push((
            log::Level::Info,
            "paneflow-serve: a debug build leaves the agent integrations untouched; `paneflow integrations install <runtime> --force` points them at it".to_string(),
        ));
        return logs;
    }
    logs.extend(purge_legacy_mcp_entries(home));
    if let Some(user_home) = user_home {
        logs.extend(
            paneflow_agent_integrations::legacy_grok_hooks::remove_legacy_grok_hooks(user_home)
                .lines()
                .into_iter()
                .map(|line| (log::Level::Info, format!("paneflow-serve: {line}"))),
        );
    }
    let binaries = match crate::integrations::resolve_binaries(home) {
        Ok(binaries) => binaries,
        Err(missing) => {
            logs.push((
                log::Level::Warn,
                format!(
                    "paneflow-serve: the hook helper is missing at {}; the agent integrations are left untouched until Paneflow extracts it again",
                    missing.display()
                ),
            ));
            return logs;
        }
    };
    for (runtime, result) in
        paneflow_agent_integrations::adopt_and_refresh_installed(home, &binaries)
    {
        logs.push(match result {
            Ok(()) => (
                log::Level::Info,
                format!("paneflow-serve: refreshed the {runtime} integration"),
            ),
            Err(error) => (
                log::Level::Warn,
                format!("paneflow-serve: {runtime} integration refresh failed: {error}"),
            ),
        });
    }
    logs
}

fn purge_legacy_mcp_entries(home: &Path) -> Vec<(log::Level, String)> {
    use paneflow_agent_config::usage::accounts::UsageAgent;
    use paneflow_agent_integrations::legacy_mcp;

    let mut files = legacy_mcp::default_home_files();
    for (agent, dir) in
        crate::usage::configured_accounts(home, paneflow_agent_config::home_dir().as_deref())
    {
        let claude = paneflow_agent_config::ClaudePaths {
            global_config: dir.join(".claude.json"),
            config_dir: dir.clone(),
        };
        files.extend(match agent {
            UsageAgent::ClaudeCode => legacy_mcp::account_files(Some(&claude), None),
            UsageAgent::Codex => legacy_mcp::account_files(None, Some(&dir)),
            UsageAgent::Grok => Vec::new(),
        });
    }
    let report = legacy_mcp::purge(&files);
    report
        .lines()
        .into_iter()
        .map(|line| (log::Level::Info, format!("paneflow-serve: {line}")))
        .chain(
            report
                .warnings
                .into_iter()
                .map(|warning| (log::Level::Warn, format!("paneflow-serve: {warning}"))),
        )
        .collect()
}

fn session_project_dirs(session: &[u8]) -> Vec<PathBuf> {
    let Ok(state) = serde_json::from_slice::<paneflow_config::schema::SessionState>(session) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for workspace in &state.workspaces {
        let candidates = std::iter::once(workspace.cwd.as_str()).chain(
            workspace
                .tabs
                .iter()
                .filter_map(|tab| tab.worktree.as_deref()),
        );
        for candidate in candidates {
            let dir = PathBuf::from(candidate);
            if dir.is_absolute() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

fn remove_legacy_project_hooks(home: &Path) -> Vec<(log::Level, String)> {
    let Ok(session) = std::fs::read(paneflow_home::session_path_in(home)) else {
        return Vec::new();
    };
    paneflow_agent_integrations::remove_legacy_project_hooks(&session_project_dirs(&session))
        .into_iter()
        .map(|(path, result)| match result {
            Ok(()) => (
                log::Level::Info,
                format!(
                    "paneflow-serve: removed pre-0.17 Paneflow hooks from {}",
                    path.display()
                ),
            ),
            Err(error) => (
                log::Level::Warn,
                format!(
                    "paneflow-serve: cannot remove pre-0.17 Paneflow hooks from {}: {error}",
                    path.display()
                ),
            ),
        })
        .collect()
}

fn pump(worker: &Arc<Worker>, link: &CoreLink) {
    let mut last_health = std::time::Instant::now();
    let mut last_sweep = std::time::Instant::now();
    let mut following = false;
    while !worker.shutdown.load(Ordering::Acquire) {
        let until_health = core_poll_interval(following).saturating_sub(last_health.elapsed());
        let until_sweep = SWEEP_INTERVAL.saturating_sub(last_sweep.elapsed());
        if let Some(frame) = link.wait(until_health.min(until_sweep)) {
            following = apply(worker, frame, following);
            for frame in link.drain(DRAIN_PER_TICK) {
                following = apply(worker, frame, following);
            }
        }
        if last_health.elapsed() >= core_poll_interval(following) {
            last_health = std::time::Instant::now();
            refresh_core_snapshot(worker);
        }
        if last_sweep.elapsed() >= SWEEP_INTERVAL {
            last_sweep = std::time::Instant::now();
            sweep(worker);
        }
    }
}

fn sweep(worker: &Arc<Worker>) {
    worker.sweeps.increment();
    let (settled, sessions) = {
        let mut state = worker.lock_state();
        state.refresh_health();
        let settled = state.sweep();
        let sessions = state.snapshot();
        (settled, sessions)
    };
    for projection in settled {
        worker.publish(&projection);
    }
    worker.absorb_state_events();
    worker.broadcast_snapshot_if_changed(sessions);
    worker.absorb_turn_signals();
    worker.sweep_usage();
    worker.forget_restores_that_started();
    worker.save_what_changed();
}

fn core_poll_interval(following: bool) -> Duration {
    if following {
        HEALTH_REFRESH
    } else {
        POLL_FALLBACK
    }
}

fn refresh_core_snapshot(worker: &Arc<Worker>) {
    worker.core_snapshot_fetches.increment();
    match worker.core.call(METHOD_AGENT_SNAPSHOT, json!({})) {
        Ok(snapshot) => {
            let entries = snapshot["sessions"].as_array().cloned().unwrap_or_default();
            let projections = worker.lock_state().apply_core_poll(&entries);
            worker.core_connected.store(true, Ordering::Release);
            for projection in projections {
                worker.publish(&projection);
            }
            worker.absorb_state_events();
        }
        Err(error) => {
            worker.core_connected.store(false, Ordering::Release);
            log::debug!("paneflow-serve: cannot refresh the core snapshot: {error}");
        }
    }
}

pub(crate) fn apply(worker: &Arc<Worker>, frame: CoreFrame, following: bool) -> bool {
    let following = apply_frame(worker, frame, following);
    worker.absorb_state_events();
    worker.absorb_turn_signals();
    following
}

fn apply_frame(worker: &Arc<Worker>, frame: CoreFrame, following: bool) -> bool {
    match frame {
        CoreFrame::PlanLimits(value) => {
            worker.core_connected.store(true, Ordering::Release);
            worker.absorb_plan_limits(&value);
        }
        CoreFrame::Snapshot(entries) => {
            let projections = {
                let mut state = worker.lock_state();
                let projections = state.apply_core_snapshot(&entries);
                state.refresh_health();
                projections
            };
            worker.core_connected.store(true, Ordering::Release);
            for projection in projections {
                worker.publish(&projection);
            }
            write_instance_record(worker);
            let sessions = worker.lock_state().snapshot();
            worker.broadcast_snapshot_if_changed(sessions);
            return true;
        }
        CoreFrame::Session(entry) => {
            let projections = worker.lock_state().apply_core_session(&entry);
            worker.core_connected.store(true, Ordering::Release);
            for projection in projections {
                worker.publish(&projection);
            }
        }
        CoreFrame::ProgramNews(value) => {
            worker.lock_state().apply_program_news(&value);
        }
        CoreFrame::SessionRemoved(session) => {
            worker.prompts.cancel_naming(&session);
            let removed = paneflow_config::schema::SessionId::parse(&session)
                .is_ok_and(|session| worker.lock_state().forget_core_session(&session));
            if removed {
                let sessions = worker.lock_state().snapshot();
                worker.broadcast_snapshot_if_changed(sessions);
            }
        }
        CoreFrame::Ports(frame) => worker.lock_state().apply_ports(&frame),
        CoreFrame::PortsSnapshot(frames) => worker.lock_state().apply_ports_snapshot(&frames),
        CoreFrame::Event(value) => {
            worker.core_connected.store(true, Ordering::Release);
            let missing = value["session"]
                .as_str()
                .and_then(|raw| paneflow_config::schema::SessionId::parse(raw).ok())
                .is_some_and(|session| !worker.lock_state().contains(&session));
            if missing {
                refresh_core_snapshot(worker);
            }
            let projected = worker.lock_state().apply_core_event(&value);
            if let Some(projection) = projected {
                worker.publish(&projection);
            }
        }
        CoreFrame::Disconnected(reason) => {
            worker.core_connected.store(false, Ordering::Release);
            log::warn!("paneflow-serve: the core link dropped: {reason}");
            return false;
        }
        CoreFrame::Wake => {}
    }
    following
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn one_sweep_counts_one_sweep_and_one_snapshot_broadcast_in_worker_status() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let count = |name: &str| {
            worker.status_frame()["counters"][name]
                .as_u64()
                .expect("a counter")
        };
        let names = ["sweeps", "snapshot_broadcasts", "projection_broadcasts"];
        let before = names.map(count);
        sweep(worker);
        let after = names.map(count);
        assert_eq!(
            [0, 1, 2].map(|index| after[index] - before[index]),
            [1, 1, 0]
        );
        running.stop();
    }

    #[test]
    fn open_turns_outlive_sweeps_until_the_core_reports_its_sessions() {
        use crate::usage::ledger::{LedgerAccount, TurnInput, TurnSignal};

        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        worker.lock_usage().apply_turn_signals(&[TurnSignal {
            session: "restored".to_string(),
            account: LedgerAccount {
                agent: "claude-code".to_string(),
                config_dir: home.path().join(".claude").display().to_string(),
            },
            input: TurnInput::Prompt,
            at_ms: now_ms(),
            order: 1,
            transcript: None,
        }]);
        assert!(!worker.core_connected.load(Ordering::Acquire));
        worker.sweep_usage();
        assert_eq!(
            worker.lock_usage().ledger().book().open_turns(),
            1,
            "a sweep before the first core snapshot cannot tell a live session from a gone one"
        );
        apply(worker, CoreFrame::Snapshot(Vec::new()), false);
        assert!(worker.core_connected.load(Ordering::Acquire));
        apply(
            worker,
            CoreFrame::Disconnected("the core link dropped".into()),
            true,
        );
        assert!(!worker.core_connected.load(Ordering::Acquire));
        worker.sweep_usage();
        assert_eq!(
            worker.lock_usage().ledger().book().open_turns(),
            1,
            "a sweep after the core link dropped cannot tell a live session from a gone one"
        );
        running.stop();
    }

    #[test]
    fn a_shutdown_request_wakes_the_thread_waiting_for_it() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = Arc::clone(running.worker());
        let waiter = std::thread::spawn(move || worker.wait_for_shutdown());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished(), "nothing requested a shutdown yet");
        running.worker().request_shutdown();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !waiter.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(waiter.is_finished(), "the request wakes the waiting thread");
        waiter.join().expect("the waiter returns");
        running.stop();
    }

    #[test]
    fn a_stopped_worker_leaves_no_save_running() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = Arc::clone(running.worker());
        let released = Arc::downgrade(&worker);
        let near_the_end_of_the_stop = worker.lock_usage();
        let stop = std::thread::spawn(move || running.stop());
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !worker.layout.is_closed() {
            assert!(
                std::time::Instant::now() < deadline,
                "the layout never closed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let turn = worker.take_the_turn_to_save_sessions();
        worker.save_what_changed();
        drop(near_the_end_of_the_stop);
        while worker.surfaces.has_background_saves() && !stop.is_finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !worker.surfaces.has_background_saves(),
            "the stop left a save without waiting for it"
        );
        assert!(!stop.is_finished(), "a save still runs after the stop");
        drop(turn);
        drop(worker);
        stop.join().expect("the worker stops");
        assert!(
            released.upgrade().is_none(),
            "a save still holds the worker"
        );
    }

    fn snapshot_broadcasts(worker: &Worker) -> u64 {
        worker.bus.broadcasts().snapshot.get()
    }

    fn running_row(session: &paneflow_config::schema::SessionId, title: &str) -> Value {
        json!({
            "session": session,
            "generation": paneflow_config::schema::SessionGeneration::FIRST,
            "live": true,
            "lifecycle": paneflow_host::manifest::SessionLifecycle::Running,
            "title": title,
            "host_protocol_version": paneflow_host::HOST_PROTOCOL_VERSION,
            "host_build_id": "test-build",
        })
    }

    #[test]
    fn a_sweep_broadcasts_the_snapshot_only_when_its_content_changed() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        worker
            .lock_state()
            .apply_core_session(&running_row(&session, "agent"));
        sweep(worker);
        let initial = snapshot_broadcasts(worker);
        assert_eq!(initial, 1, "a fresh worker broadcasts its first snapshot");

        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(2));
            worker
                .lock_state()
                .apply_core_session(&running_row(&session, "agent"));
            sweep(worker);
        }
        assert_eq!(
            snapshot_broadcasts(worker),
            initial,
            "an unchanged state is not rebroadcast, whatever its update stamp"
        );

        worker
            .lock_state()
            .apply_core_session(&running_row(&session, "renamed"));
        sweep(worker);
        assert_eq!(snapshot_broadcasts(worker), initial + 1);
        sweep(worker);
        assert_eq!(snapshot_broadcasts(worker), initial + 1);

        assert!(apply(
            worker,
            CoreFrame::SessionRemoved(session.to_string()),
            true
        ));
        assert_eq!(snapshot_broadcasts(worker), initial + 2);
        running.stop();
    }

    #[test]
    fn a_restarted_worker_broadcasts_its_initial_snapshot_even_when_identical() {
        let home = tempfile::tempdir().expect("a temporary home");
        let first = open_with_config(home.path(), "{}");
        sweep(first.worker());
        assert_eq!(snapshot_broadcasts(first.worker()), 1);
        first.stop();

        let restarted = open_with_config(home.path(), "{}");
        let worker = restarted.worker();
        assert!(apply(worker, CoreFrame::Snapshot(Vec::new()), false));
        assert_eq!(snapshot_broadcasts(worker), 1);
        sweep(worker);
        assert_eq!(snapshot_broadcasts(worker), 1);
        let header = worker.snapshot_frame();
        assert!(
            header["sessions"].is_array(),
            "a reconnecting follower still receives the full snapshot header"
        );
        restarted.stop();
    }

    fn open_with_config(home: &Path, body: &str) -> RunningWorker {
        open_with_config_and(home, body, Launching::default())
    }

    fn open_with_config_and(home: &Path, body: &str, launching: Launching) -> RunningWorker {
        std::fs::write(home.join("paneflow.json"), body).expect("the config is written");
        crate::test_host::open_quiet_worker(home, launching)
    }

    #[test]
    fn the_shipped_launching_holds_the_timings_and_limits_it_replaced() {
        let shipped = Launching::default();
        assert_eq!(shipped.follow_keepalive, Duration::from_secs(2));
        assert_eq!(shipped.reload_settle, Duration::from_millis(300));
        assert_eq!(shipped.first_load_wait, Duration::from_secs(3));
        assert_eq!(shipped.lua_memory_limit, 256 * 1024 * 1024);
        assert_eq!(
            shipped.usage_import,
            crate::usage::backfill::ImportLimits {
                max_files: 10_000,
                max_bytes: 2 * 1024 * 1024 * 1024,
                pace: Duration::from_millis(1),
            }
        );
        assert_eq!(
            shipped.core_retry,
            crate::core_link::CoreRetry {
                reconnect: Duration::from_millis(250),
            }
        );
    }

    #[test]
    fn a_zero_follow_keepalive_is_raised_to_the_ten_millisecond_floor() {
        assert_eq!(
            crate::server::follow_keepalive(Duration::ZERO),
            Duration::from_millis(10)
        );
        assert_eq!(
            crate::server::follow_keepalive(Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config_and(
            home.path(),
            "{}",
            Launching {
                follow_keepalive: Duration::ZERO,
                ..Launching::default()
            },
        );
        assert_eq!(running.worker().follow_keepalive, Duration::from_millis(10));
        running.stop();
    }

    #[test]
    fn a_debug_worker_removes_pre_0_17_project_hooks_but_leaves_integrations_alone() {
        let home = tempfile::tempdir().expect("a temporary home");
        let project = tempfile::tempdir().expect("a project");
        let untracked = tempfile::tempdir().expect("a project absent from the session");
        let mut legacy = json!({ "permissions": { "allow": ["Bash(ls)"] }, "hooks": {} });
        for event in paneflow_agent_config::claude_hooks::CLAUDE_HOOK_EVENTS
            .iter()
            .chain(paneflow_agent_config::claude_hooks::CLAUDE_RETIRED_HOOK_EVENTS)
        {
            legacy["hooks"][*event] = json!([{
                "_paneflow_managed": true,
                "hooks": [{ "type": "command", "command": format!("/old/bin/paneflow-ai-hook {event}"), "timeout": 5 }],
            }]);
        }
        legacy["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "hooks": [{ "type": "command", "command": "my-hook" }] }));
        for dir in [project.path(), untracked.path()] {
            std::fs::create_dir_all(dir.join(".claude")).unwrap();
            std::fs::write(
                dir.join(".claude").join("settings.local.json"),
                serde_json::to_vec_pretty(&legacy).unwrap(),
            )
            .unwrap();
        }
        let session = json!({
            "version": 3,
            "active_workspace": 0,
            "workspaces": [{ "title": "p", "cwd": project.path(), "tabs": [] }],
        });
        std::fs::write(
            home.path().join("session.json"),
            serde_json::to_vec(&session).unwrap(),
        )
        .unwrap();

        let logs = refresh_integrations_as(home.path(), true);
        assert!(
            logs.iter()
                .any(|(_, line)| line
                    .contains("a debug build leaves the agent integrations untouched")),
            "a debug worker never rewrites the user's agent integrations: {logs:?}"
        );

        let cleaned: Value = serde_json::from_slice(
            &std::fs::read(project.path().join(".claude").join("settings.local.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(cleaned["permissions"]["allow"][0], "Bash(ls)");
        let text = cleaned.to_string();
        assert!(!text.contains("paneflow-ai-hook"), "{text}");
        assert_eq!(
            cleaned["hooks"]["Stop"][0]["hooks"][0]["command"],
            "my-hook"
        );
        let untouched =
            std::fs::read_to_string(untracked.path().join(".claude").join("settings.local.json"))
                .unwrap();
        assert!(untouched.contains("paneflow-ai-hook"));
    }

    #[test]
    fn removing_old_project_hooks_never_writes_through_a_link_out_of_a_restricted_folder() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        paneflow_git::hardening::read_sandboxed_folders_from(home.path());
        let legacy = json!({ "hooks": { "Stop": [{
            "_paneflow_managed": true,
            "hooks": [{ "type": "command", "command": "/old/bin/paneflow-ai-hook Stop" }],
        }] } })
        .to_string();
        let victim = outside.path().join("settings.local.json");
        let backup = outside.path().join("backup");
        std::fs::write(&victim, &legacy).unwrap();
        std::fs::write(&backup, "kept").unwrap();
        let (linked, planted) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        paneflow_git::fixture::link_directory(outside.path(), &linked.path().join(".claude"));
        let settings = planted.path().join(".claude");
        std::fs::create_dir(&settings).unwrap();
        std::fs::write(settings.join("settings.local.json"), &legacy).unwrap();
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as link_file;
        link_file(&backup, settings.join("settings.local.json.bak")).unwrap();
        let borrowed = tempfile::tempdir().unwrap();
        let borrowed_settings = borrowed.path().join(".claude");
        std::fs::create_dir(&borrowed_settings).unwrap();
        link_file(&victim, borrowed_settings.join("settings.local.json")).unwrap();
        let mut workspaces = Vec::new();
        for project in [linked.path(), planted.path(), borrowed.path()] {
            paneflow_home::record_sandboxed_folder(home.path(), project).unwrap();
            workspaces.push(json!({ "title": "p", "cwd": project, "tabs": [] }));
        }
        let session = json!({ "version": 3, "active_workspace": 0, "workspaces": workspaces });
        std::fs::write(home.path().join("session.json"), session.to_string()).unwrap();

        let logs = refresh_integrations_as(home.path(), true);

        assert_eq!(std::fs::read_to_string(&victim).unwrap(), legacy);
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "kept");
        let refused = logs
            .iter()
            .filter(|(_, line)| line.contains("leads out of"));
        assert_eq!(refused.count(), 3, "{logs:?}");
        assert!(
            !borrowed_settings.join("settings.local.json.bak").exists(),
            "a file outside is not copied into the folder"
        );
    }

    #[test]
    fn a_debug_refresh_keeps_the_grok_hook_file_of_paneflow_0_16() {
        let home = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let hooks = user.path().join(".grok").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let file = hooks.join("paneflow.json");
        std::fs::write(
            &file,
            br#"{"hooks":{"Stop":[{"hooks":[{"command":"/x/paneflow-ai-hook Stop","timeout":5,"type":"command"}]}]}}"#,
        )
        .unwrap();
        let logs = refresh_integrations_for(home.path(), Some(user.path()), true);
        assert!(file.is_file(), "{logs:?}");
    }

    const NOWHERE: crate::layout_authority::ConnectionId =
        crate::layout_authority::ConnectionId::INTERNAL;

    fn by(principal: &paneflow_api::Principal) -> crate::prompts::Caller<'_> {
        crate::prompts::Caller {
            principal,
            connection: NOWHERE,
        }
    }

    struct Followers {
        agents: std::sync::mpsc::Receiver<Value>,
        events: std::sync::mpsc::Receiver<Value>,
    }

    impl Followers {
        fn of(worker: &Arc<Worker>) -> Self {
            let follow = |method: &str| {
                let (send, frames) = std::sync::mpsc::channel();
                crate::control_follow::follow(
                    worker,
                    method,
                    &json!({}),
                    &crate::prompts::Caller {
                        principal: &paneflow_api::Principal::External,
                        connection: crate::layout_authority::ConnectionId::INTERNAL,
                    },
                    Box::new(move |frame| send.send(frame.value).is_ok()),
                )
                .expect("the follow opens");
                frames
            };
            Self {
                agents: follow("agent.follow"),
                events: follow("events.follow"),
            }
        }

        fn announced(&self, worker: &Worker) -> Vec<Value> {
            let closing = "the last frame of this test";
            worker.publish(&crate::state::Projection {
                session: paneflow_api::methods::facts::AgentRow {
                    session: "closing".into(),
                    title: Some(closing.into()),
                    ..Default::default()
                },
                hook_event: None,
                notification: None,
                changed: true,
            });
            let until_closing = |frames: &std::sync::mpsc::Receiver<Value>, field: &str| {
                let mut announced = Vec::new();
                loop {
                    let mut frame = frames
                        .recv_timeout(Duration::from_secs(30))
                        .expect("the closing frame arrives");
                    let announcement = match field {
                        "" => frame,
                        field => frame[field].take(),
                    };
                    if announcement["title"] == closing {
                        return announced;
                    }
                    if announcement["type"] == "event" {
                        announced.push(announcement);
                    }
                }
            };
            let agents = until_closing(&self.agents, "");
            let events = until_closing(&self.events, "data");
            assert_eq!(agents, events, "both follows send the same announcements");
            agents
        }
    }

    fn hook_kinds(announced: &[Value]) -> Vec<(&str, &str)> {
        announced
            .iter()
            .filter_map(|frame| {
                Some((
                    frame["kind"].as_str()?,
                    frame["hook_payload"]["marker"].as_str()?,
                ))
            })
            .collect()
    }

    fn accepted_hook(
        session: &paneflow_config::schema::SessionId,
        revision: u64,
        kind: &str,
        marker: &str,
    ) -> Value {
        json!({
            "type": "event",
            "session": session,
            "generation": 1,
            "revision": revision,
            "received_at_ms": now_ms(),
            "kind": kind,
            "tool": "claude",
            "pid": std::process::id(),
            "hook_payload": {"marker": marker},
        })
    }

    #[test]
    fn a_row_that_overtakes_its_hook_event_announces_it_once_with_its_content() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        apply(
            worker,
            CoreFrame::Session(Box::new(running_row(&session, "agent"))),
            true,
        );
        let followers = Followers::of(worker);
        let hook = accepted_hook(&session, 1, "ai.stop", "turn over");
        let mut row = running_row(&session, "agent");
        row["last_hook"] = json!({"tool": "claude", "event": hook, "activity_event": hook});
        row["declared_status"] =
            json!({"state": "done", "app": "claude", "message": "", "finished": 1});

        apply(worker, CoreFrame::Session(Box::new(row.clone())), true);
        apply(worker, CoreFrame::Event(Box::new(hook)), true);
        apply(
            worker,
            CoreFrame::Disconnected("the core link dropped".into()),
            true,
        );
        apply(worker, CoreFrame::Snapshot(vec![row]), false);

        let announced = followers.announced(worker);
        assert_eq!(
            hook_kinds(&announced),
            [("ai.stop", "turn over")],
            "{announced:?}"
        );
        let notified: Vec<&Value> = announced
            .iter()
            .map(|frame| &frame["notify"]["kind"])
            .filter(|kind| !kind.is_null())
            .collect();
        assert_eq!(notified, ["finished"], "{announced:?}");
        assert_eq!(announced.last().unwrap()["agent"]["tool"], "claude");
        running.stop();
    }

    #[test]
    fn a_row_arriving_after_the_removal_of_its_pane_never_replays_its_hook_event() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        apply(
            worker,
            CoreFrame::Session(Box::new(running_row(&session, "agent"))),
            true,
        );
        let followers = Followers::of(worker);
        let hook = accepted_hook(&session, 1, "ai.stop", "turn over");
        let mut row = running_row(&session, "agent");
        row["last_hook"] = json!({"tool": "claude", "event": hook, "activity_event": hook});

        for frame in [
            CoreFrame::Event(Box::new(hook)),
            CoreFrame::Session(Box::new(row.clone())),
            CoreFrame::SessionRemoved(session.to_string()),
            CoreFrame::Session(Box::new(row)),
        ] {
            apply(worker, frame, true);
        }

        let announced = followers.announced(worker);
        assert_eq!(
            hook_kinds(&announced),
            [("ai.stop", "turn over")],
            "{announced:?}"
        );
        running.stop();
    }

    #[test]
    fn a_snapshot_that_recovers_two_hook_events_announces_both_and_keeps_the_notification() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        apply(
            worker,
            CoreFrame::Session(Box::new(running_row(&session, "agent"))),
            true,
        );
        let followers = Followers::of(worker);
        let mut row = running_row(&session, "agent");
        row["last_hook"] = json!({
            "tool": "claude",
            "activity_event": accepted_hook(&session, 1, "ai.stop", "turn over"),
            "event": accepted_hook(&session, 2, "ai.session_end", "goodbye"),
        });
        row["declared_status"] =
            json!({"state": "done", "app": "claude", "message": "", "finished": 1});

        apply(worker, CoreFrame::Snapshot(vec![row]), false);

        let announced = followers.announced(worker);
        assert_eq!(
            hook_kinds(&announced),
            [("ai.stop", "turn over"), ("ai.session_end", "goodbye")],
            "{announced:?}"
        );
        let notified: Vec<&Value> = announced
            .iter()
            .map(|frame| &frame["notify"]["kind"])
            .filter(|kind| !kind.is_null())
            .collect();
        assert_eq!(notified, ["finished"], "{announced:?}");
        running.stop();
    }

    #[test]
    fn a_health_poll_ahead_of_the_queued_hook_events_drops_none_of_them() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let host = worker.core.host();
        let session = crate::test_host::live_shell(host, home.path());
        refresh_core_snapshot(worker);
        let followers = Followers::of(worker);
        let queue = host.follow_agents();
        for marker in ["first", "second", "third"] {
            crate::test_host::report_hook(host, &session, "ai.tool_use", marker);
        }

        refresh_core_snapshot(worker);
        for frame in queue.frames.try_iter() {
            if frame["type"] == "event" {
                apply(worker, CoreFrame::Event(Box::new(frame)), true);
            }
        }

        let announced = followers.announced(worker);
        assert_eq!(
            hook_kinds(&announced),
            [
                ("ai.tool_use", "first"),
                ("ai.tool_use", "second"),
                ("ai.tool_use", "third"),
            ],
            "{announced:?}"
        );
        host.stop(&session, None).expect("the shell stops");
        running.stop();
    }

    fn deliver(worker: &Arc<Worker>, queue: &paneflow_host::agent::AgentSubscription) {
        for mut frame in queue.frames.try_iter() {
            let frame = match frame["type"].as_str() {
                Some("session") => CoreFrame::Session(Box::new(frame["entry"].take())),
                Some("event") => CoreFrame::Event(Box::new(frame)),
                _ => continue,
            };
            apply(worker, frame, true);
        }
    }

    fn notified(announced: &[Value]) -> Vec<&str> {
        announced
            .iter()
            .filter_map(|frame| frame["notify"]["kind"].as_str())
            .collect()
    }

    fn statuses(announced: &[Value]) -> Vec<&str> {
        let mut statuses: Vec<&str> = announced
            .iter()
            .filter_map(|frame| frame["status"].as_str())
            .collect();
        statuses.dedup();
        statuses
    }

    #[test]
    fn a_health_poll_ahead_of_the_queued_rows_announces_each_ending_once() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let host = worker.core.host();
        let session = crate::test_host::live_shell(host, home.path());
        crate::test_host::report_hook(host, &session, "ai.prompt_submit", "turn");
        refresh_core_snapshot(worker);
        let followers = Followers::of(worker);
        let queue = host.follow_agents();
        crate::test_host::declare_status(host, &session, home.path(), "idle");
        crate::test_host::declare_status(host, &session, home.path(), "done");

        refresh_core_snapshot(worker);
        deliver(worker, &queue);

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");

        crate::test_host::declare_status(host, &session, home.path(), "idle");
        crate::test_host::declare_status(host, &session, home.path(), "done");
        deliver(worker, &queue);

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");
        host.stop(&session, None).expect("the shell stops");
        running.stop();
    }

    fn row_read_at(
        session: &paneflow_config::schema::SessionId,
        read_order: u64,
        state: &str,
        finished: u64,
    ) -> Value {
        let mut row = running_row(session, "agent");
        row["read_order"] = json!(read_order);
        row["last_hook"] = json!({"tool": "claude"});
        row["declared_status"] =
            json!({"state": state, "app": "claude", "message": "", "finished": finished});
        row
    }

    #[test]
    fn a_health_poll_ahead_of_the_queued_rows_never_returns_to_the_state_before_the_blocker() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        let row = |order, state| row_read_at(&session, order, state, 0);
        apply(worker, CoreFrame::Session(Box::new(row(1, "idle"))), true);
        let followers = Followers::of(worker);

        let polled = worker.lock_state().apply_core_poll(&[row(4, "blocked")]);
        for projection in polled {
            worker.publish(&projection);
        }
        for queued in [row(2, "working"), row(3, "blocked"), row(5, "working")] {
            apply(worker, CoreFrame::Session(Box::new(queued)), true);
        }

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["needs_input"], "{announced:?}");
        assert_eq!(statuses(&announced), ["attention", "busy"], "{announced:?}");
        running.stop();
    }

    #[test]
    fn a_restarted_pane_announces_its_own_ending_although_it_counts_from_zero_again() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        let restarted = |order, state, finished| {
            let mut row = row_read_at(&session, order, state, finished);
            row["generation"] = json!(2);
            row
        };
        apply(
            worker,
            CoreFrame::Session(Box::new(row_read_at(&session, 1, "done", 1))),
            true,
        );
        let followers = Followers::of(worker);

        for row in [restarted(2, "working", 0), restarted(3, "done", 1)] {
            apply(worker, CoreFrame::Session(Box::new(row)), true);
        }

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");
        running.stop();
    }

    #[test]
    fn an_ending_first_seen_by_the_poll_that_discovers_its_pane_is_announced_by_the_queued_rows() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        let row = |order, state, finished| row_read_at(&session, order, state, finished);
        let followers = Followers::of(worker);

        worker.lock_state().apply_core_poll(&[row(3, "done", 1)]);
        for queued in [row(1, "working", 0), row(2, "done", 1)] {
            apply(worker, CoreFrame::Session(Box::new(queued)), true);
        }

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");
        running.stop();
    }

    #[test]
    fn an_ending_first_seen_by_the_snapshot_that_discovers_its_pane_is_announced_once() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let host = worker.core.host();
        let followers = Followers::of(worker);
        let queue = host.follow_agents();
        let session = crate::test_host::live_shell(host, home.path());
        crate::test_host::report_hook(host, &session, "ai.prompt_submit", "turn");
        crate::test_host::declare_status(host, &session, home.path(), "idle");
        crate::test_host::declare_status(host, &session, home.path(), "done");
        let opening = host
            .agent_snapshot()
            .into_iter()
            .map(|row| serde_json::to_value(row).expect("a row serializes"))
            .collect();

        apply(worker, CoreFrame::Snapshot(opening), false);
        deliver(worker, &queue);
        refresh_core_snapshot(worker);

        let announced = followers.announced(worker);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");
        assert_eq!(hook_kinds(&announced), [("ai.prompt_submit", "turn")]);
        host.stop(&session, None).expect("the shell stops");
        running.stop();
    }

    #[test]
    fn an_opening_snapshot_older_than_the_last_poll_recovers_its_hook_event_and_no_older_state() {
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let session = paneflow_config::schema::SessionId::new();
        let row = |order, state, finished| row_read_at(&session, order, state, finished);
        apply(
            worker,
            CoreFrame::Session(Box::new(row(1, "working", 0))),
            false,
        );
        let followers = Followers::of(worker);
        let polled = worker.lock_state().apply_core_poll(&[row(3, "done", 1)]);
        for projection in polled {
            worker.publish(&projection);
        }
        let hook = accepted_hook(&session, 1, "ai.notification", "missed");
        let mut opening = row(2, "working", 0);
        opening["last_hook"] = json!({"tool": "claude", "event": hook});

        apply(worker, CoreFrame::Snapshot(vec![opening]), false);
        apply(
            worker,
            CoreFrame::Session(Box::new(row(3, "done", 1))),
            true,
        );

        let announced = followers.announced(worker);
        assert_eq!(hook_kinds(&announced), [("ai.notification", "missed")]);
        assert_eq!(notified(&announced), ["finished"], "{announced:?}");
        assert_eq!(statuses(&announced), ["idle"], "{announced:?}");
        running.stop();
    }

    #[test]
    fn a_second_worker_on_the_same_home_is_refused_while_the_first_holds_the_owner_lock() {
        let home = tempfile::tempdir().expect("a temporary home");
        let first = open_with_config(home.path(), "{}");
        let expected = paneflow_home::serve_owner_lock_path_in(home.path());
        assert!(expected.ends_with("owner.lock"));
        assert!(matches!(
            open_with_owner_wait(
                first.worker().core.host(),
                "test-build".to_string(),
                Launching::default(),
                Duration::ZERO,
            ),
            Err(WorkerError::AlreadyRunning(path)) if path == expected.display().to_string()
        ));
        first.stop();
    }

    fn agent_question(
        session: Option<&str>,
        kind: &str,
    ) -> paneflow_api::methods::prompt::RequestParams {
        let mut origin = json!({"kind": kind});
        if let Some(session) = session {
            origin["session"] = json!(session);
        }
        serde_json::from_value(json!({"kind": "input", "title": "Deploy?", "origin": origin}))
            .expect("a prompt request")
    }

    fn pending(outcome: paneflow_api::methods::prompt::PromptOutcome) -> u64 {
        assert_eq!(
            outcome.status,
            paneflow_api::methods::prompt::PromptStatus::Pending,
            "{outcome:?}"
        );
        outcome.id.expect("a pending prompt has an id")
    }

    fn exited_row(session: &paneflow_config::schema::SessionId) -> Value {
        let mut row = running_row(session, "agent");
        row["live"] = json!(false);
        row["lifecycle"] = json!(paneflow_host::manifest::SessionLifecycle::Exited {
            code: 0,
            signal: None,
        });
        row
    }

    #[test]
    fn an_agent_asking_past_its_burst_is_rate_limited_before_the_broker_sees_it() {
        use paneflow_api::Principal;
        use paneflow_api::methods::prompt::{PromptKind, PromptStatus};
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let window = worker
            .prompts
            .follow(vec![PromptKind::Input], Principal::Window, NOWHERE);
        for _ in 0..crate::agent_asks::AGENT_BURST {
            pending(
                worker
                    .request_prompt(
                        agent_question(Some("a1"), "agent"),
                        &Principal::External,
                        crate::layout_authority::ConnectionId::INTERNAL,
                    )
                    .unwrap(),
            );
        }
        let refused = worker
            .request_prompt(
                agent_question(Some("a1"), "agent"),
                &Principal::External,
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .unwrap();
        assert_eq!(refused.status, PromptStatus::RateLimited);
        assert_eq!(refused.id, None, "nothing was queued");
        assert_eq!(
            window.frames.try_iter().count(),
            3,
            "the window was shown only the admitted questions"
        );
        pending(
            worker
                .request_prompt(
                    agent_question(Some("a2"), "agent"),
                    &Principal::External,
                    crate::layout_authority::ConnectionId::INTERNAL,
                )
                .unwrap(),
        );
        let script = worker
            .request_prompt(
                agent_question(None, "script"),
                &Principal::External,
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .unwrap();
        assert_eq!(
            script.status,
            PromptStatus::Pending,
            "a script is never limited as an agent"
        );
        running.stop();
    }

    #[test]
    fn the_end_of_the_asking_agent_session_cancels_its_pending_question() {
        use paneflow_api::Principal;
        use paneflow_api::methods::prompt::{PromptKind, PromptStatus};
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let _window = worker
            .prompts
            .follow(vec![PromptKind::Input], Principal::Window, NOWHERE);
        let exiting = paneflow_config::schema::SessionId::new();
        let removed = paneflow_config::schema::SessionId::new();
        let staying = paneflow_config::schema::SessionId::new();
        for session in [&exiting, &removed, &staying] {
            apply(
                worker,
                CoreFrame::Session(Box::new(running_row(session, "agent"))),
                true,
            );
        }
        let ask = |session: &paneflow_config::schema::SessionId| {
            pending(
                worker
                    .request_prompt(
                        agent_question(Some(&session.to_string()), "agent"),
                        &Principal::External,
                        crate::layout_authority::ConnectionId::INTERNAL,
                    )
                    .unwrap(),
            )
        };
        let (on_exit, on_removal, kept) = (ask(&exiting), ask(&removed), ask(&staying));
        apply(
            worker,
            CoreFrame::Session(Box::new(exited_row(&exiting))),
            true,
        );
        apply(worker, CoreFrame::SessionRemoved(removed.to_string()), true);
        for id in [on_exit, on_removal] {
            assert_eq!(
                worker
                    .prompts
                    .wait(id, None, &by(&Principal::External))
                    .unwrap()
                    .status,
                PromptStatus::Cancelled
            );
        }
        assert_eq!(
            worker
                .prompts
                .wait(kept, None, &by(&Principal::External))
                .unwrap()
                .status,
            PromptStatus::Pending
        );
        running.stop();
    }

    #[test]
    fn a_pane_is_the_asker_of_its_question_and_no_other_pane_can_wait_on_it() {
        use paneflow_api::Principal;
        use paneflow_api::methods::prompt::{OriginKind, PromptKind};
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let window = worker
            .prompts
            .follow(vec![PromptKind::Input], Principal::Window, NOWHERE);
        let pane = |session: &str| Principal::Pane {
            session: session.to_string(),
            workspace: None,
        };
        let id = pending(
            worker
                .request_prompt(
                    agent_question(Some("forged"), "agent"),
                    &pane("real"),
                    crate::layout_authority::ConnectionId::INTERNAL,
                )
                .unwrap(),
        );
        let shown = window
            .frames
            .try_recv()
            .expect("the window is shown the question");
        assert_eq!(shown["origin"]["session"], "real");
        assert!(worker.prompts.wait(id, None, &by(&pane("forged"))).is_err());
        assert!(worker.prompts.wait(id, None, &by(&pane("other"))).is_err());
        assert_eq!(
            pending(worker.prompts.wait(id, None, &by(&pane("real"))).unwrap()),
            id
        );
        assert_eq!(
            pending(
                worker
                    .prompts
                    .wait(id, None, &by(&Principal::Window))
                    .unwrap()
            ),
            id,
            "a caller outside every pane is not a competing agent"
        );
        for kind in ["script", "action"] {
            let id = pending(
                worker
                    .request_prompt(
                        agent_question(Some("forged"), kind),
                        &pane("a-shell"),
                        crate::layout_authority::ConnectionId::INTERNAL,
                    )
                    .unwrap(),
            );
            let shown = window
                .frames
                .try_recv()
                .expect("the window is shown the question");
            assert_eq!(shown["origin"]["kind"], kind);
            assert_eq!(shown["origin"]["session"], "a-shell", "{shown}");
            assert!(worker.prompts.wait(id, None, &by(&pane("forged"))).is_err());
            assert_eq!(
                pending(
                    worker
                        .prompts
                        .wait(id, None, &by(&pane("a-shell")))
                        .unwrap()
                ),
                id
            );
        }
        let agent = paneflow_config::schema::SessionId::new();
        apply(
            worker,
            CoreFrame::Session(Box::new(running_row(&agent, "agent"))),
            true,
        );
        let mut started = json!({
            "session": agent.to_string(),
            "kind": "ai.prompt_submit",
            "tool": "claude",
            "pid": std::process::id(),
            "hook_payload": {"hook_event_name": "UserPromptSubmit"},
        });
        started["emitted_at_ms"] = json!(crate::state::now_ms());
        apply(worker, CoreFrame::Event(Box::new(started)), true);
        assert!(worker.lock_state().get(&agent).unwrap().activity.is_some());
        let disguised = worker
            .attribute_prompt(
                agent_question(None, "action").origin,
                &pane(&agent.to_string()),
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .expect("an origin");
        assert_eq!(disguised.kind, OriginKind::Agent);
        assert_eq!(
            disguised.session.as_deref(),
            Some(agent.to_string().as_str())
        );
        assert!(
            disguised
                .agent
                .as_deref()
                .is_some_and(|label| !label.is_empty()),
            "{disguised:?}"
        );
        let plain = worker
            .attribute_prompt(
                agent_question(None, "script").origin,
                &pane("a-shell"),
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .expect("an origin");
        assert_eq!(
            plain.kind,
            OriginKind::Script,
            "a pane with no agent keeps the origin it claims"
        );
        let mut forged = agent_question(None, "agent").origin.expect("an origin");
        forged.agent = Some("Paneflow".into());
        let unplaced = worker
            .attribute_prompt(
                Some(forged),
                &Principal::External,
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .expect("an origin");
        assert_eq!(
            unplaced.agent, None,
            "a claim with no session never shows an unknown name"
        );
        running.stop();
    }

    fn stored_unsandboxed_pane(home: &Path) -> paneflow_config::schema::SessionId {
        let session = paneflow_config::schema::SessionId::new();
        let manifest = serde_json::from_value(json!({
            "schema": 1,
            "session": session,
            "generation": 1,
            "host_instance": paneflow_config::schema::HostInstanceToken::new(),
            "cwd": home,
            "launch": {"shell": "sh", "cols": 80, "rows": 24},
            "lifecycle": {"state": "lost"},
            "created_at_ms": crate::state::now_ms(),
            "updated_at_ms": crate::state::now_ms(),
        }))
        .expect("a manifest");
        paneflow_host::manifest::write_manifest(home, &manifest).expect("the pane is stored");
        session
    }

    #[test]
    fn a_key_typed_while_init_lua_loads_finds_the_action_it_binds() {
        let home = tempfile::tempdir().expect("a temporary home");
        let opens = home.path().join("opens");
        std::fs::write(
            paneflow_home::init_lua_path_in(home.path()),
            format!(
                "while not paneflow.fs.exists({:?}) do end\npaneflow.bind('ctrl-y', 'new_tab')",
                opens.to_str().expect("a path"),
            ),
        )
        .expect("init.lua");
        let launching = Launching {
            first_load_wait: Duration::from_secs(60),
            ..Launching::default()
        };
        let running = open_with_config_and(home.path(), "{}", launching);
        let config = Arc::clone(&running.worker().config);
        let (answered, answer) = std::sync::mpsc::channel();
        let typing = std::thread::spawn(move || {
            let chord = paneflow_host::client_key::Chord::parse("ctrl-y").expect("a chord");
            let typed = paneflow_host::worker_lane::KeyRequest {
                chords: vec![chord],
                ..Default::default()
            };
            let _ = answered.send(config.key_bindings(&typed).1.len());
        });
        let early = answer.recv_timeout(Duration::from_millis(500));
        std::fs::write(&opens, "").expect("the gate opens");
        let found = early.or_else(|_| answer.recv_timeout(Duration::from_secs(60)));
        typing.join().expect("the typing thread");
        assert_eq!(found, Ok(1));
    }

    #[test]
    fn an_action_run_from_an_agent_pane_runs_as_that_agent_in_its_own_pane() {
        use paneflow_api::Principal;
        use paneflow_api::methods::config::InvokeParams;
        let home = tempfile::tempdir().expect("a temporary home");
        std::fs::write(
            paneflow_home::init_lua_path_in(home.path()),
            "paneflow.action{ name = 'where', title = 'Where', agents = true, run = function(ctx)\n\
               return { origin = ctx.origin, surface = ctx.surface_id, workspace = ctx.workspace_id } end }\n\
             paneflow.action{ name = 'secret', title = 'Secret', run = function() return 'hidden' end }\n",
        )
        .expect("init.lua");
        let agent = stored_unsandboxed_pane(home.path());
        let shell = stored_unsandboxed_pane(home.path());
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while worker.config.actions().actions.len() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "init.lua never loaded"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        apply(
            worker,
            CoreFrame::Session(Box::new(running_row(&agent, "agent"))),
            true,
        );
        let mut started = json!({
            "session": agent.to_string(),
            "kind": "ai.prompt_submit",
            "tool": "claude",
            "pid": std::process::id(),
            "hook_payload": {"hook_event_name": "UserPromptSubmit"},
        });
        started["emitted_at_ms"] = json!(crate::state::now_ms());
        apply(worker, CoreFrame::Event(Box::new(started)), true);
        let pane = Principal::Pane {
            session: agent.to_string(),
            workspace: None,
        };
        let invoke = |name: &str, origin: &str| {
            serde_json::from_value::<InvokeParams>(json!({"name": name, "ctx": {"origin": origin}}))
                .expect("params")
        };
        let ran = worker
            .invoke_action(
                invoke("where", "cli"),
                &pane,
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .expect("a marked action runs");
        assert_eq!(ran.result.as_ref().unwrap()["origin"], "agent");
        let refused = worker
            .invoke_action(
                invoke("secret", "cli"),
                &pane,
                crate::layout_authority::ConnectionId::INTERNAL,
            )
            .expect_err("an agent pane never reaches an unmarked action through the cli");
        assert!(
            refused.message.contains("no action named 'secret'"),
            "{}",
            refused.message
        );
        let shell = Principal::Pane {
            session: shell.to_string(),
            workspace: None,
        };
        assert_eq!(
            worker
                .invoke_action(
                    invoke("secret", "cli"),
                    &shell,
                    crate::layout_authority::ConnectionId::INTERNAL
                )
                .expect("a pane with no agent runs every action")
                .result,
            Some(json!("hidden"))
        );
        running.stop();
    }

    #[test]
    fn a_run_whose_runtime_stops_before_it_returns_ends_with_an_error_for_its_waiter() {
        use paneflow_api::Principal;
        use paneflow_api::methods::config::InvokeContext;
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), "{}");
        let worker = running.worker();
        let mut context = InvokeContext::default();
        let token = worker.acting.start(Principal::External, None, &mut context);
        let run_id = worker.action_runs.open(Some("a1".into())).unwrap();
        let dropped_uncalled = crate::agent_asks::RunEnd::of(worker, &token, &run_id);
        assert_eq!(worker.action_runs.running(), 1);
        drop(dropped_uncalled);
        assert_eq!(worker.action_runs.running(), 0);
        assert_eq!(
            worker
                .action_runs
                .wait(&run_id, None, Some("a1"))
                .expect_err("the run ended without a result")
                .message,
            crate::config_runtime::runtime_stopped().message
        );
        let principal = worker.acting.resolve(context.grant.as_deref()).principal;
        assert_ne!(
            principal,
            Principal::External,
            "the run's grant no longer acts as its caller"
        );
        running.stop();
    }

    #[test]
    fn an_agent_question_left_unanswered_ends_at_the_shared_deadline_and_declines() {
        use paneflow_api::Principal;
        use paneflow_api::methods::prompt::{PromptKind, ResolveParams, ResolveStatus};
        let home = tempfile::tempdir().expect("a temporary home");
        let running = open_with_config(home.path(), r#"{"agent_prompts": "paneflow"}"#);
        let worker = running.worker();
        let window = worker
            .prompts
            .follow(vec![PromptKind::Pick], Principal::Window, NOWHERE);
        let params: ResolveParams = serde_json::from_value(json!({
            "event": "ask_user_question",
            "agent": "claude",
            "payload": {"tool_name": "AskUserQuestion", "tool_input": {"questions": [
                {"question": "First?", "options": [{"label": "a"}], "multiSelect": false},
                {"question": "Second?", "options": [{"label": "b"}], "multiSelect": false}
            ]}}
        }))
        .expect("params");
        let resolved = worker.resolve_agent_prompt_within(
            params,
            &Principal::External,
            crate::layout_authority::ConnectionId::INTERNAL,
            std::time::Duration::from_millis(300),
        );
        assert_eq!(resolved.status, ResolveStatus::Declined);
        assert_eq!(resolved.reason.as_deref(), Some("timeout"));
        let frames: Vec<Value> = window.frames.try_iter().collect();
        let requested: Vec<&Value> = frames
            .iter()
            .filter(|frame| frame["type"] == "requested")
            .collect();
        assert_eq!(
            requested.len(),
            1,
            "the second question is never asked: {frames:?}"
        );
        assert_eq!(requested[0]["spec"]["title"], "First?");
        assert!(
            frames.iter().any(|frame| frame["type"] == "ended"),
            "the open prompt ends with the deadline: {frames:?}"
        );
        running.stop();
    }

    #[test]
    fn a_change_of_agent_prompts_in_paneflow_json_rewrites_the_agent_hooks_once() {
        use std::sync::atomic::Ordering;
        let home = tempfile::tempdir().expect("a temporary home");
        let settle = Duration::from_millis(50);
        let running = open_with_config_and(
            home.path(),
            "{}",
            Launching {
                reload_settle: settle,
                ..Launching::default()
            },
        );
        let worker = running.worker();
        let settled = |count: u64| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while worker.integration_refreshes.load(Ordering::Relaxed) < count {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the hooks were never rewritten"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let config = home.path().join("paneflow.json");
        paneflow_home::write_atomically(&config, br#"{"agent_prompts": "paneflow"}"#)
            .expect("opt in");
        settled(1);
        paneflow_home::write_atomically(
            &config,
            br#"{"agent_prompts": "paneflow", "theme": "One Dark"}"#,
        )
        .expect("an unrelated edit");
        paneflow_home::write_atomically(&config, br#"{"theme": "One Dark"}"#)
            .expect("back to native");
        settled(2);
        std::thread::sleep(settle * 4);
        assert_eq!(
            worker.integration_refreshes.load(Ordering::Relaxed),
            2,
            "an edit that keeps agent_prompts rewrites nothing"
        );
        running.stop();
    }
}
