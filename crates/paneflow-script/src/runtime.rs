use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mlua::{Function, HookTriggers, Lua, MultiValue, Table, Value as LuaValue, VmState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock, Wake};
use crate::error::{self, Halt};
use crate::executor::{Executor, RunEnd, TaskKind};

pub use crate::config::LoadReport;

pub const HOOK_INSTRUCTIONS: u32 = 1000;

pub const EXIT_INTERRUPTED: i32 = 130;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneContext {
    pub surface_id: Option<u64>,
    pub pane_id: Option<u64>,
    pub slot_id: Option<u64>,
    pub tab_id: Option<u64>,
    pub workspace_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallError {
    pub message: String,
    pub code: i64,
}

impl CallError {
    pub const INVALID_PARAMS: i64 = -32602;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const UNAVAILABLE: i64 = -32000;

    pub fn new(message: impl Into<String>, code: i64) -> Self {
        Self {
            message: message.into(),
            code,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Discovery {
    pub methods: Vec<Value>,
    pub unavailable: Option<CallError>,
    pub context: PaneContext,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FeedFrame {
    Event(Value),
    Resync,
    Idle,
    Disconnected(String),
}

pub trait EventFeed: Send {
    fn next(&mut self, timeout: Duration) -> FeedFrame;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIds {
    pub surface_id: Option<u64>,
    pub pane_id: Option<u64>,
    pub tab_id: Option<u64>,
    pub workspace_id: Option<u64>,
}

pub trait Backend: Send + Sync {
    fn discover(&self) -> Discovery;
    fn call(&self, method: &str, params: Value) -> Result<Value, CallError>;
    fn call_granted(
        &self,
        method: &str,
        params: Value,
        _grant: Option<&str>,
    ) -> Result<Value, CallError> {
        self.call(method, params)
    }
    fn follow(&self) -> Result<Box<dyn EventFeed>, CallError>;
    fn resolve_session(&self, session: &str) -> Option<SessionIds>;
    fn window_attached(&self, _grant: Option<&str>) -> bool {
        true
    }
    fn ask(&self, method: &str, params: Value, _grant: Option<&str>) -> Result<Value, CallError> {
        self.call(method, params)
    }
    fn check_queue(&self, _queued: &Queued, _grant: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn queue(&self, queued: Queued, grant: Option<&str>) -> Result<(), CallError> {
        if !queued.is_plain() {
            return Err(CallError::new(
                "only the server's init.lua queues an action with arguments or for a named client",
                CallError::UNAVAILABLE,
            ));
        }
        self.call_granted(
            "client.dispatch_action",
            serde_json::json!({"name": queued.name}),
            grant,
        )
        .map(drop)
    }
    fn call_server(
        &self,
        _client_id: &str,
        _server: &str,
        _method: &str,
        _args: Value,
    ) -> Result<Value, CallError> {
        Err(CallError::new(
            "no client reaches another server from here",
            CallError::UNAVAILABLE,
        ))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueTarget {
    #[default]
    Asker,
    Client(String),
    Workspace(u64),
    Surface(u64),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub name: String,
    pub args: Option<serde_json::Map<String, Value>>,
    pub target: QueueTarget,
}

impl Queued {
    pub fn is_plain(&self) -> bool {
        self.args.is_none() && self.target == QueueTarget::Asker
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

pub trait Sink: Send + Sync {
    fn log(&self, level: Level, message: &str);
    fn report(&self, message: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventScope {
    All,
    Workspace(u64),
}

pub struct Options {
    pub clock: Arc<dyn Clock>,
    pub sink: Arc<dyn Sink>,
    pub script_dir: Option<PathBuf>,
    pub lua_dir: Option<PathBuf>,
    pub args: Value,
    pub origin: String,
    pub all_workspaces: bool,
    pub fail_fast: bool,
    pub run_for: Option<Duration>,
    pub memory_limit: Option<usize>,
    pub deadline: Option<Duration>,
    pub config_root: Option<PathBuf>,
    pub serving: bool,
    pub script_name: Option<String>,
    pub term_grace: Duration,
    pub isolated: bool,
}

impl Options {
    pub fn new(sink: Arc<dyn Sink>) -> Self {
        Self {
            clock: Arc::new(SystemClock::new()),
            sink,
            script_dir: None,
            lua_dir: None,
            args: Value::Object(serde_json::Map::new()),
            origin: "cli".to_string(),
            all_workspaces: false,
            fail_fast: false,
            run_for: None,
            memory_limit: None,
            deadline: None,
            config_root: None,
            serving: false,
            script_name: None,
            term_grace: crate::exec::TERM_GRACE,
            isolated: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Returned(Option<Value>),
    Failed(String),
    Stopped(i32),
    Interrupted,
}

impl Outcome {
    pub fn status(&self) -> i32 {
        match self {
            Self::Returned(_) => 0,
            Self::Failed(_) => 1,
            Self::Stopped(code) => *code,
            Self::Interrupted => EXIT_INTERRUPTED,
        }
    }
}

#[derive(Clone)]
pub struct Interrupter {
    flag: Arc<AtomicBool>,
    wake: Arc<Wake>,
}

impl Interrupter {
    pub fn interrupt(&self) {
        self.flag.store(true, Ordering::Release);
        self.wake.notify();
    }
}

pub(crate) struct Shared {
    pub executor: Rc<Executor>,
    pub backend: Arc<dyn Backend>,
    pub sink: Arc<dyn Sink>,
    pub halt: RefCell<Option<Halt>>,
    pub interrupt: Arc<AtomicBool>,
    pub deadline: Option<Duration>,
    pub expires_at: std::cell::Cell<Option<Duration>>,
    pub fail_fast: bool,
    pub term_grace: Duration,
    pub origin: String,
    pub scope: RefCell<EventScope>,
    pub context: RefCell<PaneContext>,
    pub methods: RefCell<crate::api::Methods>,
    pub timers: crate::timers::Timers,
    pub events: crate::events::Events,
    pub processes: crate::exec::Processes,
    pub config: crate::config::Config,
    pub tasks:
        RefCell<std::collections::HashMap<crate::executor::TaskId, crate::config::TaskScope>>,
    pub inherited: RefCell<std::collections::HashMap<crate::executor::TaskId, String>>,
    pub stats: Arc<crate::config::Stats>,
    pub serving: bool,
    pub script_name: Option<String>,
    pub required: RefCell<Vec<PathBuf>>,
    pub mailbox: crate::serve::Mailbox,
    pub runtime_id: u64,
    pub running_place: RefCell<String>,
    pub config_root: Option<PathBuf>,
    pub file_operations: Arc<std::sync::atomic::AtomicUsize>,
    pub profile: crate::profile::Profile,
    pub settings: crate::settings::Settings,
    pub hosts: crate::hosts::Hosts,
    pub plugins: RefCell<Vec<crate::plugins::Declaration>>,
    pub confined: Option<crate::isolated::Confined>,
}

impl Shared {
    pub fn halt_with(&self, halt: Halt) {
        let mut current = self.halt.borrow_mut();
        if current.is_none() {
            *current = Some(halt);
        }
        drop(current);
        self.executor.wake_handle().notify();
    }

    pub fn halted(&self) -> bool {
        self.halt.borrow().is_some() || self.interrupt.load(Ordering::Acquire)
    }

    pub fn report_failure(&self, what: &str, error: &mlua::Error) {
        if error::halt_of(error).is_some() || self.halted() {
            return;
        }
        let message = error::describe(error);
        match self.executor.current().map(|(_, kind)| kind) {
            Some(TaskKind::Timer) => {
                self.stats.timer_errors.fetch_add(1, Ordering::AcqRel);
            }
            Some(TaskKind::Handler) => {
                self.stats.handler_errors.fetch_add(1, Ordering::AcqRel);
            }
            _ => {}
        }
        self.sink.report(&format!("Error in {what}: {message}"));
        if self.fail_fast {
            self.halt_with(Halt::Fatal(message));
        }
    }
}

pub(crate) fn shared(lua: &Lua) -> mlua::Result<Rc<Shared>> {
    lua.app_data_ref::<Rc<Shared>>()
        .map(|shared| shared.clone())
        .ok_or_else(|| mlua::Error::RuntimeError("the Paneflow runtime is not attached".into()))
}

pub(crate) fn context_table(lua: &Lua, ids: &PaneContext, origin: &str) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("surface_id", ids.surface_id)?;
    table.set("pane_id", ids.pane_id)?;
    table.set("slot_id", ids.slot_id)?;
    table.set("tab_id", ids.tab_id)?;
    table.set("workspace_id", ids.workspace_id)?;
    table.set("origin", origin)?;
    Ok(table)
}

pub struct Runtime {
    pub(crate) lua: Lua,
    pub(crate) shared: Rc<Shared>,
    run_for: Option<Duration>,
}

pub struct Chunk {
    pub(crate) function: Function,
    pub(crate) place: String,
}

fn main_place(name: &str, source: &[u8]) -> String {
    let shown = name.trim_start_matches(['@', '=']);
    let returns = |line: &[u8]| {
        line.split(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
            .any(|word| word == b"return")
    };
    let mut lines = source
        .split(|byte| *byte == b'\n')
        .enumerate()
        .filter(|(_, line)| returns(line));
    match (lines.next(), lines.next()) {
        (Some((index, _)), None) => format!("{shown}:{}", index + 1),
        _ => shown.to_string(),
    }
}

fn overrun(lua: &Lua, shared: &Shared) -> mlua::Result<()> {
    if shared.interrupt.load(Ordering::Acquire) {
        return Err(error::halt(Halt::Interrupted));
    }
    if let Some(halt) = shared.halt.borrow().clone() {
        return Err(error::halt(halt));
    }
    if shared
        .expires_at
        .get()
        .is_some_and(|at| shared.executor.now() >= at)
    {
        shared.halt_with(Halt::Expired);
        return Err(error::halt(Halt::Expired));
    }
    crate::profile::on_instructions(lua, shared);
    if let Some(limit) = crate::config::expired_limit(shared) {
        return Err(crate::config::deadline_error_after(lua, limit));
    }
    if let Some(limit) = shared.deadline
        && shared.executor.ran_without_waiting() > limit
    {
        return Err(mlua::Error::RuntimeError(format!(
            "timeout: the Lua code ran for more than {} s without waiting",
            crate::timers::seconds_label(limit)
        )));
    }
    Ok(())
}

fn install_hook(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<()> {
    if shared.confined.is_some() {
        return crate::isolated::install_hook(lua, shared);
    }
    let weak = Rc::downgrade(shared);
    let hook = move |lua: &Lua, _debug: &mlua::debug::Debug| -> mlua::Result<VmState> {
        if let Some(shared) = weak.upgrade() {
            overrun(lua, &shared)?;
        }
        Ok(VmState::Continue)
    };
    let triggers = HookTriggers::new().every_nth_instruction(HOOK_INSTRUCTIONS);
    lua.set_global_hook(triggers, hook)
}

impl Runtime {
    pub fn new(backend: Arc<dyn Backend>, mut options: Options) -> Result<Self, String> {
        if options.isolated {
            crate::isolated::confine(&mut options);
        }
        let lua =
            crate::stdlib::new_state(options.isolated).map_err(|error| error::describe(&error))?;
        let wake = Arc::new(Wake::default());
        let executor = Executor::new(options.clock.clone(), wake.clone());
        let shared = Rc::new(Shared {
            executor,
            backend,
            sink: options.sink.clone(),
            halt: RefCell::new(None),
            interrupt: Arc::new(AtomicBool::new(false)),
            deadline: options.deadline,
            expires_at: std::cell::Cell::new(None),
            fail_fast: options.fail_fast,
            term_grace: options.term_grace,
            origin: options.origin.clone(),
            scope: RefCell::new(EventScope::All),
            context: RefCell::new(PaneContext::default()),
            methods: RefCell::new(crate::api::Methods::default()),
            timers: crate::timers::Timers::default(),
            events: crate::events::Events::new(options.all_workspaces),
            processes: crate::exec::Processes::default(),
            config: crate::config::Config::default(),
            tasks: RefCell::new(std::collections::HashMap::new()),
            inherited: RefCell::new(std::collections::HashMap::new()),
            stats: Arc::new(crate::config::Stats::default()),
            serving: options.serving,
            script_name: options.script_name.clone().or_else(|| {
                options
                    .serving
                    .then(|| paneflow_home::INIT_LUA_FILE_NAME.to_string())
            }),
            required: RefCell::new(Vec::new()),
            mailbox: crate::serve::new_mailbox(wake),
            runtime_id: crate::lock::next_runtime(),
            running_place: RefCell::default(),
            config_root: options.config_root.clone(),
            file_operations: Arc::default(),
            profile: crate::profile::Profile::default(),
            settings: crate::settings::Settings::default(),
            hosts: crate::hosts::Hosts::default(),
            plugins: RefCell::default(),
            confined: options.isolated.then(crate::isolated::Confined::default),
        });
        lua.set_app_data(shared.clone());
        let setup = || -> mlua::Result<()> {
            if let Some(limit) = options.memory_limit {
                lua.set_memory_limit(limit)?;
            }
            if options.isolated {
                crate::isolated::restrict(&lua)?;
            } else {
                crate::stdlib::restrict(
                    &lua,
                    options.script_dir.as_deref(),
                    options.lua_dir.as_deref(),
                )?;
            }
            install_hook(&lua, &shared)?;
            let paneflow = lua.create_table()?;
            let (guard, plain) = crate::guard::install(&lua)?;
            if options.isolated {
                crate::isolated::install_library(&lua, &plain)?;
            }
            lua.set_named_registry_value(crate::guard::PLAIN_KEY, plain)?;
            crate::library::install(&lua)?;
            crate::json::install(&lua, &paneflow)?;
            crate::text::install(&lua, &paneflow)?;
            crate::time::install(&lua, &paneflow)?;
            if options.isolated {
                crate::isolated::install_refusals(&lua, &paneflow)?;
            } else {
                crate::fs::install(&lua, &paneflow, &guard)?;
                crate::lock::install(&lua, &paneflow)?;
                crate::profile::install(&lua, &paneflow)?;
                crate::settings::install(&lua, &paneflow)?;
                crate::hosts::install(&lua, &paneflow)?;
                crate::plugins::install(&lua, &paneflow)?;
                crate::exec::install(&lua, &paneflow, &guard)?;
                install_stop(&lua, &paneflow)?;
            }
            crate::layout::install(&lua, &paneflow)?;
            install_log(&lua, &paneflow)?;
            paneflow.set("args", crate::json::to_lua(&lua, &options.args)?)?;
            paneflow.set(
                "ctx",
                context_table(&lua, &PaneContext::default(), &options.origin)?,
            )?;
            crate::timers::install(&lua, &paneflow, &guard)?;
            crate::events::install(&lua, &paneflow, &guard)?;
            crate::api::install_call(&lua, &paneflow, &guard)?;
            if !options.isolated {
                crate::plugins::install_restart(&lua, &paneflow, &guard)?;
            }
            crate::surface::install(&lua, &paneflow, &guard)?;
            crate::config::install(&lua, &paneflow, &guard)?;
            crate::ui::install(&lua, &paneflow, &guard)?;
            if let Some(root) = options.config_root.as_deref() {
                crate::stdlib::install_config_searcher(&lua, root)?;
            }
            lua.set_named_registry_value(crate::guard::REGISTRY_KEY, guard)?;
            crate::guard::plain_tree(&lua, &paneflow)?;
            if !options.isolated {
                crate::fs::install_script_dir(&lua, &paneflow)?;
            }
            lua.globals().set("paneflow", paneflow)?;
            Ok(())
        };
        setup().map_err(|error| error::describe(&error))?;
        let processes_shared = Rc::downgrade(&shared);
        shared.executor.on_task_end(move |task| {
            if let Some(shared) = processes_shared.upgrade() {
                shared.processes.end_scope(&shared, task);
                crate::lock::end_task(&shared, task);
                shared.inherited.borrow_mut().remove(&task);
            }
        });
        let lineage = Rc::downgrade(&shared);
        shared.executor.on_task_spawn(move |parent, child, kind| {
            if let Some(shared) = lineage.upgrade() {
                crate::config::inherit_grant(&shared, parent, child, kind);
            }
        });
        Ok(Self {
            lua,
            shared,
            run_for: options.run_for,
        })
    }

    pub fn interrupter(&self) -> Interrupter {
        Interrupter {
            flag: self.shared.interrupt.clone(),
            wake: self.shared.executor.wake_handle(),
        }
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    pub fn compile(&self, source: &[u8], name: &str) -> Result<Chunk, String> {
        self.lua
            .load(source)
            .set_name(name)
            .set_mode(mlua::chunk::ChunkMode::Text)
            .into_function()
            .and_then(|function| crate::isolated::shielded(&self.lua, &function))
            .map(|function| Chunk {
                function,
                place: main_place(name, source),
            })
            .map_err(|error| error::describe(&error))
    }

    pub fn attach(&self) -> Result<(), String> {
        let discovery = self.shared.backend.discover();
        let context = discovery.context.clone();
        *self.shared.context.borrow_mut() = context.clone();
        *self.shared.scope.borrow_mut() = match context.workspace_id {
            Some(workspace) if !self.shared.events.all_workspaces() => {
                EventScope::Workspace(workspace)
            }
            _ => EventScope::All,
        };
        let paneflow: Table = self
            .lua
            .globals()
            .get("paneflow")
            .map_err(|error| error::describe(&error))?;
        let guard: Function = self
            .lua
            .named_registry_value(crate::guard::REGISTRY_KEY)
            .map_err(|error| error::describe(&error))?;
        paneflow
            .set(
                "ctx",
                context_table(&self.lua, &context, &self.shared.origin)
                    .map_err(|error| error::describe(&error))?,
            )
            .map_err(|error| error::describe(&error))?;
        crate::api::install(&self.lua, &paneflow, &guard, discovery)
            .map_err(|error| error::describe(&error))?;
        crate::events::start_feed(&self.shared);
        Ok(())
    }

    pub fn run(&self, chunk: Chunk) -> Outcome {
        *self.shared.halt.borrow_mut() = None;
        let returned: Rc<RefCell<Option<mlua::Result<MultiValue>>>> = Rc::new(RefCell::new(None));
        let slot = returned.clone();
        let shared = self.shared.clone();
        let Chunk { function, place } = chunk;
        self.shared.executor.spawn(TaskKind::TopLevel, async move {
            let result =
                crate::profile::placed(&shared, place, function.call_async::<MultiValue>(())).await;
            let failed = result.as_ref().err().cloned();
            *slot.borrow_mut() = Some(result);
            match failed {
                Some(error) => {
                    if error::halt_of(&error).is_none() && !shared.halted() {
                        shared.halt_with(Halt::Fatal(error::describe(&error)));
                    }
                }
                None => announce_waiting(&shared),
            }
        });
        if let Some(limit) = self.run_for {
            let expires_at = self.shared.executor.now() + limit;
            self.shared.expires_at.set(Some(expires_at));
            let sleep = self.shared.executor.sleep_until(expires_at);
            let shared = self.shared.clone();
            self.shared.executor.spawn(TaskKind::Daemon, async move {
                sleep.await;
                shared.halt_with(Halt::Expired);
            });
        }
        let shared = self.shared.clone();
        let stop = move || shared.halted();
        let end = self.shared.executor.run(&stop);
        let outcome = self.outcome(end, &returned);
        self.shutdown();
        outcome
    }

    fn outcome(
        &self,
        end: RunEnd,
        returned: &Rc<RefCell<Option<mlua::Result<MultiValue>>>>,
    ) -> Outcome {
        if self.shared.interrupt.load(Ordering::Acquire) {
            return Outcome::Interrupted;
        }
        let halt = self.shared.halt.borrow().clone();
        match halt {
            Some(Halt::Interrupted) => return Outcome::Interrupted,
            Some(Halt::Fatal(message)) => return Outcome::Failed(message),
            Some(Halt::Stop(code)) => return Outcome::Stopped(code),
            Some(Halt::Expired) | None => {}
        }
        let _ = end;
        let value = match returned.borrow_mut().take() {
            Some(Ok(values)) => values.into_iter().next(),
            Some(Err(error)) => match error::halt_of(&error) {
                Some(Halt::Stop(code)) => return Outcome::Stopped(code),
                Some(Halt::Interrupted) => return Outcome::Interrupted,
                Some(Halt::Fatal(message)) => return Outcome::Failed(message),
                Some(Halt::Expired) => None,
                None => return Outcome::Failed(error::describe(&error)),
            },
            None => None,
        };
        match value {
            None | Some(LuaValue::Nil) => Outcome::Returned(None),
            Some(value) => match crate::json::to_json(&self.lua, &value) {
                Ok(json) => Outcome::Returned(Some(json)),
                Err(message) => Outcome::Failed(format!(
                    "the script returned a value that cannot be printed as JSON: {message}"
                )),
            },
        }
    }

    pub fn stats(&self) -> Arc<crate::config::Stats> {
        self.shared.stats.clone()
    }

    pub(crate) fn shutdown(&self) {
        self.shared.events.stop_feed();
        self.shared.processes.stop_all(self.shared.term_grace);
        self.shared.executor.cancel_all();
    }
}

fn announce_waiting(shared: &Rc<Shared>) {
    let timers = shared.timers.active();
    let handlers = shared.events.handler_count();
    if timers == 0 && handlers == 0 {
        return;
    }
    let mut parts = Vec::new();
    if timers > 0 {
        parts.push(format!(
            "{timers} active timer{}",
            if timers == 1 { "" } else { "s" }
        ));
    }
    if handlers > 0 {
        parts.push(format!(
            "{handlers} event handler{}",
            if handlers == 1 { "" } else { "s" }
        ));
    }
    shared.sink.report(&format!(
        "paneflow do: the script returned; running with {} (Ctrl-C to stop)",
        parts.join(" and ")
    ));
}

fn install_log(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    paneflow.set(
        "log",
        lua.create_function(|lua, args: MultiValue| {
            let mut args = args.into_iter();
            let first = args.next().unwrap_or(LuaValue::Nil);
            let second = args.next();
            let (level, message) = match second {
                Some(message) => {
                    let name = match &first {
                        LuaValue::String(name) => name.to_string_lossy(),
                        other => {
                            return Err(error::located(
                                lua,
                                format!(
                                    "paneflow.log: the level must be a string, not a {}",
                                    other.type_name()
                                ),
                            ));
                        }
                    };
                    let level = Level::parse(&name).ok_or_else(|| {
                        error::located(
                            lua,
                            format!(
                                "paneflow.log: unknown level '{name}'; use debug, info, warn or error"
                            ),
                        )
                    })?;
                    (level, message)
                }
                None => (Level::Info, first),
            };
            let text = match &message {
                LuaValue::String(text) => text.to_string_lossy(),
                other => other.to_string()?,
            };
            shared(lua)?.sink.log(level, &text);
            Ok(())
        })?,
    )
}

fn install_stop(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    paneflow.set(
        "stop",
        lua.create_function(|lua, code: LuaValue| -> mlua::Result<()> {
            let code = crate::library::exit_status(lua, "paneflow.stop", &code)?;
            stop_script(lua, code)
        })?,
    )
}

pub(crate) fn stop_script(lua: &Lua, code: i32) -> mlua::Result<()> {
    let halt = Halt::Stop(code);
    shared(lua)?.halt_with(halt.clone());
    Err(error::halt(halt))
}
