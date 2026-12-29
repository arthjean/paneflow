mod shortcuts;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use paneflow_api::methods::config::{
    ActionList, ActionSummary, BindingTarget, ClientBinding, ClientKeymap, ClientKeymapParams,
    ConfigProblem, ConfigReloaded, ConfigStatus, InvokeParams, Invoked, KeyBindingRow, Keymap,
    KeymapConfig, Severity,
};
use paneflow_api::methods::events::{EventData, EventIds, KeymapChange};
use paneflow_script::action_lifetime::ActionLifetime;
use paneflow_script::config::KeyPress;
use paneflow_script::config::problem_from_message;
use paneflow_script::hosts::DeclaredHosts;
use paneflow_script::settings::{declared_at, open_handlers, resume_rules};
use paneflow_script::{
    ActionFailure, Interrupter, Level, LoadReport, Mailbox, Options, Runtime, Sink, Stats,
};
use serde_json::{Value, json};

use crate::client_scripts::{ClientScripts, Script};
use crate::layout_authority::ConnectionId;
use crate::registry::ServeError;
use crate::server::Worker;
pub(crate) use shortcuts::Shortcuts;
use shortcuts::{Sources, listed_actions};

pub const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
pub const ERR_ACTION_FAILED: i64 = -32050;
pub const ERR_ACTION_TIMEOUT: i64 = -32051;
const LOAD_POLL: Duration = Duration::from_millis(200);
pub const FIRST_LOAD_WAIT: Duration = Duration::from_secs(3);
const BELIEVED_GONE_AFTER: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(50);

struct LogSink;

impl Sink for LogSink {
    fn log(&self, level: Level, message: &str) {
        match level {
            Level::Debug => log::debug!("init.lua: {message}"),
            Level::Info => log::info!("init.lua: {message}"),
            Level::Warn => log::warn!("init.lua: {message}"),
            Level::Error => log::error!("init.lua: {message}"),
        }
    }

    fn report(&self, message: &str) {
        log::warn!("init.lua: {message}");
    }
}

struct Generation {
    mailbox: Mailbox,
    interrupter: Interrupter,
    stats: Arc<Stats>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Active {
    generation: Option<Generation>,
    retiring: Vec<JoinHandle<()>>,
    status: ConfigStatus,
    actions: Vec<ActionSummary>,
    keymap: Keymap,
    shortcuts: Shortcuts,
    open_handlers: serde_json::Map<String, Value>,
    required: Vec<PathBuf>,
    loaded: bool,
    loaded_contents: HashMap<PathBuf, Option<u64>>,
    reads: u64,
    hash: String,
}

impl Active {
    fn rebuild(&mut self, worker: &Worker, settings: HashMap<String, String>) {
        let revision = self.shortcuts.revision + 1;
        let built = Shortcuts::build(
            revision,
            &Sources {
                lua: &self.keymap,
                actions: &self.actions,
                settings: &settings,
            },
        );
        let before = std::mem::replace(&mut self.shortcuts, built);
        self.shortcuts.report(worker, &before);
        worker.events.append(
            EventIds::default(),
            &EventData::KeymapChanged(KeymapChange {
                revision,
                generation: self.reads,
                hash: self.hash.clone(),
            }),
        );
    }
}

pub struct ConfigRuntime {
    path: PathBuf,
    home: PathBuf,
    active: Mutex<Active>,
    reloading: Mutex<()>,
    stopping: Arc<AtomicBool>,
    watcher: Mutex<Option<JoinHandle<()>>>,
    signals: Mutex<Option<std::sync::mpsc::Sender<Signal>>>,
    reload_settle: Duration,
    memory_limit: usize,
    pub scripts: ClientScripts,
    laid_out: Mutex<LaidOut>,
    first_load_wait: Duration,
    first_load_awaited_until: Mutex<Option<Instant>>,
    first_load_ended: Condvar,
}

thread_local! {
    static CALLS_OF_INIT_LUA: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct CallOfInitLua;

impl CallOfInitLua {
    pub(crate) fn on_this_thread() -> Self {
        CALLS_OF_INIT_LUA.set(CALLS_OF_INIT_LUA.get() + 1);
        Self
    }
}

impl Drop for CallOfInitLua {
    fn drop(&mut self) {
        CALLS_OF_INIT_LUA.set(CALLS_OF_INIT_LUA.get() - 1);
    }
}

type LaidOut = HashMap<ConnectionId, ((u64, u64, u64), Arc<Shortcuts>)>;

struct Laid {
    shortcuts: Shortcuts,
    actions: Vec<ActionSummary>,
    config: (String, bool),
    reads: u64,
    hash: String,
}

enum Started {
    Serving {
        mailbox: Mailbox,
        interrupter: Interrupter,
        stats: Arc<Stats>,
    },
    Failed(String),
}

fn failed_report(message: String) -> LoadReport {
    LoadReport {
        ok: false,
        problems: vec![problem_from_message(Severity::Error, &message)],
        error: Some(message),
        ..LoadReport::default()
    }
}

pub fn check_settings(report: &mut LoadReport) {
    let Some(rules) = resume_rules(&report.settings) else {
        return;
    };
    for problem in paneflow_host::resume_rules::problems_in(&rules) {
        let Some(setting) = declared_at(&report.settings, &problem.path) else {
            continue;
        };
        report.problems.push(problem_from_message(
            Severity::Warning,
            &format!("{}: paneflow.set {problem}", setting.source),
        ));
    }
}

fn configuration_hash(home: &Path, required: &[PathBuf]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    let source = paneflow_home::init_lua_to_load(home).map(std::fs::read);
    let Ok(Ok(source)) = source else {
        return String::new();
    };
    hasher.update(source);
    for module in required {
        if let Ok(source) = std::fs::read(module) {
            hasher.update(source);
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn keymap_hash(keymap: &Keymap) -> String {
    use sha2::{Digest as _, Sha256};
    let written = serde_json::to_vec(keymap).unwrap_or_default();
    Sha256::digest(written)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn keymap_changed() -> ServeError {
    ServeError::invalid_params("the keymap changed before the action ran".to_string())
}

fn now_ms() -> u64 {
    crate::state::now_ms()
}

impl ConfigRuntime {
    pub(crate) fn file_open_handlers(&self) -> serde_json::Map<String, Value> {
        self.wait_for_the_first_load();
        self.lock().open_handlers.clone()
    }

    fn first_load_awaited_until(&self) -> MutexGuard<'_, Option<Instant>> {
        self.first_load_awaited_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn wait_for_the_first_load(&self) {
        if CALLS_OF_INIT_LUA.get() > 0 {
            return;
        }
        let until = self.first_load_awaited_until();
        let left = until.map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(Instant::now())
        });
        let _ended = self
            .first_load_ended
            .wait_timeout_while(until, left, |until| until.is_some());
    }

    fn end_the_first_load(&self) {
        *self.first_load_awaited_until() = None;
        self.first_load_ended.notify_all();
    }

    pub fn new(
        home: &Path,
        reload_settle: Duration,
        first_load_wait: Duration,
        memory_limit: usize,
    ) -> Self {
        let path = paneflow_home::init_lua_path_in(home);
        Self {
            active: Mutex::new(Active {
                shortcuts: Shortcuts::build(
                    1,
                    &Sources {
                        lua: &Keymap::default(),
                        actions: &[],
                        settings: &paneflow_config::loader::load_config_from_path(
                            &paneflow_home::config_path_in(home),
                        )
                        .shortcuts,
                    },
                ),
                status: ConfigStatus {
                    path: path.display().to_string(),
                    ok: true,
                    ..ConfigStatus::default()
                },
                ..Active::default()
            }),
            path,
            home: home.to_path_buf(),
            reloading: Mutex::new(()),
            stopping: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
            signals: Mutex::new(None),
            reload_settle,
            memory_limit,
            scripts: ClientScripts::default(),
            laid_out: Mutex::default(),
            first_load_wait,
            first_load_awaited_until: Mutex::default(),
            first_load_ended: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Active> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn status(&self) -> ConfigStatus {
        let active = self.lock();
        let mut status = active.status.clone();
        status.generation = active.reads;
        if let Some(generation) = &active.generation {
            status.handlers = generation.stats.handlers();
            status.timers = generation.stats.timers();
            status.handler_errors = generation.stats.handler_errors();
            status.timer_errors = generation.stats.timer_errors();
        }
        status.problems.extend(active.shortcuts.warnings().cloned());
        status
    }

    pub fn actions(&self) -> ActionList {
        ActionList {
            actions: self.lock().actions.clone(),
        }
    }

    fn laid(&self, params: &ClientKeymapParams, script: Option<&Script>) -> Result<Laid, String> {
        let active = self.lock();
        let revision = active.shortcuts.revision;
        let (lua, actions) = (active.keymap.clone(), active.actions.clone());
        let settings = active.shortcuts.settings.clone();
        let config = (active.status.path.clone(), active.status.found);
        let (reads, hash) = (active.reads, active.hash.clone());
        drop(active);
        let sources = Sources {
            lua: &lua,
            actions: &actions,
            settings: &settings,
        };
        let shortcuts = Shortcuts::for_client(
            revision,
            &sources,
            params,
            script.map(|script| &script.keymap),
        )?;
        Ok(Laid {
            shortcuts,
            actions,
            config,
            reads,
            hash,
        })
    }

    pub fn client_keymap(
        &self,
        worker: &Worker,
        params: &ClientKeymapParams,
        connection: ConnectionId,
    ) -> Result<ClientKeymap, ServeError> {
        let script = self.scripts.of(connection);
        let asks_for_its_own =
            params.actions.is_some() || params.defaults.is_some() || params.overrides.is_some();
        let laid = if asks_for_its_own || script.is_some() {
            let laid = self
                .laid(params, script.as_deref())
                .map_err(ServeError::invalid_params)?;
            self.scripts.keep_layers(worker, connection, params);
            laid
        } else {
            let active = self.lock();
            let listed = active.shortcuts.list();
            return Ok(ClientKeymap {
                actions: listed_actions(&active.actions, params.server_actions.unwrap_or_default()),
                config: Some(KeymapConfig {
                    path: active.status.path.clone(),
                    exists: active.status.found,
                    generation: active.reads,
                    instance_id: worker.events.epoch().to_owned(),
                    hash: active.hash.clone(),
                }),
                ..listed
            });
        };
        let (path, exists) = laid.config;
        Ok(ClientKeymap {
            actions: listed_actions(&laid.actions, params.server_actions.unwrap_or_default()),
            config: Some(KeymapConfig {
                path,
                exists,
                generation: laid.reads,
                instance_id: worker.events.epoch().to_owned(),
                hash: laid.hash,
            }),
            ..laid.shortcuts.list()
        })
    }

    pub(crate) fn shortcuts_with(
        &self,
        script: &Script,
        connection: ConnectionId,
    ) -> Arc<Shortcuts> {
        self.wait_for_the_first_load();
        let (layers_serial, layers) = self.scripts.layers_of(connection).unwrap_or_default();
        let key = (
            self.lock().shortcuts.revision,
            script.serial(),
            layers_serial,
        );
        if let Some((laid_for, laid)) = self.lock_laid().get(&connection)
            && *laid_for == key
        {
            return Arc::clone(laid);
        }
        let laid = self
            .laid(&layers, Some(script))
            .map(|laid| Arc::new(laid.shortcuts))
            .unwrap_or_default();
        let key = (laid.revision, key.1, key.2);
        let mut kept = self.lock_laid();
        kept.retain(|connection, _| self.scripts.of(*connection).is_some());
        kept.insert(connection, (key, Arc::clone(&laid)));
        laid
    }

    fn lock_laid(&self) -> MutexGuard<'_, LaidOut> {
        self.laid_out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn any_action(&self, name: &str) -> Option<(u64, KeyBindingRow)> {
        let active = self.lock();
        let target = if active.actions.iter().any(|action| action.name == name) {
            BindingTarget::Lua
        } else if paneflow_api::default_bindings::context_for(name).is_some() {
            BindingTarget::Builtin
        } else {
            return None;
        };
        Some((active.shortcuts.revision, shortcuts::unbound(name, target)))
    }

    pub fn window_shortcuts(&self) -> ClientKeymap {
        self.lock().shortcuts.list()
    }

    pub(crate) fn action_binding(
        &self,
        name: &str,
        key: Option<&str>,
        scripted: Option<&Shortcuts>,
    ) -> Option<(u64, KeyBindingRow)> {
        self.wait_for_the_first_load();
        let bound = match scripted {
            Some(shortcuts) => shortcuts
                .named(name, key)
                .map(|row| (shortcuts.revision, row)),
            None => {
                let active = self.lock();
                let row = active.shortcuts.named(name, key);
                row.map(|row| (active.shortcuts.revision, row))
            }
        };
        bound.or_else(|| key.is_none().then(|| self.any_action(name)).flatten())
    }

    pub fn key_bindings(
        &self,
        request: &paneflow_host::worker_lane::KeyRequest,
    ) -> (u64, Vec<ClientBinding>) {
        self.wait_for_the_first_load();
        let active = self.lock();
        (active.shortcuts.revision, active.shortcuts.lookup(request))
    }

    pub(crate) fn call_function(
        &self,
        index: usize,
        press: KeyPress,
        context: paneflow_api::methods::config::InvokeContext,
        revision: u64,
    ) -> Result<bool, ServeError> {
        let mailbox = {
            let active = self.lock();
            if active.shortcuts.revision != revision {
                return Err(keymap_changed());
            }
            active
                .generation
                .as_ref()
                .map(|generation| generation.mailbox.clone())
        }
        .ok_or_else(runtime_stopped)?;
        let (reply_tx, reply_rx) = channel();
        mailbox.call_function(
            index,
            press,
            context,
            Box::new(move |result| {
                let _ = reply_tx.send(result);
            }),
        );
        match reply_rx.recv() {
            Ok(Ok(taken)) => Ok(taken.is_some()),
            Ok(Err(failure)) => Err(action_error(failure)),
            Err(_) => Err(runtime_stopped()),
        }
    }

    fn update_settings(&self, worker: &Worker, settings: HashMap<String, String>) {
        let _serial = self
            .reloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut active = self.lock();
        if active.shortcuts.settings != settings {
            active.rebuild(worker, settings);
        }
    }

    pub fn keymap(&self) -> Keymap {
        self.lock().keymap.clone()
    }

    fn changed_since_load(&self, keys: &HashSet<PathBuf>) -> bool {
        let now: Vec<(&PathBuf, Option<u64>)> =
            keys.iter().map(|key| (key, content_hash(key))).collect();
        let active = self.lock();
        now.iter()
            .any(|(key, hash)| active.loaded_contents.get(*key) != Some(hash))
    }

    fn wait_while_it_is_empty(&self) {
        const WRITTEN_WITHIN: Duration = Duration::from_secs(2);
        let until = Instant::now() + WRITTEN_WITHIN;
        while std::fs::metadata(&self.path).is_ok_and(|file| file.len() == 0)
            && Instant::now() < until
            && !self.stopping.load(Ordering::Acquire)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn watched_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.path.clone()];
        for required in &self.lock().required {
            if !files.contains(required) {
                files.push(required.clone());
            }
        }
        files
    }

    fn start(&self, worker: &Arc<Worker>) -> (Option<Generation>, LoadReport) {
        let (started_tx, started_rx) = channel::<Started>();
        let (report_tx, report_rx) = channel::<LoadReport>();
        let path = self.path.clone();
        let name = path.strip_prefix(&self.home).map_or_else(
            |_| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            },
            |name| name.to_string_lossy().replace('\\', "/"),
        );
        let home = self.home.clone();
        let memory_limit = self.memory_limit;
        let backend = Arc::new(crate::script_backend::WorkerBackend::new(worker));
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-lua".into())
            .spawn(move || {
                let mut options = Options::new(Arc::new(LogSink));
                options.config_root = Some(home.clone());
                options.lua_dir = Some(paneflow_home::lua_dir_in(&home));
                options.serving = true;
                options.origin = "event".to_string();
                options.script_name = Some(name.clone());
                options.memory_limit = Some(memory_limit);
                let runtime = match Runtime::new(backend, options) {
                    Ok(runtime) => runtime,
                    Err(message) => {
                        let _ = started_tx.send(Started::Failed(message));
                        return;
                    }
                };
                let source = paneflow_home::init_lua_to_load(&home).and_then(|file| {
                    std::fs::read(file).map_err(|error| format!("{name}: {error}"))
                });
                let source = match source {
                    Ok(source) => source,
                    Err(message) => {
                        let _ = started_tx.send(Started::Failed(message));
                        return;
                    }
                };
                let chunk = match runtime.compile(&source, &format!("@{name}")) {
                    Ok(chunk) => chunk,
                    Err(message) => {
                        let _ = started_tx.send(Started::Failed(message));
                        return;
                    }
                };
                if let Err(message) = runtime.attach() {
                    let _ = started_tx.send(Started::Failed(message));
                    return;
                }
                let _ = started_tx.send(Started::Serving {
                    mailbox: runtime.mailbox(),
                    interrupter: runtime.interrupter(),
                    stats: runtime.stats(),
                });
                runtime.serve(chunk, move |report| {
                    let _ = report_tx.send(report);
                });
            });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(error) => {
                return (
                    None,
                    failed_report(format!("no thread could be started for init.lua: {error}")),
                );
            }
        };
        let started = self.wait(&started_rx, &thread);
        let (mailbox, interrupter, stats) = match started {
            Some(Started::Serving {
                mailbox,
                interrupter,
                stats,
            }) => (mailbox, interrupter, stats),
            Some(Started::Failed(message)) => {
                self.retire_thread(thread);
                return (None, failed_report(message));
            }
            None => {
                self.retire_thread(thread);
                return (
                    None,
                    failed_report("the init.lua runtime stopped before it loaded".to_string()),
                );
            }
        };
        let report = self.wait(&report_rx, &thread);
        let generation = Generation {
            mailbox,
            interrupter,
            stats,
            thread: Some(thread),
        };
        match report {
            Some(report) if report.ok => (Some(generation), report),
            Some(report) => {
                self.stop_generation(generation);
                (None, report)
            }
            None => {
                self.stop_generation(generation);
                (
                    None,
                    failed_report(if self.stopping.load(Ordering::Acquire) {
                        "the worker stopped while init.lua loaded".to_string()
                    } else {
                        "the init.lua runtime stopped before it loaded".to_string()
                    }),
                )
            }
        }
    }

    fn wait<T>(&self, receiver: &Receiver<T>, thread: &JoinHandle<()>) -> Option<T> {
        loop {
            match receiver.recv_timeout(LOAD_POLL) {
                Ok(value) => return Some(value),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {
                    if thread.is_finished() {
                        return receiver.try_recv().ok();
                    }
                    if self.stopping.load(Ordering::Acquire) {
                        return None;
                    }
                }
            }
        }
    }

    fn retire_thread(&self, thread: JoinHandle<()>) {
        self.lock().retiring.push(thread);
    }

    fn stop_generation(&self, mut generation: Generation) {
        generation.interrupter.interrupt();
        if let Some(thread) = generation.thread.take() {
            self.retire_thread(thread);
        }
    }

    pub fn reload(&self, worker: &Arc<Worker>) -> ConfigStatus {
        self.load(worker, self.path.exists())
    }

    fn load(&self, worker: &Arc<Worker>, is_there: bool) -> ConfigStatus {
        let _serial = self
            .reloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.stopping.load(Ordering::Acquire) {
            return self.status();
        }
        let contents = self
            .watched_files()
            .iter()
            .filter_map(|path| watch_key(path))
            .map(|key| {
                let hash = content_hash(&key);
                (key, hash)
            })
            .collect();
        self.lock().loaded_contents = contents;
        let settings = paneflow_config::loader::load_config_from_path(
            &paneflow_home::config_path_in(&self.home),
        )
        .shortcuts;
        if !is_there {
            self.declare_hosts(worker, DeclaredHosts::default());
            worker.plugins.declare(worker, Vec::new(), false);
            {
                let mut active = self.lock();
                if let Some(mut previous) = active.generation.take() {
                    previous.mailbox.retire();
                    if let Some(thread) = previous.thread.take() {
                        active.retiring.push(thread);
                    }
                }
                active.actions.clear();
                active.open_handlers.clear();
                active.keymap = Keymap::default();
                active.required.clear();
                active.loaded = false;
                active.reads += 1;
                active.hash.clear();
                active.rebuild(worker, settings);
                self.keep_settings(&LoadReport::default());
                active.status = ConfigStatus {
                    path: self.path.display().to_string(),
                    found: false,
                    ok: true,
                    loaded_at_ms: Some(now_ms()),
                    ..ConfigStatus::default()
                };
            }
            self.announce(worker);
            return self.status();
        }
        let (generation, mut report) = self.start(worker);
        check_settings(&mut report);
        if generation.is_some() {
            let declared = std::mem::take(&mut report.hosts);
            report.problems.extend(self.declare_hosts(worker, declared));
            let keep_missing = report
                .problems
                .iter()
                .any(|problem| problem.message.starts_with("paneflow.plugin:"));
            report.problems.extend(worker.plugins.declare(
                worker,
                std::mem::take(&mut report.plugins),
                keep_missing,
            ));
        }
        {
            let mut active = self.lock();
            match generation {
                Some(generation) => {
                    if let Some(problem) = self.keep_settings(&report) {
                        report.problems.push(problem);
                    }
                    if let Some(mut previous) = active.generation.replace(generation) {
                        previous.mailbox.retire();
                        if let Some(thread) = previous.thread.take() {
                            active.retiring.push(thread);
                        }
                    }
                    active.status = ConfigStatus {
                        hash: keymap_hash(&report.keymap),
                        path: self.path.display().to_string(),
                        found: true,
                        loaded_at_ms: Some(now_ms()),
                        ok: true,
                        actions: report.actions.len(),
                        bindings: report.keymap.bindings.len(),
                        handlers: report.handlers,
                        timers: report.timers,
                        problems: report.problems.clone(),
                        ..ConfigStatus::default()
                    };
                    active.actions = report.actions;
                    active.open_handlers = open_handlers(&report.settings);
                    active.keymap = report.keymap;
                    active.required = report.required;
                    active.loaded = true;
                }
                None => {
                    for problem in &report.problems {
                        log::warn!(
                            "paneflow-serve: init.lua did not load: {}",
                            describe_problem(problem)
                        );
                    }
                    active.status.found = true;
                    active.status.ok = false;
                    active.status.problems = report.problems;
                    for required in report.required {
                        if !active.required.contains(&required) {
                            active.required.push(required);
                        }
                    }
                    if !active.loaded {
                        active.status.actions = 0;
                        active.status.bindings = 0;
                    }
                }
            }
            active.reads += 1;
            active.hash = configuration_hash(&self.home, &active.required);
            active.rebuild(worker, settings);
            crate::threads::reap(&mut active.retiring);
        }
        self.signal(Signal::Rescan);
        self.announce(worker);
        self.status()
    }

    fn keep_settings(&self, report: &LoadReport) -> Option<ConfigProblem> {
        let rules = resume_rules(&report.settings);
        let error =
            paneflow_config::declared::save_resume_rules(&self.home, rules.as_ref()).err()?;
        let message = format!(
            "the settings of paneflow.set could not be saved to {}: {error}",
            paneflow_config::declared::path_in(&self.home).display()
        );
        log::warn!("paneflow-serve: {message}");
        Some(problem_from_message(Severity::Error, &message))
    }

    fn declare_hosts(&self, worker: &Worker, declared: DeclaredHosts) -> Option<ConfigProblem> {
        let error = worker
            .core
            .host()
            .declare_hosts(paneflow_host::server::DeclaredHosts {
                hosts: declared.hosts,
                problems: declared.problems,
            })
            .err()?;
        let message = format!("the servers of paneflow.host could not be saved: {error}");
        log::warn!("paneflow-serve: {message}");
        Some(problem_from_message(Severity::Error, &message))
    }

    fn announce(&self, worker: &Worker) {
        let status = self.status();
        let errors = status
            .problems
            .iter()
            .filter(|problem| problem.severity == Severity::Error)
            .count();
        let warnings = status.problems.len() - errors;
        worker.events.append(
            EventIds::default(),
            &EventData::ConfigReloaded(ConfigReloaded {
                ok: status.ok,
                found: status.found,
                path: status.path,
                actions: status.actions,
                bindings: status.bindings,
                errors,
                warnings,
                problem: status.problems.into_iter().next(),
            }),
        );
    }

    pub fn agent_may_run(&self, name: &str) -> bool {
        self.wait_for_the_first_load();
        self.lock()
            .actions
            .iter()
            .any(|action| action.name == name && action.agents)
    }

    pub fn no_action_named(name: &str) -> ServeError {
        ServeError::invalid_params(format!(
            "no action named '{name}'; paneflow actions lists the actions init.lua declares"
        ))
    }

    pub fn begin(&self, params: InvokeParams, done: ActionDone) -> Result<(), ServeError> {
        self.begin_at(params, None, done)
    }

    pub(crate) fn begin_at(
        &self,
        params: InvokeParams,
        key_revision: Option<u64>,
        done: ActionDone,
    ) -> Result<(), ServeError> {
        self.begin_invocation(params, key_revision, None, done)
    }

    pub(crate) fn begin_surface_action(
        &self,
        params: InvokeParams,
        lifetime: Arc<ActionLifetime>,
        done: ActionDone,
    ) -> Result<(), ServeError> {
        self.begin_invocation(params, None, Some(lifetime), done)
    }

    fn begin_invocation(
        &self,
        params: InvokeParams,
        key_revision: Option<u64>,
        lifetime: Option<Arc<ActionLifetime>>,
        done: ActionDone,
    ) -> Result<(), ServeError> {
        self.wait_for_the_first_load();
        let mailbox = {
            let active = self.lock();
            if key_revision.is_some_and(|revision| active.shortcuts.revision != revision) {
                return Err(keymap_changed());
            }
            if !active
                .actions
                .iter()
                .any(|action| action.name == params.name)
            {
                return Err(Self::no_action_named(&params.name));
            }
            active
                .generation
                .as_ref()
                .map(|generation| generation.mailbox.clone())
        };
        let Some(mailbox) = mailbox else {
            return Err(ServeError::invalid_params(format!(
                "no action named '{}'",
                params.name
            )));
        };
        let name = params.name;
        let args = Value::Object(params.args.unwrap_or_default());
        let context = params.ctx.unwrap_or_default();
        let reply = Box::new(move |result| {
            done(match result {
                Ok(result) => Ok(Invoked {
                    result,
                    ..Invoked::default()
                }),
                Err(failure) => Err(action_error(failure)),
            });
        });
        if let Some(lifetime) = lifetime {
            mailbox.invoke_scoped(name, args, context, lifetime, reply);
        } else if key_revision.is_some() {
            mailbox.invoke_key(name, args, context, reply);
        } else {
            mailbox.invoke(name, args, context, reply);
        }
        Ok(())
    }

    pub fn invoke(&self, params: InvokeParams) -> Result<Invoked, ServeError> {
        let (reply_tx, reply_rx) = channel();
        self.begin(
            params,
            Box::new(move |result| {
                let _ = reply_tx.send(result);
            }),
        )?;
        reply_rx.recv().unwrap_or_else(|_| Err(runtime_stopped()))
    }

    pub fn start_watching(self: &Arc<Self>, worker: &Arc<Worker>) {
        *self.first_load_awaited_until() = Some(Instant::now() + self.first_load_wait);
        let runtime = Arc::clone(self);
        let worker = Arc::downgrade(worker);
        let (sender, signals) = channel();
        *self.signals.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        let agent_prompts = paneflow_config::loader::load_config_from_path(
            &paneflow_home::config_path_in(&self.home),
        )
        .agent_prompts_in_paneflow();
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-lua-watch".into())
            .spawn(move || watch(&runtime, &worker, &signals, agent_prompts));
        match spawned {
            Ok(handle) => {
                *self.watcher.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
            }
            Err(error) => {
                log::warn!("paneflow-serve: cannot watch init.lua: {error}");
                self.end_the_first_load();
            }
        }
    }

    pub fn initial_load(&self, worker: &Arc<Worker>) {
        let declared_before =
            !matches!(paneflow_config::declared::load_hosts(&self.home), Ok(None));
        let is_there = if declared_before {
            self.is_there_soon() && self.is_there_once_written()
        } else {
            self.path.exists()
        };
        if is_there {
            self.load(worker, true);
        } else {
            self.declare_hosts(worker, DeclaredHosts::default());
            self.lock().shortcuts.report(worker, &Shortcuts::default());
        }
        self.end_the_first_load();
    }

    fn is_there_soon(&self) -> bool {
        let until = Instant::now() + BELIEVED_GONE_AFTER;
        while !self.path.exists() {
            if Instant::now() >= until || self.stopping.load(Ordering::Acquire) {
                return false;
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        true
    }

    fn is_there_once_written(&self) -> bool {
        self.wait_while_it_is_empty();
        self.is_there_soon()
    }

    fn signal(&self, signal: Signal) {
        if let Some(sender) = self
            .signals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let _ = sender.send(signal);
        }
    }

    pub fn stop(&self, within: Duration) {
        self.stopping.store(true, Ordering::Release);
        self.end_the_first_load();
        self.scripts.end_all();
        self.signal(Signal::Stop);
        self.signals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let mut threads = Vec::new();
        {
            let mut active = self.lock();
            if let Some(mut generation) = active.generation.take() {
                generation.interrupter.interrupt();
                generation.mailbox.retire();
                threads.extend(generation.thread.take());
            }
            threads.append(&mut active.retiring);
        }
        let deadline = Instant::now() + within;
        threads.extend(watcher);
        crate::threads::join_until(threads, deadline);
    }
}

pub fn describe_problem(problem: &ConfigProblem) -> String {
    match (&problem.file, problem.line) {
        (Some(file), Some(line)) => format!("{file}:{line}: {}", problem.message),
        (Some(file), None) => format!("{file}: {}", problem.message),
        _ => problem.message.clone(),
    }
}

pub type ActionDone = Box<dyn FnOnce(Result<Invoked, ServeError>) + Send>;

pub fn runtime_stopped() -> ServeError {
    ServeError {
        code: ERR_ACTION_FAILED,
        message: "the configuration runtime stopped before the action returned".to_string(),
        data: None,
    }
}

pub(crate) fn action_error(failure: ActionFailure) -> ServeError {
    ServeError {
        code: if failure.timeout {
            ERR_ACTION_TIMEOUT
        } else {
            ERR_ACTION_FAILED
        },
        data: Some(json!({"reason": if failure.timeout { "timeout" } else { "failed" }})),
        message: failure.message,
    }
}

fn watch_key(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    let parent = path.parent()?;
    let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    Some(parent.join(name))
}

fn content_hash(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

fn changes_content(kind: &notify::EventKind) -> bool {
    matches!(
        kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    )
}

enum Signal {
    Changed(notify::Result<notify::Event>),
    Rescan,
    Stop,
}

struct WatcherReleasedInBackground(Option<notify::RecommendedWatcher>);

impl Drop for WatcherReleasedInBackground {
    fn drop(&mut self) {
        let Some(watcher) = self.0.take() else {
            return;
        };
        let released = std::thread::Builder::new()
            .name("paneflow-serve-watch-release".into())
            .spawn(move || drop(watcher));
        if let Err(error) = released {
            log::debug!("paneflow-serve: the config watcher was released in place: {error}");
        }
    }
}

fn watch(
    runtime: &Arc<ConfigRuntime>,
    worker: &std::sync::Weak<Worker>,
    signals: &Receiver<Signal>,
    started_with_agent_prompts: bool,
) {
    use notify::Watcher;
    let sender = runtime
        .signals
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(sender) = sender else {
        return;
    };
    let mut watcher = WatcherReleasedInBackground(
        match notify::recommended_watcher(move |event| {
            let _ = sender.send(Signal::Changed(event));
        }) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                log::warn!("paneflow-serve: cannot watch init.lua: {error}");
                None
            }
        },
    );
    let mut watched_dirs: Vec<PathBuf> = Vec::new();
    let mut watch_dirs_of = |files: &[PathBuf]| {
        let Some(watcher) = watcher.0.as_mut() else {
            return;
        };
        for file in files {
            let Some(dir) = file.parent() else {
                continue;
            };
            if dir.is_dir() && !watched_dirs.iter().any(|held| held == dir) {
                match watcher.watch(dir, notify::RecursiveMode::NonRecursive) {
                    Ok(()) => watched_dirs.push(dir.to_path_buf()),
                    Err(error) => {
                        log::debug!("paneflow-serve: cannot watch {}: {error}", dir.display())
                    }
                }
            }
        }
    };
    let settings_file = paneflow_home::config_path_in(&runtime.home);
    let before_load: Vec<PathBuf> = [
        runtime.path.clone(),
        paneflow_home::lua_dir_in(&runtime.home).join(paneflow_home::INIT_LUA_FILE_NAME),
        settings_file.clone(),
    ]
    .iter()
    .filter_map(|path| watch_key(path))
    .collect();
    watch_dirs_of(&before_load);
    let settings_key = watch_key(&settings_file);
    let mut agent_prompts = started_with_agent_prompts;
    let mut settings_pending: Option<Instant> = Some(Instant::now());
    if let Some(worker) = worker.upgrade() {
        runtime.initial_load(&worker);
    }
    let mut pending: Option<Instant> = None;
    let mut changed: HashSet<PathBuf> = HashSet::new();
    loop {
        let tracked: Vec<PathBuf> = runtime
            .watched_files()
            .iter()
            .filter_map(|path| watch_key(path))
            .collect();
        watch_dirs_of(&tracked);
        let wake = match (pending, settings_pending) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let signal = match wake {
            Some(at) => signals.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => signals.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match signal {
            Ok(Signal::Changed(Ok(event))) => {
                if changes_content(&event.kind) {
                    let keys: Vec<PathBuf> = event
                        .paths
                        .iter()
                        .filter_map(|path| watch_key(path))
                        .collect();
                    let touched: Vec<PathBuf> = keys
                        .iter()
                        .filter(|path| tracked.contains(path))
                        .cloned()
                        .collect();
                    if !touched.is_empty() {
                        changed.extend(touched);
                        pending = Some(Instant::now() + runtime.reload_settle);
                    }
                    if settings_key
                        .as_ref()
                        .is_some_and(|settings| keys.contains(settings))
                    {
                        settings_pending = Some(Instant::now() + runtime.reload_settle);
                    }
                }
            }
            Ok(Signal::Changed(Err(error))) => {
                log::debug!("paneflow-serve: init.lua watcher error: {error}");
            }
            Ok(Signal::Rescan) => {}
            Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if runtime.stopping.load(Ordering::Acquire) {
            return;
        }
        if settings_pending.is_some_and(|at| Instant::now() >= at) {
            settings_pending = None;
            let settings = paneflow_config::loader::load_config_from_path(&settings_file);
            let now = settings.agent_prompts_in_paneflow();
            if let Some(worker) = worker.upgrade() {
                runtime.update_settings(&worker, settings.shortcuts);
            }
            if now != agent_prompts {
                agent_prompts = now;
                if let Some(worker) = worker.upgrade() {
                    worker.agent_prompts_changed();
                }
            }
        }
        if pending.is_some_and(|at| Instant::now() >= at) {
            pending = None;
            let is_there = runtime.is_there_soon();
            let stale = runtime.changed_since_load(&changed);
            changed.clear();
            if !stale {
                continue;
            }
            let is_there = is_there && runtime.is_there_once_written();
            let Some(worker) = worker.upgrade() else {
                return;
            };
            runtime.load(&worker, is_there);
        }
    }
}
