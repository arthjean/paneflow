use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value, VmState};
use paneflow_plugin::protocol::{Creator, Flavor};
use paneflow_plugin::{CallScope, Context};

use crate::profile::{CallbackEnd, Profile};
use crate::runtime::CallError;

const LOAD: Duration = Duration::from_secs(8);
const NATIVE_LIMIT: Duration = Duration::from_secs(10);
const MEMORY: usize = 32 * 1024 * 1024;
const HOOK_STEPS: u32 = 4096;

#[derive(Clone)]
pub(super) struct Source {
    pub root: PathBuf,
    pub file: PathBuf,
    contents: Arc<OnceLock<Vec<u8>>>,
}

impl Source {
    fn contents(&self) -> std::io::Result<&[u8]> {
        let contents = match self.contents.get() {
            Some(contents) => contents,
            None => {
                let bytes = std::fs::read(&self.file)?;
                self.contents.get_or_init(|| bytes)
            }
        };
        Ok(contents)
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    pub message: String,
    pub timed_out: bool,
    pub trace: Vec<String>,
}

impl Failure {
    fn late(message: String) -> Self {
        Self {
            message,
            timed_out: true,
            trace: Vec::new(),
        }
    }
}

impl From<mlua::Error> for Failure {
    fn from(error: mlua::Error) -> Self {
        Self {
            message: crate::error::describe(&error),
            timed_out: false,
            trace: crate::error::trace(&error),
        }
    }
}

#[derive(Clone)]
struct Deadline {
    until: Instant,
    error: Rc<RefCell<Option<String>>>,
}

type Scope = Rc<Cell<Option<Deadline>>>;

pub(super) struct ServerCall {
    pub scope: CallScope,
    pub context: Context,
    pub methods: Table,
    pub this: Table,
    pub caller: Option<serde_json::Value>,
}

pub(super) struct Vm {
    pub lua: Lua,
    pub surfaces: Table,
    pub dark: Rc<Cell<bool>>,
    active: Scope,
    server_call: Rc<RefCell<Option<ServerCall>>>,
    profile: Rc<Profile>,
    watchdog: Sender<Option<Instant>>,
    source: Source,
}

impl Vm {
    pub fn load(
        source: Source,
        settings: &serde_json::Value,
        context: Option<Context>,
    ) -> Result<Self, String> {
        let soft: Scope = Rc::default();
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH | StdLib::COROUTINE,
            LuaOptions::default(),
        )
        .map_err(display)?;
        lua.set_memory_limit(MEMORY).map_err(display)?;
        let surfaces = lua.create_table().map_err(display)?;
        let watchdog = watchdog().map_err(|error| error.to_string())?;
        let hook = Rc::clone(&soft);
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(HOOK_STEPS),
            move |lua, debug| {
                enforce(&hook, || {
                    debug
                        .source()
                        .short_src
                        .zip(debug.current_line())
                        .map_or_else(
                            || crate::error::location(lua),
                            |(file, line)| format!("{file}:{line}: "),
                        )
                })?;
                Ok(VmState::Continue)
            },
        )
        .map_err(display)?;
        let checked = Rc::clone(&soft);
        let checked = lua
            .create_function(move |lua, ()| enforce(&checked, || crate::error::location(lua)))
            .map_err(display)?;
        crate::guard::install_with_deadline(&lua, Some(checked)).map_err(display)?;
        let globals = lua.globals();
        for name in ["load", "dofile", "loadfile", "collectgarbage", "print"] {
            globals.set(name, Value::Nil).map_err(display)?;
        }
        let table = lua.create_table().map_err(display)?;
        let declared = surfaces.clone();
        let register = lua
            .create_function(move |_, (_, spec): (Table, Table)| {
                let name: String = spec.raw_get("name")?;
                if name.is_empty()
                    || name.contains('.')
                    || declared.raw_get::<Value>(name.as_str())? != Value::Nil
                {
                    return Err(mlua::Error::runtime(format!(
                        "invalid or repeated surface name {name:?}"
                    )));
                }
                declared.raw_set(name, spec)?;
                Ok(true)
            })
            .map_err(display)?;
        let surface_type = crate::plugins::callable(&lua, register).map_err(display)?;
        let server_call = Rc::new(RefCell::new(None));
        let current = Rc::clone(&server_call);
        let deadline = Rc::clone(&soft);
        let list = lua
            .create_function(move |lua, args: Value| {
                match describe_surface(&current, &deadline, "surface_type.list", args) {
                    Ok(result) => Ok(MultiValue::from_iter([crate::json::to_lua(lua, &result)?])),
                    Err(error) => crate::api::failure(lua, &error),
                }
            })
            .map_err(display)?;
        surface_type.set("list", list).map_err(display)?;
        table.set("surface_type", surface_type).map_err(display)?;
        let current = Rc::clone(&server_call);
        let deadline = Rc::clone(&soft);
        let call = lua
            .create_function(move |lua, (method, args): (String, Value)| {
                match describe_surface(&current, &deadline, &method, args) {
                    Ok(result) => Ok(MultiValue::from_iter([crate::json::to_lua(lua, &result)?])),
                    Err(error) => crate::api::failure(lua, &error),
                }
            })
            .map_err(display)?;
        table.set("call", call).map_err(display)?;
        let current = Rc::clone(&server_call);
        let deadline = Rc::clone(&soft);
        let wait = lua
            .create_function(
                move |lua, (event, filter, seconds): (String, Value, Option<f64>)| {
                    match wait_for_surface_rename(&current, &deadline, &event, filter, seconds) {
                        Ok(Some(event)) => {
                            Ok(MultiValue::from_iter([crate::json::to_lua(lua, &event)?]))
                        }
                        Ok(None) => Ok(MultiValue::from_iter([
                            Value::Nil,
                            Value::String(lua.create_string("timeout")?),
                        ])),
                        Err(error) => crate::api::failure(lua, &error),
                    }
                },
            )
            .map_err(display)?;
        table.set("wait", wait).map_err(display)?;
        let current = Rc::clone(&server_call);
        let deadline = Rc::clone(&soft);
        let invoke =
            lua.create_function(move |lua, (name, args): (String, Value)| {
                match invoke_surface_action(lua, &current, &deadline, name, args) {
                    Ok(result) => Ok(MultiValue::from_iter([crate::json::to_lua(lua, &result)?])),
                    Err(error) => crate::api::failure(lua, &error),
                }
            })
            .map_err(display)?;
        table.set("invoke", invoke).map_err(display)?;
        let deadline = Rc::clone(&soft);
        let own_surface = lua
            .create_function(move |lua, args: MultiValue| {
                if !args.is_empty() {
                    return crate::api::failure(
                        lua,
                        &CallError::new(
                            "own_surface takes no arguments",
                            CallError::INVALID_PARAMS,
                        ),
                    );
                }
                let result = context
                    .as_ref()
                    .ok_or("no surface instance is bound")
                    .map_err(str::to_owned)
                    .and_then(|context| {
                        let remaining = callback_remaining(&deadline);
                        if remaining.is_zero() {
                            return Err("the Lua callback has expired".into());
                        }
                        context.own_surface(remaining)
                    });
                match result {
                    Ok(value) => Ok(MultiValue::from_iter([crate::json::to_lua(lua, &value)?])),
                    Err(error) => {
                        crate::api::failure(lua, &CallError::new(error, CallError::UNAVAILABLE))
                    }
                }
            })
            .map_err(display)?;
        table.set("own_surface", own_surface).map_err(display)?;
        let noop = lua
            .create_function(|_, _: mlua::MultiValue| Ok(()))
            .map_err(display)?;
        for name in ["bind", "action", "on", "plugin"] {
            table.set(name, noop.clone()).map_err(display)?;
        }
        let profile = Rc::new(Profile::default());
        let report = Rc::clone(&profile);
        let methods = lua.create_table().map_err(display)?;
        methods
            .set(
                "callbacks",
                lua.create_function(move |lua, ()| report.callbacks_table(lua))
                    .map_err(display)?,
            )
            .map_err(display)?;
        table.set("profile", methods).map_err(display)?;
        let dark = Rc::new(Cell::new(true));
        super::install_tui(&lua, &table, Rc::clone(&dark)).map_err(display)?;
        globals.set("paneflow", table).map_err(display)?;
        globals
            .set(
                "settings",
                crate::json::to_lua(&lua, settings).map_err(display)?,
            )
            .map_err(display)?;
        install_require(&lua, source.root.clone()).map_err(display)?;
        let vm = Self {
            lua,
            surfaces,
            dark,
            active: soft,
            server_call,
            profile,
            watchdog,
            source,
        };
        vm.operation(LOAD, LOAD, || {
            let bytes = vm.source.contents().map_err(mlua::Error::external)?;
            vm.lua
                .load(bytes)
                .set_mode(mlua::chunk::ChunkMode::Text)
                .set_name(format!("@{}", vm.source.file.display()))
                .exec()
        })
        .map_err(|error| error.message)?;
        Ok(vm)
    }

    pub fn creators(&self) -> Result<Vec<Creator>, String> {
        self.surfaces
            .pairs::<String, Table>()
            .map(|entry| {
                let (name, spec) = entry.map_err(display)?;
                let options = spec.raw_get::<Value>("options").map_err(display)?;
                let options_schema = (options != Value::Nil)
                    .then(|| crate::config::argument_schema(&self.lua, options))
                    .transpose()?;
                let mut methods = BTreeMap::new();
                if let Some(declared) = spec.raw_get::<Option<Table>>("methods").map_err(display)? {
                    for method in declared.pairs::<String, Value>() {
                        let (name, body) = method.map_err(display)?;
                        methods.insert(name, method_schema(&self.lua, &spec, body)?);
                    }
                }
                let mut events = BTreeMap::new();
                if let Some(declared) = spec.raw_get::<Option<Table>>("events").map_err(display)? {
                    for event in declared.pairs::<String, Value>() {
                        let (name, event) = event.map_err(display)?;
                        let properties = match event {
                            Value::Table(event) => event.raw_get("fields").map_err(display)?,
                            _ => Value::Nil,
                        };
                        let schema = if properties == Value::Nil {
                            serde_json::Value::Bool(true)
                        } else {
                            crate::config::argument_schema(&self.lua, properties)?
                        };
                        events.insert(name, schema);
                    }
                }
                Ok(Creator {
                    name,
                    title: spec
                        .raw_get::<Option<String>>("title")
                        .map_err(display)?
                        .unwrap_or_default(),
                    description: spec
                        .raw_get::<Option<String>>("description")
                        .map_err(display)?
                        .unwrap_or_default(),
                    flavors: vec![Flavor {
                        name: "plain".into(),
                        options_schema,
                        ui: vec!["terminal".into()],
                        ..Flavor::default()
                    }],
                    api: paneflow_plugin::protocol::CreatorApi { methods, events },
                    data_streams: false,
                })
            })
            .collect()
    }

    pub fn set_server_call(&self, call: Option<ServerCall>) {
        self.server_call.replace(call);
    }

    pub fn call<T>(
        &self,
        name: &str,
        duration: Duration,
        call: impl FnOnce() -> mlua::Result<T>,
    ) -> Result<T, Failure> {
        let started = Instant::now();
        let result = self.operation(duration, NATIVE_LIMIT, call);
        let end = match &result {
            Ok(_) => CallbackEnd::Returned,
            Err(error) if error.timed_out => CallbackEnd::TimedOut,
            Err(_) => CallbackEnd::Raised,
        };
        self.profile
            .record_callback(&format!("block_type:{name}"), started.elapsed(), end);
        result
    }

    fn operation<T>(
        &self,
        limit: Duration,
        hard: Duration,
        call: impl FnOnce() -> mlua::Result<T>,
    ) -> Result<T, Failure> {
        let start = Instant::now();
        let error = Rc::new(RefCell::new(None));
        self.active.set(Some(Deadline {
            until: start + limit,
            error: Rc::clone(&error),
        }));
        let _ = self.watchdog.send(Some(start + hard));
        let result = call();
        let _ = self.watchdog.send(None);
        self.active.set(None);
        if let Some(message) = error.borrow_mut().take() {
            return Err(Failure::late(message));
        }
        if start.elapsed() >= limit {
            return Err(Failure::late(format!(
                "{}:1: callback exceeded its deadline",
                self.source.file.display()
            )));
        }
        result.map_err(Failure::from)
    }
}

fn describe_surface(
    server_call: &RefCell<Option<ServerCall>>,
    deadline: &Scope,
    method: &str,
    args: Value,
) -> Result<serde_json::Value, CallError> {
    let active = server_call.borrow();
    let active = active.as_ref().ok_or_else(no_active_call)?;
    if method != "surface.describe" {
        return Err(CallError::new(
            "only surface.describe of this block is available during the call",
            CallError::METHOD_NOT_FOUND,
        ));
    }
    if !matches!(args, Value::Nil) && !matches!(args, Value::Table(table) if table.is_empty()) {
        return Err(CallError::new(
            "surface.describe uses the current block and accepts no arguments",
            CallError::INVALID_PARAMS,
        ));
    }
    let remaining = callback_remaining(deadline);
    if remaining.is_zero() {
        return Err(CallError::new(
            "the Lua callback has expired",
            CallError::UNAVAILABLE,
        ));
    }
    active
        .scope
        .describe(&active.context, remaining)
        .map_err(|error| CallError::new(error, CallError::UNAVAILABLE))
}

fn wait_for_surface_rename(
    server_call: &RefCell<Option<ServerCall>>,
    deadline: &Scope,
    event: &str,
    filter: Value,
    seconds: Option<f64>,
) -> Result<Option<serde_json::Value>, CallError> {
    let active = server_call.borrow();
    let active = active.as_ref().ok_or_else(no_active_call)?;
    if event != "surface.renamed" {
        return Err(CallError::new(
            "only surface.renamed of this block is available during the call",
            CallError::INVALID_PARAMS,
        ));
    }
    if !matches!(filter, Value::Nil) && !matches!(filter, Value::Table(table) if table.is_empty()) {
        return Err(CallError::new(
            "surface.renamed is filtered to the current block",
            CallError::INVALID_PARAMS,
        ));
    }
    let remaining = callback_remaining(deadline);
    let wait = seconds
        .map(Duration::try_from_secs_f64)
        .transpose()
        .map_err(|_| {
            CallError::new(
                "the wait timeout must be a nonnegative number",
                CallError::INVALID_PARAMS,
            )
        })?
        .unwrap_or(remaining)
        .min(remaining);
    let wait_ms = u64::try_from(wait.as_millis()).unwrap_or_default();
    if wait_ms == 0 {
        return Ok(None);
    }
    active
        .scope
        .wait_for_surface_rename(&active.context, wait_ms, remaining)
        .map(|mut reply| reply.get_mut("event").map(serde_json::Value::take))
        .map_err(|error| CallError::new(error, CallError::UNAVAILABLE))
}

fn callback_remaining(deadline: &Scope) -> Duration {
    let active = deadline.take();
    let remaining = active.as_ref().map_or(Duration::ZERO, |deadline| {
        deadline.until.saturating_duration_since(Instant::now())
    });
    deadline.set(active);
    remaining
}

fn no_active_call() -> CallError {
    CallError::new(
        "no authenticated surface call is active",
        CallError::UNAVAILABLE,
    )
}

fn invoke_surface_action(
    lua: &Lua,
    server_call: &RefCell<Option<ServerCall>>,
    deadline: &Scope,
    name: String,
    args: Value,
) -> Result<serde_json::Value, CallError> {
    if server_call.borrow().is_none() {
        return Err(no_active_call());
    }
    let args = match args {
        Value::Nil => serde_json::Map::new(),
        Value::Table(table) if table.is_empty() => serde_json::Map::new(),
        args => match crate::json::to_json(lua, &args) {
            Ok(serde_json::Value::Object(args)) => args,
            _ => {
                return Err(CallError::new(
                    "action arguments must be a table of named fields",
                    CallError::INVALID_PARAMS,
                ));
            }
        },
    };
    let remaining = callback_remaining(deadline);
    if remaining.as_millis() == 0 {
        return Err(CallError::new(
            "the Lua callback has expired",
            CallError::UNAVAILABLE,
        ));
    }
    let mut reply = {
        let borrowed = server_call.borrow();
        let active = borrowed.as_ref().ok_or_else(no_active_call)?;
        active
            .scope
            .invoke_action(&active.context, name, args, remaining)
            .map_err(|error| CallError::new(error, CallError::UNAVAILABLE))?
    };
    match reply.get_mut("creator_action") {
        Some(dispatch) => run_creator_action(lua, server_call, deadline, dispatch.take()),
        None => Ok(reply["result"].take()),
    }
}

#[derive(serde::Deserialize)]
struct CreatorDispatch {
    method: String,
    args: serde_json::Value,
}

fn run_creator_action(
    lua: &Lua,
    server_call: &RefCell<Option<ServerCall>>,
    deadline: &Scope,
    dispatch: serde_json::Value,
) -> Result<serde_json::Value, CallError> {
    if callback_remaining(deadline).is_zero() {
        return Err(CallError::new(
            "the Lua callback has expired",
            CallError::UNAVAILABLE,
        ));
    }
    let run = |active: &ServerCall| -> Result<_, String> {
        let call: CreatorDispatch = serde_json::from_value(dispatch).map_err(|e| e.to_string())?;
        let method = declared_method(&active.methods, &call.method)?;
        let args = crate::json::to_lua(lua, &call.args).map_err(display)?;
        let caller = crate::json::to_lua(
            lua,
            active.caller.as_ref().unwrap_or(&serde_json::Value::Null),
        )
        .map_err(display)?;
        let result = method
            .call((active.this.clone(), args, caller))
            .map_err(display)?;
        crate::json::to_json(lua, &result)
    };
    let active = server_call.take().ok_or_else(no_active_call)?;
    let result = run(&active);
    server_call.replace(Some(active));
    result.map_err(|error| CallError::new(error, CallError::UNAVAILABLE))
}

pub(super) fn declared_method(methods: &Table, name: &str) -> Result<Function, String> {
    match methods.raw_get(name).map_err(display)? {
        Value::Function(method) => Ok(method),
        Value::Table(method) => method.raw_get("run").map_err(display),
        _ => Err(format!("unknown Lua surface method {name}")),
    }
}

fn method_schema(
    lua: &Lua,
    creator: &Table,
    declared: Value,
) -> Result<paneflow_plugin::protocol::Method, String> {
    let mut method = paneflow_plugin::protocol::Method {
        description: String::new(),
        input_schema: serde_json::Value::Bool(true),
        output_schema: serde_json::Value::Bool(true),
        actions: Vec::new(),
    };
    match declared {
        Value::Function(_) => {}
        Value::Table(spec) => {
            let _: mlua::Function = spec.raw_get("run").map_err(display)?;
            method.description = spec
                .raw_get::<Option<String>>("description")
                .map_err(display)?
                .unwrap_or_default();
            let args = spec.raw_get("args").map_err(display)?;
            if args != Value::Nil {
                method.input_schema = crate::config::argument_schema(lua, args)?;
            }
            if let Some(actions) = spec.raw_get::<Option<Table>>("actions").map_err(display)? {
                method.actions = actions
                    .sequence_values::<Value>()
                    .map(|action| {
                        let action = action.map_err(display)?;
                        let (name, action) = match action {
                            Value::String(name) => {
                                let name = name.to_string_lossy();
                                let known: Table = creator.raw_get("actions").map_err(display)?;
                                let action: Table =
                                    known.raw_get(name.as_str()).map_err(display)?;
                                (name, action)
                            }
                            Value::Table(action) => {
                                (action.raw_get("name").map_err(display)?, action)
                            }
                            _ => return Err("a surface action must be a name or a table".into()),
                        };
                        let mut shape = crate::json::to_json(lua, &Value::Table(action))?;
                        shape
                            .as_object_mut()
                            .ok_or("a surface action must have named fields")?
                            .insert("name".into(), serde_json::Value::String(name));
                        Ok(shape)
                    })
                    .collect::<Result<_, String>>()?;
            }
        }
        _ => return Err("a surface method must be a function or a table with run".into()),
    }
    Ok(method)
}

fn display(error: mlua::Error) -> String {
    crate::error::describe(&error)
}

fn enforce(scope: &Scope, location: impl FnOnce() -> String) -> mlua::Result<()> {
    let active = scope.take();
    let result = if let Some(active) = &active
        && Instant::now() >= active.until
    {
        let message = active
            .error
            .borrow_mut()
            .get_or_insert_with(|| format!("{}callback exceeded its deadline", location()))
            .clone();
        Err(mlua::Error::runtime(message))
    } else {
        Ok(())
    };
    scope.set(active);
    result
}

fn watchdog() -> std::io::Result<Sender<Option<Instant>>> {
    let (due, watched) = mpsc::channel::<Option<Instant>>();
    std::thread::Builder::new()
        .name("paneflow-lua-watchdog".into())
        .spawn(move || {
            let mut until = None::<Instant>;
            loop {
                let notification = match until {
                    Some(until) => {
                        watched.recv_timeout(until.saturating_duration_since(Instant::now()))
                    }
                    None => watched.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match notification {
                    Ok(deadline) => until = deadline,
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {
                        eprintln!("A Lua surface callback did not return.");
                        std::process::exit(1);
                    }
                }
            }
        })?;
    Ok(due)
}

fn install_require(lua: &Lua, root: PathBuf) -> mlua::Result<()> {
    let modules = lua.create_table()?;
    let loading = lua.create_table()?;
    lua.globals().set(
        "require",
        lua.create_function(move |lua, name: String| {
            let cached: Value = modules.raw_get(name.as_str())?;
            if cached != Value::Nil {
                return Ok(cached);
            }
            if loading
                .raw_get::<Option<bool>>(name.as_str())?
                .unwrap_or(false)
            {
                return Err(mlua::Error::runtime(format!("cyclic Lua module {name:?}")));
            }
            let mut relative = PathBuf::new();
            for part in name.split('.') {
                if part.is_empty()
                    || !part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                {
                    return Err(mlua::Error::runtime(format!("invalid Lua module {name:?}")));
                }
                relative.push(part);
            }
            relative.set_extension("lua");
            let file = [root.join("lua").join(&relative), root.join(relative)]
                .into_iter()
                .find_map(|candidate| {
                    candidate
                        .canonicalize()
                        .ok()
                        .filter(|file| file.starts_with(&root) && file.is_file())
                })
                .ok_or_else(|| {
                    mlua::Error::runtime(format!("Lua module {name:?} was not found"))
                })?;
            let bytes = std::fs::read(&file).map_err(mlua::Error::external)?;
            loading.raw_set(name.as_str(), true)?;
            let value = lua
                .load(bytes)
                .set_mode(mlua::chunk::ChunkMode::Text)
                .set_name(format!("@{}", file.display()))
                .eval::<Value>();
            loading.raw_set(name.as_str(), Value::Nil)?;
            let value = match value? {
                Value::Nil => Value::Boolean(true),
                other => other,
            };
            modules.raw_set(name.as_str(), value.clone())?;
            Ok(value)
        })?,
    )
}

pub(super) fn validated(root: &Path, file: &Path) -> std::io::Result<Source> {
    let root = root.canonicalize()?;
    let file = file.canonicalize()?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(std::io::Error::other(
            "the Lua plugin file is outside the configuration root",
        ));
    }
    Ok(Source {
        root,
        file,
        contents: Arc::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn load(contents: &str) -> (tempfile::TempDir, Vm) {
        let home = tempfile::tempdir().expect("temporary configuration root");
        let file = home.path().join("block.lua");
        std::fs::write(&file, contents).expect("Lua source");
        let source = validated(home.path(), &file).expect("configuration path");
        let vm = Vm::load(source, &serde_json::Value::Null, None).expect("Lua VM");
        (home, vm)
    }

    #[test]
    fn a_deadline_survives_a_protected_lua_call_and_preserves_its_source() {
        let (_home, vm) = load("function protected() pcall(function() while true do end end) end");
        let function: mlua::Function = vm
            .lua
            .globals()
            .get("protected")
            .expect("protected function");
        let result = vm.call("deadline", Duration::from_millis(10), || {
            function.call::<()>(())
        });
        let failure = result.expect_err("the callback must stop");
        assert!(failure.timed_out);
        assert!(
            failure.message.contains("block.lua:1"),
            "{}",
            failure.message
        );
    }

    #[test]
    #[allow(clippy::panic)]
    fn an_unreturned_native_callback_ends_the_process() {
        const CHILD: &str = "PANEFLOW_LUA_TEST_NATIVE_WATCH";
        const TEST: &str = "lua_plugin::vm::tests::an_unreturned_native_callback_ends_the_process";
        if std::env::var_os(CHILD).is_some() {
            let (_home, vm) = load("function blocked() hold() end");
            let hold = vm
                .lua
                .create_function(|_, ()| {
                    std::thread::sleep(Duration::from_secs(30));
                    Ok(())
                })
                .expect("native test callback");
            vm.lua.globals().set("hold", hold).expect("native callback");
            let function: mlua::Function = vm.lua.globals().get("blocked").expect("Lua function");
            let _ = vm.call("watchdog", Duration::from_secs(1), || {
                function.call::<()>(())
            });
            std::process::exit(2);
        }
        let mut child = Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .stdin(Stdio::null())
            .spawn()
            .expect("the fixture process starts");
        let limit = Instant::now() + Duration::from_secs(40);
        loop {
            if let Some(status) = child.try_wait().expect("fixture status") {
                assert_eq!(status.code(), Some(1), "{status}");
                break;
            }
            if Instant::now() >= limit {
                child.kill().expect("stop timed out fixture");
                let _ = child.wait();
                panic!("the native watchdog did not end its process");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
