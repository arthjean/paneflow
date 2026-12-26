use std::cell::RefCell;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue};
use serde_json::{Map, Value, json};

use paneflow_api::client_key::{ClientKey, WrittenKeys, is_a_mode_name};
use paneflow_api::methods::config::FORWARD_KEY;
pub use paneflow_api::methods::config::{
    ActionSummary, BindingTarget, ConfigProblem, DeclaredMode, InvokeContext, KeyBindingRow,
    Keymap, Severity, UnboundKey,
};

use crate::action_lifetime::ActionLifetime;
use crate::error::{self, located};
use crate::executor::{TaskId, TaskKind};
use crate::json::{to_json, to_lua};
use crate::runtime::{PaneContext, QueueTarget, Queued, Shared, shared};
use crate::serve::ActionMode;
use paneflow_api::methods::host::ActionServer;

pub const MAX_INVOKE_DEPTH: usize = 16;
const KEY_TIME_LIMIT: Duration = Duration::from_secs(5);
pub const ACTION_TIME_LIMIT: Duration = Duration::from_secs(30);
pub const DEFAULT_CATEGORY: &str = "Actions";
pub const ARGUMENT_TYPES: &[&str] = &[
    "string", "number", "integer", "boolean", "object", "array", "any",
];

#[derive(Debug, Default)]
pub struct Stats {
    pub handler_errors: AtomicU64,
    pub timer_errors: AtomicU64,
    pub timers: AtomicUsize,
    pub handlers: AtomicUsize,
}

impl Stats {
    pub fn handler_errors(&self) -> u64 {
        self.handler_errors.load(Ordering::Acquire)
    }

    pub fn timer_errors(&self) -> u64 {
        self.timer_errors.load(Ordering::Acquire)
    }

    pub fn timers(&self) -> usize {
        self.timers.load(Ordering::Acquire)
    }

    pub fn handlers(&self) -> usize {
        self.handlers.load(Ordering::Acquire)
    }
}

pub(crate) struct ActionDef {
    pub summary: ActionSummary,
    pub labels: Vec<String>,
    pub run: Function,
}

struct BindingDef {
    row: KeyBindingRow,
    written: WrittenKeys,
}

impl BindingDef {
    fn is_on(&self, keys: &WrittenKeys) -> bool {
        same_keys(&self.written, keys)
    }
}

#[derive(Debug, Clone, Default)]
pub struct About {
    pub action: Option<String>,
    pub key: Option<String>,
    pub mode: Option<String>,
}

impl About {
    pub fn binding(action: &str, keys: &WrittenKeys) -> Self {
        Self {
            action: Some(action.to_string()),
            key: Some(keys.keys.join(" ")),
            mode: keys.mode.clone(),
        }
    }

    pub fn problem(self, severity: Severity, source: &str, message: String) -> ConfigProblem {
        let (file, line) = split_location(source);
        ConfigProblem {
            file,
            line,
            severity,
            message,
            action: self.action,
            key: self.key,
            mode: self.mode,
        }
    }
}

#[derive(Default)]
pub(crate) struct Config {
    actions: RefCell<Vec<Rc<ActionDef>>>,
    bindings: RefCell<Vec<BindingDef>>,
    unbound: RefCell<Vec<UnboundKey>>,
    modes: RefCell<Vec<DeclaredMode>>,
    functions: RefCell<Vec<Function>>,
    problems: RefCell<Vec<ConfigProblem>>,
    keymap: RefCell<Keymap>,
}

impl Config {
    pub fn action(&self, name: &str) -> Option<Rc<ActionDef>> {
        self.actions
            .borrow()
            .iter()
            .find(|action| action.summary.name == name)
            .cloned()
    }

    pub fn summaries(&self) -> Vec<ActionSummary> {
        self.actions
            .borrow()
            .iter()
            .map(|action| action.summary.clone())
            .collect()
    }

    pub fn problems(&self) -> Vec<ConfigProblem> {
        self.problems.borrow().clone()
    }

    pub fn keymap(&self) -> Keymap {
        self.keymap.borrow().clone()
    }

    pub fn report(&self, severity: Severity, location: &str, message: impl Into<String>) {
        self.report_about(severity, location, message, About::default());
    }

    fn report_about(
        &self,
        severity: Severity,
        location: &str,
        message: impl Into<String>,
        about: About,
    ) {
        self.problems
            .borrow_mut()
            .push(about.problem(severity, location, message.into()));
    }

    fn function(&self, index: usize) -> Option<Function> {
        self.functions.borrow().get(index).cloned()
    }

    fn forget_actions(&self) {
        let actions = std::mem::take(&mut *self.actions.borrow_mut());
        let Some(first) = actions.first() else {
            return;
        };
        self.report(
            Severity::Warning,
            &first.summary.source,
            format!(
                "{} action{} defined here {} not offered anywhere: declare actions in the server's init.lua",
                actions.len(),
                if actions.len() == 1 { "" } else { "s" },
                if actions.len() == 1 { "is" } else { "are" },
            ),
        );
    }

    pub fn finalize(&self) {
        let mut rows = Vec::new();
        for binding in self.bindings.borrow().iter() {
            let mut row = binding.row.clone();
            if row.target == BindingTarget::Function {
                rows.push(row);
                continue;
            }
            match self.action(&row.action) {
                Some(action) => {
                    row.target = BindingTarget::Lua;
                    let args = Value::Object(row.args.clone().unwrap_or_default());
                    if let Err(message) = check_arguments(&action, &args) {
                        self.report_about(
                            Severity::Warning,
                            &row.source,
                            format!(
                                "the binding of {} to {} is left out: {message}",
                                row.key, row.action
                            ),
                            About::binding(&row.action, &binding.written),
                        );
                        continue;
                    }
                }
                None => row.target = BindingTarget::Builtin,
            }
            rows.push(row);
        }
        *self.keymap.borrow_mut() = Keymap {
            bindings: rows,
            unbound: self.unbound.borrow().clone(),
            modes: self.modes.borrow().clone(),
        };
    }
}

pub fn split_location(location: &str) -> (Option<String>, Option<u32>) {
    let trimmed = location.trim().trim_end_matches(':');
    let Some((file, line)) = trimmed.rsplit_once(':') else {
        return (None, None);
    };
    match line.parse::<u32>() {
        Ok(line) if !file.is_empty() => (Some(file.to_string()), Some(line)),
        _ => (None, None),
    }
}

pub fn problem_from_message(severity: Severity, message: &str) -> ConfigProblem {
    if crate::guard::has_location(message) {
        let mut parts = message.splitn(3, ':');
        let file = parts.next().map(str::to_string);
        let line = parts.next().and_then(|line| line.parse().ok());
        let rest = parts.next().unwrap_or_default().trim().to_string();
        return ConfigProblem {
            file,
            line,
            severity,
            message: rest,
            action: None,
            key: None,
            mode: None,
        };
    }
    ConfigProblem {
        file: None,
        line: None,
        severity,
        message: message.to_string(),
        action: None,
        key: None,
        mode: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionLabel {
    pub name: String,
    pub title: String,
}

impl ActionLabel {
    fn of(action: &ActionDef) -> Self {
        Self {
            name: action.summary.name.clone(),
            title: action.summary.title.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TaskScope {
    pub ids: PaneContext,
    pub action: Option<ActionLabel>,
    pub origin: String,
    pub client_id: Option<String>,
    pub grant: Option<String>,
    pub deadline: Option<Duration>,
    key: bool,
    pub depth: usize,
    pub queue: Vec<Queued>,
    pub server: Option<String>,
    pub servers: Vec<ActionServer>,
    pub dispatches_at_once: bool,
    pub agent: Option<String>,
}

fn open_caller_scope(shared: &Shared, task: TaskId) -> bool {
    let mut tasks = shared.tasks.borrow_mut();
    if tasks.contains_key(&task) {
        return false;
    }
    let origin = match shared.executor.current().map(|(_, kind)| kind) {
        Some(TaskKind::Timer) => "timer",
        Some(TaskKind::Handler) => "event",
        _ => shared.origin.as_str(),
    };
    let grant = shared.inherited.borrow().get(&task).cloned();
    tasks.insert(
        task,
        TaskScope {
            ids: shared.context.borrow().clone(),
            origin: origin.to_string(),
            grant,
            dispatches_at_once: true,
            ..TaskScope::default()
        },
    );
    true
}

pub(crate) fn current_task(shared: &Shared) -> Option<TaskId> {
    shared.executor.current().map(|(id, _)| id)
}

pub(crate) fn current_ids(shared: &Shared) -> Option<PaneContext> {
    let task = current_task(shared)?;
    shared
        .tasks
        .borrow()
        .get(&task)
        .map(|scope| scope.ids.clone())
}

pub(crate) fn current_grant(shared: &Shared) -> Option<String> {
    task_grant(shared, current_task(shared)?)
}

const UNTRACED_GRANT: &str = "acting:untraced";

fn task_grant(shared: &Shared, task: TaskId) -> Option<String> {
    let own = match shared.tasks.try_borrow() {
        Ok(tasks) => tasks.get(&task).and_then(|scope| scope.grant.clone()),
        Err(_) => Some(UNTRACED_GRANT.to_string()),
    };
    own.or_else(|| match shared.inherited.try_borrow() {
        Ok(inherited) => inherited.get(&task).cloned(),
        Err(_) => Some(UNTRACED_GRANT.to_string()),
    })
}

pub(crate) fn inherit_grant(
    shared: &Shared,
    parent: Option<TaskId>,
    child: TaskId,
    kind: TaskKind,
) {
    if kind == TaskKind::Handler {
        return;
    }
    let Some(grant) = parent.and_then(|parent| task_grant(shared, parent)) else {
        return;
    };
    shared.inherited.borrow_mut().insert(child, grant);
}

pub(crate) fn expired_limit(shared: &Shared) -> Option<Duration> {
    let task = current_task(shared)?;
    let tasks = shared.tasks.borrow();
    let scope = tasks.get(&task)?;
    (shared.executor.now() >= scope.deadline?).then_some(action_limit(scope.key))
}

pub(crate) fn current_deadline(shared: &Shared) -> Option<Duration> {
    let task = current_task(shared)?;
    shared.tasks.borrow().get(&task)?.deadline
}

fn action_limit(key: bool) -> Duration {
    if key {
        KEY_TIME_LIMIT
    } else {
        ACTION_TIME_LIMIT
    }
}

pub(crate) fn at_load(shared: &Shared) -> bool {
    matches!(shared.executor.current(), Some((_, TaskKind::TopLevel)))
}

pub(crate) fn loaded_from(shared: &Shared) -> &'static str {
    match shared.confined {
        Some(_) => "the client script",
        None => paneflow_home::INIT_LUA_FILE_NAME,
    }
}

pub(crate) fn loaded_error(lua: &Lua, what: &str) -> mlua::Error {
    let loaded = shared(lua).map_or(paneflow_home::INIT_LUA_FILE_NAME, |shared| {
        loaded_from(&shared)
    });
    located(
        lua,
        format!(
            "{what} can only be called while {loaded} loads, not from an action, a handler or a timer"
        ),
    )
}

pub(crate) fn source_of(lua: &Lua) -> String {
    error::location(lua)
        .trim_end()
        .trim_end_matches(':')
        .to_string()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn string_field(table: &Table, key: &str) -> Result<Option<String>, String> {
    match table.get::<LuaValue>(key) {
        Ok(LuaValue::Nil) => Ok(None),
        Ok(LuaValue::String(text)) => Ok(Some(text.to_string_lossy())),
        Ok(other) => Err(format!(
            "{key} must be a string, not a {}",
            other.type_name()
        )),
        Err(error) => Err(error::describe(&error)),
    }
}

struct ArgumentSpec {
    schema: Value,
    labels: Vec<String>,
}

fn type_schema(kind: &str) -> Option<Value> {
    match kind {
        "any" => Some(json!({})),
        "string" | "number" | "integer" | "boolean" | "object" | "array" => {
            Some(json!({"type": kind}))
        }
        _ => None,
    }
}

pub(crate) fn argument_schema(lua: &Lua, value: LuaValue) -> Result<Value, String> {
    argument_spec(lua, value).map(|spec| spec.schema)
}

fn argument_spec(lua: &Lua, value: LuaValue) -> Result<ArgumentSpec, String> {
    let table = match value {
        LuaValue::Nil => {
            return Ok(ArgumentSpec {
                schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
                labels: Vec::new(),
            });
        }
        LuaValue::Table(table) => table,
        other => {
            return Err(format!(
                "args must be a table of argument names, not a {}",
                other.type_name()
            ));
        }
    };
    let mut entries: Vec<(String, LuaValue)> = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(|error| error::describe(&error))?;
        let LuaValue::String(key) = key else {
            return Err(format!(
                "args must be keyed by argument names, not by a {}",
                key.type_name()
            ));
        };
        entries.push((key.to_string_lossy(), value));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut labels = Vec::new();
    for (key, value) in entries {
        let (name, mut optional) = match key.strip_suffix('?') {
            Some(name) => (name.to_string(), true),
            None => (key.clone(), false),
        };
        if name.is_empty() {
            return Err("an argument needs a name".to_string());
        }
        let schema = match &value {
            LuaValue::String(kind) => {
                let kind = kind.to_string_lossy();
                let (kind, marked) = match kind.strip_suffix('?') {
                    Some(kind) => (kind.to_string(), true),
                    None => (kind, false),
                };
                optional |= marked;
                type_schema(&kind).ok_or_else(|| {
                    format!(
                        "argument {name}: '{kind}' is not a type; use one of {}, with a trailing ? for an optional argument, or a table with a type key",
                        ARGUMENT_TYPES.join(", ")
                    )
                })?
            }
            LuaValue::Table(schema)
                if !schema
                    .get::<LuaValue>("type")
                    .is_ok_and(|kind| kind.is_nil()) =>
            {
                to_json(lua, &value).map_err(|message| format!("argument {name}: {message}"))?
            }
            other => {
                return Err(format!(
                    "argument {name}: give a type name such as \"string\" or a JSON Schema table with a type key, not a {}",
                    other.type_name()
                ));
            }
        };
        let unsupported = paneflow_api::schema::unsupported_keywords(&schema);
        if !unsupported.is_empty() {
            return Err(format!(
                "argument {name}: the schema uses keywords Paneflow does not check: {}",
                unsupported.join(", ")
            ));
        }
        labels.push(if optional {
            format!("{name}?")
        } else {
            name.clone()
        });
        if !optional {
            required.push(Value::String(name.clone()));
        }
        properties.insert(name, schema);
    }
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }
    schema.insert("additionalProperties".into(), json!(false));
    Ok(ArgumentSpec {
        schema: Value::Object(schema),
        labels,
    })
}

fn takes(labels: &[String]) -> String {
    if labels.is_empty() {
        "the action takes no arguments".to_string()
    } else {
        format!("the action takes {}", labels.join(", "))
    }
}

pub(crate) fn check_arguments(action: &ActionDef, args: &Value) -> Result<(), String> {
    let Value::Object(given) = args else {
        return Err(format!(
            "the arguments must be an object of named fields; {}",
            takes(&action.labels)
        ));
    };
    let schema = &action.summary.args;
    let properties = schema["properties"].as_object();
    if let Some(unknown) = given
        .keys()
        .find(|key| !properties.is_some_and(|known| known.contains_key(*key)))
    {
        return Err(format!(
            "no argument named \"{unknown}\"; {}",
            takes(&action.labels)
        ));
    }
    if let Some(missing) = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|name| !given.contains_key(*name))
    {
        return Err(format!(
            "missing argument \"{missing}\"; {}",
            takes(&action.labels)
        ));
    }
    paneflow_api::schema::validate(schema, args).map_err(|violation| violation.message)
}

fn declare(lua: &Lua, spec: LuaValue) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.action"));
    }
    crate::isolated::count_declaration(lua, &shared)?;
    let source = source_of(lua);
    let LuaValue::Table(spec) = spec else {
        shared.config.report(
            Severity::Error,
            &source,
            format!(
                "paneflow.action takes a table such as {{ name = \"dev_layout\", title = \"Dev layout\", run = function(ctx, args) end }}, not a {}",
                spec.type_name()
            ),
        );
        return Ok(LuaValue::Nil);
    };
    match parse_action(lua, &spec, &source) {
        Ok(action) => {
            let name = action.summary.name.clone();
            let mut actions = shared.config.actions.borrow_mut();
            if let Some(previous) = actions.iter().position(|held| held.summary.name == name) {
                let earlier = actions.remove(previous).summary.source.clone();
                drop(actions);
                shared.config.report(
                    Severity::Warning,
                    &source,
                    format!(
                        "the action {name} is declared again; this declaration replaces the one at {earlier}"
                    ),
                );
                actions = shared.config.actions.borrow_mut();
            }
            actions.push(Rc::new(action));
            Ok(LuaValue::Boolean(true))
        }
        Err(message) => {
            shared.config.report(Severity::Error, &source, message);
            Ok(LuaValue::Nil)
        }
    }
}

fn parse_action(lua: &Lua, spec: &Table, source: &str) -> Result<ActionDef, String> {
    let name = string_field(spec, "name")
        .map_err(|message| format!("paneflow.action: {message}"))?
        .ok_or("paneflow.action: name is required")?;
    if !valid_name(&name) {
        return Err(format!(
            "paneflow.action: '{name}' is not an action name; use lowercase letters, digits and underscores, without dots"
        ));
    }
    let field = |key: &str| {
        string_field(spec, key).map_err(|message| format!("paneflow.action {name}: {message}"))
    };
    let title = field("title")?.ok_or(format!("paneflow.action {name}: title is required"))?;
    let description = field("description")?;
    let category = field("category")?.unwrap_or_else(|| DEFAULT_CATEGORY.to_string());
    let run = match spec.get::<LuaValue>("run") {
        Ok(LuaValue::Function(run)) => run,
        Ok(LuaValue::Nil) => return Err(format!("paneflow.action {name}: run is required")),
        Ok(other) => {
            return Err(format!(
                "paneflow.action {name}: run must be a function, not a {}",
                other.type_name()
            ));
        }
        Err(error) => return Err(error::describe(&error)),
    };
    let keywords = match spec.get::<LuaValue>("keywords") {
        Ok(LuaValue::Nil) => Vec::new(),
        Ok(LuaValue::Table(list)) => {
            let mut keywords = Vec::new();
            for item in list.sequence_values::<LuaValue>() {
                match item {
                    Ok(LuaValue::String(word)) => keywords.push(word.to_string_lossy()),
                    _ => {
                        return Err(format!(
                            "paneflow.action {name}: keywords must be a list of strings"
                        ));
                    }
                }
            }
            keywords
        }
        _ => {
            return Err(format!(
                "paneflow.action {name}: keywords must be a list of strings"
            ));
        }
    };
    let agents = match spec.get::<LuaValue>("agents") {
        Ok(LuaValue::Nil) => false,
        Ok(LuaValue::Boolean(flag)) => flag,
        _ => {
            return Err(format!(
                "paneflow.action {name}: agents must be true or false"
            ));
        }
    };
    let repeats = match spec.get::<LuaValue>("repeats") {
        Ok(LuaValue::Nil) => None,
        Ok(LuaValue::Boolean(flag)) => Some(flag),
        _ => {
            return Err(format!(
                "paneflow.action {name}: repeats must be true or false"
            ));
        }
    };
    let arguments = spec
        .get::<LuaValue>("args")
        .map_err(|error| error::describe(&error))
        .and_then(|args| argument_spec(lua, args))
        .map_err(|message| format!("paneflow.action {name}: {message}"))?;
    Ok(ActionDef {
        summary: ActionSummary {
            name,
            title,
            description,
            category,
            keywords,
            args: arguments.schema,
            agents,
            repeats,
            source: source.to_string(),
        },
        labels: arguments.labels,
        run,
    })
}

fn bind(lua: &Lua, (key, target, args): (LuaValue, LuaValue, LuaValue)) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.bind"));
    }
    crate::isolated::count_declaration(lua, &shared)?;
    let source = source_of(lua);
    let refuse = |message: String| {
        shared.config.report(Severity::Error, &source, message);
        Ok(LuaValue::Nil)
    };
    let key = match key {
        LuaValue::String(key) if !key.to_string_lossy().trim().is_empty() => {
            key.to_string_lossy().trim().to_string()
        }
        other => {
            return refuse(format!(
                "paneflow.bind: the key must be a string such as \"ctrl-alt-d\", not a {}",
                other.type_name()
            ));
        }
    };
    let written = WrittenKeys::parse(&key);
    let (action, function) = match target {
        LuaValue::String(name) => (name.to_string_lossy(), None),
        LuaValue::Function(_) if written.mode.is_some() => {
            return refuse(format!(
                "paneflow.bind({key}, function): a key of a mode binds an action name, not a function; define the function as an action with paneflow.action{{ name = ..., title = ..., run = ... }} and bind its name"
            ));
        }
        LuaValue::Function(function) => (FORWARD_KEY.to_string(), Some(function)),
        other => {
            return refuse(format!(
                "paneflow.bind({key}): the second argument must be an action name or a function, not a {}",
                other.type_name()
            ));
        }
    };
    let args = match args {
        LuaValue::Nil => None,
        _ if function.is_some() => {
            return refuse(format!(
                "paneflow.bind({key}, function): a function takes no arguments of its own; it receives ctx and the key"
            ));
        }
        LuaValue::Table(_) => match to_json(lua, &args) {
            Ok(Value::Object(map)) => Some(map),
            Ok(Value::Array(items)) if items.is_empty() => Some(Map::new()),
            Ok(_) => {
                return refuse(format!(
                    "paneflow.bind({key}): the arguments must be a table of named fields"
                ));
            }
            Err(message) => return refuse(format!("paneflow.bind({key}): {message}")),
        },
        other => {
            return refuse(format!(
                "paneflow.bind({key}): the arguments must be a table, not a {}",
                other.type_name()
            ));
        }
    };
    let mut replaced = None;
    shared.config.bindings.borrow_mut().retain(|held| {
        let gives_way = held.is_on(&written) && (function.is_none() || held.row.function.is_none());
        if gives_way {
            replaced = Some(held.row.source.clone());
        }
        !gives_way
    });
    if let Some(earlier) = replaced {
        shared.config.report_about(
            Severity::Warning,
            &source,
            format!("{key} is bound again; this binding replaces the one at {earlier}"),
            About::binding(&action, &written),
        );
    }
    let function = function.map(|function| {
        let mut functions = shared.config.functions.borrow_mut();
        functions.push(function);
        functions.len() - 1
    });
    shared.config.bindings.borrow_mut().push(BindingDef {
        row: KeyBindingRow {
            key,
            keys: written.keys.clone(),
            mode: written.mode.clone(),
            action,
            args,
            source,
            target: if function.is_some() {
                BindingTarget::Function
            } else {
                BindingTarget::Builtin
            },
            function,
            of_the_client: shared.confined.is_some(),
        },
        written,
    });
    Ok(LuaValue::Boolean(true))
}

fn same_keys(one: &WrittenKeys, other: &WrittenKeys) -> bool {
    one.mode == other.mode
        && one.keys.len() == other.keys.len()
        && one
            .keys
            .iter()
            .zip(&other.keys)
            .all(|(one, other)| one.eq_ignore_ascii_case(other))
}

struct Removal {
    key: String,
    action: Option<String>,
    mode: Option<String>,
    function: Option<Function>,
}

fn whole_mode(name: String) -> Result<Removal, String> {
    if !is_a_mode_name(&name) {
        return Err(not_a_mode_name(&name));
    }
    Ok(Removal {
        key: String::new(),
        action: None,
        mode: Some(name),
        function: None,
    })
}

fn not_a_mode_name(name: &str) -> String {
    format!(
        "'{name}' is not a mode name; use lowercase letters, digits, underscores and hyphens, and not root"
    )
}

fn parse_removal(key: LuaValue, action: Option<String>) -> Result<Removal, String> {
    match key {
        LuaValue::String(key) => Ok(Removal {
            key: key.to_string_lossy().trim().to_string(),
            action,
            mode: None,
            function: None,
        }),
        LuaValue::Table(table) => {
            let mode = string_field(&table, "mode")?;
            let Some(key) = string_field(&table, "key")? else {
                return match (mode, action) {
                    (Some(mode), None) => whole_mode(mode),
                    (Some(_), Some(_)) => Err(
                        "a whole mode is removed without an action name; to take one action off a key, write the key as \"resize/left\"".into(),
                    ),
                    (None, _) => Err(
                        "give a key, a table such as { mode = \"resize\" }, or a binding from paneflow.bindings()".into(),
                    ),
                };
            };
            let function = match table.get::<LuaValue>("fn") {
                Ok(LuaValue::Function(function)) => Some(function),
                _ => None,
            };
            Ok(Removal {
                key: mode.map_or(key.clone(), |mode| format!("{mode}/{key}")),
                action: string_field(&table, "action")?,
                mode: None,
                function,
            })
        }
        other => Err(format!(
            "the key must be a string or a table, not a {}",
            other.type_name()
        )),
    }
}

fn unbind(lua: &Lua, (key, action): (LuaValue, Option<String>)) -> mlua::Result<bool> {
    let shared = shared(lua)?;
    if !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.unbind"));
    }
    crate::isolated::count_declaration(lua, &shared)?;
    let source = source_of(lua);
    let Removal {
        key,
        action,
        mode,
        function,
    } = parse_removal(key, action)
        .map_err(|message| located(lua, format!("paneflow.unbind: {message}")))?;
    let config = &shared.config;
    let written = WrittenKeys::parse(&key);
    let removes = |held: &BindingDef| match (&mode, &function) {
        (Some(mode), _) => held.row.mode.as_ref() == Some(mode),
        (None, Some(function)) => held
            .row
            .function
            .is_some_and(|index| config.functions.borrow()[index] == *function),
        (None, None) => {
            held.is_on(&written) && action.as_ref().is_none_or(|name| *name == held.row.action)
        }
    };
    let mut removed_one = false;
    config.bindings.borrow_mut().retain(|held| {
        let removed = removes(held);
        removed_one |= removed;
        !removed
    });
    if function.is_some() {
        return Ok(removed_one);
    }
    let mut unbound = config.unbound.borrow_mut();
    if let Some(mode) = &mode {
        let mut modes = config.modes.borrow_mut();
        let declared = modes.len();
        modes.retain(|held| held.name != *mode);
        removed_one |= modes.len() != declared;
        unbound.retain(|held| {
            held.mode.as_ref() != Some(mode)
                && WrittenKeys::parse(&held.key).mode.as_ref() != Some(mode)
        });
    } else {
        unbound.retain(|held| {
            held.mode.is_some()
                || held.action != action
                || !same_keys(&WrittenKeys::parse(&held.key), &written)
        });
    }
    unbound.push(UnboundKey {
        key,
        action,
        mode,
        source,
        removed_one,
    });
    Ok(true)
}

fn declare_mode(lua: &Lua, (name, options): (LuaValue, LuaValue)) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.mode"));
    }
    crate::isolated::count_declaration(lua, &shared)?;
    let source = source_of(lua);
    match parse_mode(name, options) {
        Ok((name, exclusive)) => {
            let mut modes = shared.config.modes.borrow_mut();
            modes.retain(|held| held.name != name);
            modes.push(DeclaredMode {
                name,
                exclusive,
                source,
            });
            Ok(LuaValue::Boolean(true))
        }
        Err(message) => {
            shared.config.report(
                Severity::Error,
                &source,
                format!("paneflow.mode: {message}"),
            );
            Ok(LuaValue::Nil)
        }
    }
}

fn parse_mode(name: LuaValue, options: LuaValue) -> Result<(String, bool), String> {
    let name = match name {
        LuaValue::String(name) => name.to_string_lossy(),
        other => {
            return Err(format!(
                "the name must be a string, not a {}",
                other.type_name()
            ));
        }
    };
    if !is_a_mode_name(&name) {
        return Err(not_a_mode_name(&name));
    }
    let mut exclusive = false;
    match options {
        LuaValue::Nil => {}
        LuaValue::Table(options) => {
            for option in options.pairs::<String, LuaValue>() {
                match option.map_err(|error| error::describe(&error))? {
                    (key, LuaValue::Boolean(flag)) if key == "exclusive" => exclusive = flag,
                    (key, _) if key == "exclusive" => {
                        return Err("exclusive must be true or false".into());
                    }
                    (key, _) => {
                        return Err(format!("no option named '{key}'; a mode takes exclusive"));
                    }
                }
            }
        }
        other => {
            return Err(format!(
                "the options must be a table, not a {}",
                other.type_name()
            ));
        }
    }
    Ok((name, exclusive))
}

fn modes(lua: &Lua, (): ()) -> mlua::Result<Table> {
    let shared = shared(lua)?;
    let mut known: Vec<DeclaredMode> = shared.config.modes.borrow().clone();
    for binding in shared.config.bindings.borrow().iter() {
        if let Some(name) = &binding.row.mode
            && !known.iter().any(|mode| mode.name == *name)
        {
            known.push(DeclaredMode {
                name: name.clone(),
                exclusive: false,
                source: binding.row.source.clone(),
            });
        }
    }
    known.sort_by(|one, other| one.name.cmp(&other.name));
    let list = lua.create_table()?;
    for mode in known {
        let row = lua.create_table()?;
        row.set("name", mode.name)?;
        row.set("exclusive", mode.exclusive)?;
        row.set("source", mode.source)?;
        list.raw_push(row)?;
    }
    list.set_metatable(Some(lua.array_metatable()))?;
    Ok(list)
}

#[derive(Default)]
struct BindingFilter {
    key: Option<WrittenKeys>,
    mode: Option<String>,
    action: Option<String>,
}

impl BindingFilter {
    fn parse(filter: Option<Table>) -> Result<Self, String> {
        let Some(filter) = filter else {
            return Ok(Self::default());
        };
        for field in filter.pairs::<String, LuaValue>() {
            let (field, _) = field.map_err(|error| error::describe(&error))?;
            if !["key", "mode", "action"].contains(&field.as_str()) {
                return Err(format!(
                    "no field named '{field}'; filter by key, mode or action"
                ));
            }
        }
        Ok(Self {
            key: string_field(&filter, "key")?.map(|key| WrittenKeys::parse(&key)),
            mode: string_field(&filter, "mode")?,
            action: string_field(&filter, "action")?,
        })
    }

    fn keeps(&self, binding: &BindingDef) -> bool {
        let on_the_key = self.key.as_ref().is_none_or(|key| {
            let mode = key.mode.clone().or_else(|| binding.written.mode.clone());
            let key = WrittenKeys {
                mode,
                keys: key.keys.clone(),
            };
            binding.is_on(&key)
        });
        on_the_key
            && self
                .mode
                .as_ref()
                .is_none_or(|mode| binding.row.mode.as_ref() == Some(mode))
            && self
                .action
                .as_ref()
                .is_none_or(|action| binding.row.action == *action)
    }
}

fn bindings(lua: &Lua, filter: Option<Table>) -> mlua::Result<Table> {
    let shared = shared(lua)?;
    let filter = BindingFilter::parse(filter)
        .map_err(|message| located(lua, format!("paneflow.bindings: {message}")))?;
    let list = lua.create_table()?;
    for binding in shared.config.bindings.borrow().iter() {
        if !filter.keeps(binding) {
            continue;
        }
        let row = lua.create_table()?;
        let key = match &binding.row.mode {
            Some(mode) => &binding.row.key[mode.len() + 1..],
            None => binding.row.key.as_str(),
        };
        row.set("key", key)?;
        row.set("mode", binding.row.mode.as_deref())?;
        row.set("action", binding.row.action.as_str())?;
        if let Some(args) = &binding.row.args {
            row.set("args", to_lua(lua, &Value::Object(args.clone()))?)?;
        }
        if let Some(index) = binding.row.function {
            row.set("fn", &shared.config.functions.borrow()[index])?;
        }
        row.set("source", binding.row.source.as_str())?;
        list.raw_push(row)?;
    }
    list.set_metatable(Some(lua.array_metatable()))?;
    Ok(list)
}

pub(crate) fn scope_table(lua: &Lua, scope: &TaskScope) -> mlua::Result<Table> {
    let table = crate::runtime::context_table(lua, &scope.ids, &scope.origin)?;
    table.set("client_id", scope.client_id.as_deref())?;
    table.set("server", scope.server.as_deref())?;
    Ok(table)
}

fn arguments_of(lua: &Lua, args: &LuaValue) -> Result<Value, String> {
    match args {
        LuaValue::Nil => Ok(Value::Object(Map::new())),
        LuaValue::Table(_) => match to_json(lua, args)? {
            Value::Array(items) if items.is_empty() => Ok(Value::Object(Map::new())),
            value => Ok(value),
        },
        other => Err(format!(
            "the arguments must be a table, not a {}",
            other.type_name()
        )),
    }
}

pub(crate) async fn call_action(
    lua: &Lua,
    shared: &Rc<Shared>,
    action: &ActionDef,
    args: Value,
) -> Result<Option<Value>, String> {
    check_arguments(action, &args)?;
    let scope = current_task(shared)
        .and_then(|task| shared.tasks.borrow().get(&task).cloned())
        .unwrap_or_default();
    let ctx = scope_table(lua, &scope).map_err(|error| error::describe(&error))?;
    let args = to_lua(lua, &args).map_err(|error| error::describe(&error))?;
    let run =
        crate::isolated::shielded(lua, &action.run).map_err(|error| error::describe(&error))?;
    let called = crate::profile::placed(
        shared,
        crate::profile::place_of(&action.run),
        run.call_async::<MultiValue>((ctx, args)),
    );
    let callback = format!("action {}", action.summary.name);
    let returned = crate::profile::measured(shared, callback, called)
        .await
        .map_err(|error| match error::halt_of(&error) {
            Some(halt) => halt.to_string(),
            None => error::describe(&error),
        })?;
    match returned.into_iter().next() {
        None | Some(LuaValue::Nil) | Some(LuaValue::Boolean(true)) => Ok(None),
        Some(value) => to_json(lua, &value).map(Some).map_err(|message| {
            format!("the action returned a value that cannot be encoded as JSON: {message}")
        }),
    }
}

fn nil_and(lua: &Lua, message: String) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_iter([
        LuaValue::Nil,
        LuaValue::String(lua.create_string(message)?),
    ]))
}

async fn invoke(lua: Lua, (name, args): (String, LuaValue)) -> mlua::Result<MultiValue> {
    let shared = shared(&lua)?;
    let args = match arguments_of(&lua, &args) {
        Ok(args) => args,
        Err(message) => return nil_and(&lua, format!("paneflow.invoke {name}: {message}")),
    };
    let task = current_task(&shared);
    let depth = task
        .and_then(|task| shared.tasks.borrow().get(&task).map(|scope| scope.depth))
        .unwrap_or(0);
    if depth >= MAX_INVOKE_DEPTH {
        return nil_and(
            &lua,
            format!(
                "paneflow.invoke {name}: actions nest at most {MAX_INVOKE_DEPTH} deep; this call would be deeper"
            ),
        );
    }
    if let Some(action) = shared.config.action(&name) {
        let opened = task.is_some_and(|task| open_caller_scope(&shared, task));
        let caller = task.and_then(|task| {
            shared.tasks.borrow_mut().get_mut(&task).map(|scope| {
                scope.depth += 1;
                scope.action.replace(ActionLabel::of(&action))
            })
        });
        let result = call_action(&lua, &shared, &action, args).await;
        if let Some(caller) = caller
            && let Some(task) = task
            && let Some(scope) = shared.tasks.borrow_mut().get_mut(&task)
        {
            scope.depth = scope.depth.saturating_sub(1);
            scope.action = caller;
        }
        if opened && let Some(task) = task {
            shared.tasks.borrow_mut().remove(&task);
        }
        return match result {
            Ok(Some(value)) => Ok(MultiValue::from_iter([to_lua(&lua, &value)?])),
            Ok(None) => Ok(MultiValue::from_iter([LuaValue::Boolean(true)])),
            Err(message) => nil_and(&lua, message),
        };
    }
    if shared.serving {
        return nil_and(
            &lua,
            format!("paneflow.invoke: no action named '{name}' in this configuration"),
        );
    }
    let scope = task
        .and_then(|task| shared.tasks.borrow().get(&task).cloned())
        .unwrap_or_else(|| TaskScope {
            ids: shared.context.borrow().clone(),
            origin: "script".to_string(),
            ..TaskScope::default()
        });
    let params = json!({
        "name": name,
        "args": args,
        "ctx": serde_json::to_value(InvokeContext {
            origin: Some("script".to_string()),
            surface_id: scope.ids.surface_id,
            pane_id: scope.ids.pane_id,
            tab_id: scope.ids.tab_id,
            workspace_id: scope.ids.workspace_id,
            client_id: scope.client_id.clone(),
            ..InvokeContext::default()
        })
        .unwrap_or_else(|_| json!({})),
    });
    let backend = shared.backend.clone();
    let answer = shared
        .executor
        .offload("invoke", move || backend.call("action.invoke", params))
        .await;
    match answer {
        Some(Ok(reply)) => match reply.get("result") {
            Some(value) if !value.is_null() => Ok(MultiValue::from_iter([to_lua(&lua, value)?])),
            _ => Ok(MultiValue::from_iter([LuaValue::Boolean(true)])),
        },
        Some(Err(error)) => nil_and(&lua, error.message),
        None => nil_and(
            &lua,
            format!("paneflow.invoke {name}: no thread could be started for the call"),
        ),
    }
}

fn queue_target(options: LuaValue) -> Result<QueueTarget, String> {
    const EXPECTED: &str = "give client_id, workspace_id or surface_id, and only one of them";
    let options = match options {
        LuaValue::Nil => return Ok(QueueTarget::Asker),
        LuaValue::Table(options) => options,
        other => {
            return Err(format!(
                "the options must be a table, not a {}",
                other.type_name()
            ));
        }
    };
    let mut target = QueueTarget::Asker;
    for option in options.pairs::<String, LuaValue>() {
        let (name, value) = option.map_err(|error| error::describe(&error))?;
        if target != QueueTarget::Asker {
            return Err(EXPECTED.to_string());
        }
        let id = value.as_integer().and_then(|id| u64::try_from(id).ok());
        target = match (name.as_str(), &value, id) {
            ("client_id", LuaValue::String(client), _) => {
                QueueTarget::Client(client.to_string_lossy())
            }
            ("workspace_id", _, Some(id)) => QueueTarget::Workspace(id),
            ("surface_id", _, Some(id)) => QueueTarget::Surface(id),
            _ => return Err(EXPECTED.to_string()),
        };
    }
    Ok(target)
}

async fn queue(
    lua: Lua,
    (name, args, options): (String, LuaValue, LuaValue),
) -> mlua::Result<MultiValue> {
    let shared = shared(&lua)?;
    let refuse =
        |message: String| located(&lua, format!("paneflow.client.queue {name}: {message}"));
    let args = match arguments_of(&lua, &args).map_err(&refuse)? {
        Value::Object(args) if args.is_empty() => None,
        Value::Object(args) => Some(args),
        _ => return Err(refuse("the arguments must be named fields".to_string())),
    };
    let queued = Queued {
        name: name.clone(),
        args,
        target: queue_target(options).map_err(&refuse)?,
    };
    let grant = current_grant(&shared);
    if queued.target == QueueTarget::Asker {
        let backend = shared.backend.clone();
        let asked = grant.clone();
        let attached = shared
            .executor
            .offload("window", move || backend.window_attached(asked.as_deref()))
            .await
            .unwrap_or(false);
        if !attached {
            return Err(refuse(
                "no Paneflow window is attached to run built-in actions; pass client_id to name a client"
                    .to_string(),
            ));
        }
    }
    let (backend, asked, checked) = (shared.backend.clone(), grant.clone(), queued.clone());
    let answer = shared
        .executor
        .offload("client", move || {
            backend.check_queue(&checked, asked.as_deref())
        })
        .await;
    if let Some(Err(message)) = answer {
        return Err(refuse(message));
    }
    let task = current_task(&shared);
    let full = shared.confined.is_some()
        && task.is_some_and(|task| {
            shared
                .tasks
                .borrow()
                .get(&task)
                .is_some_and(|scope| scope.queue.len() >= crate::isolated::MAX_QUEUED)
        });
    if full {
        return Err(refuse(format!(
            "one function queues at most {} actions",
            crate::isolated::MAX_QUEUED
        )));
    }
    let waits = task.is_some_and(|task| {
        shared
            .tasks
            .borrow_mut()
            .get_mut(&task)
            .filter(|scope| !scope.dispatches_at_once)
            .map(|scope| scope.queue.push(queued.clone()))
            .is_some()
    });
    if waits {
        return Ok(MultiValue::from_iter([LuaValue::Boolean(true)]));
    }
    let backend = shared.backend.clone();
    let answer = shared
        .executor
        .offload("dispatch", move || backend.queue(queued, grant.as_deref()))
        .await;
    match answer {
        Some(Ok(())) => Ok(MultiValue::from_iter([LuaValue::Boolean(true)])),
        Some(Err(error)) => nil_and(&lua, error.message),
        None => nil_and(&lua, "no thread could be started for the call".to_string()),
    }
}

fn servers(lua: &Lua, (): ()) -> mlua::Result<Table> {
    let shared = shared(lua)?;
    let names = current_task(&shared)
        .and_then(|task| {
            let tasks = shared.tasks.borrow();
            let scope = tasks.get(&task)?;
            scope.client_id.as_ref()?;
            Some(
                scope
                    .servers
                    .iter()
                    .map(|server| server.name.clone())
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_default();
    lua.create_sequence_from(names)
}

fn server(lua: &Lua, name: String) -> mlua::Result<Table> {
    let shared = shared(lua)?;
    let found = current_task(&shared).and_then(|task| {
        let tasks = shared.tasks.borrow();
        let scope = tasks.get(&task)?;
        let server = scope.servers.iter().find(|server| server.name == name)?;
        Some((scope.client_id.clone()?, server.id.clone()))
    });
    let Some((client_id, id)) = found else {
        return Err(located(
            lua,
            format!(
                "paneflow.client.server: the client that started this action is connected to no other server named '{name}'"
            ),
        ));
    };
    let call = lua.create_async_function(move |lua, (method, args): (String, LuaValue)| {
        call_server(lua, client_id.clone(), id.clone(), method, args)
    })?;
    let guard: Function = lua.named_registry_value(crate::guard::REGISTRY_KEY)?;
    let table = lua.create_table()?;
    table.set("name", name)?;
    table.set(
        "call",
        crate::guard::guarded(&guard, "paneflow.client.server call", call)?,
    )?;
    Ok(table)
}

async fn call_server(
    lua: Lua,
    client_id: String,
    server: String,
    method: String,
    args: LuaValue,
) -> mlua::Result<MultiValue> {
    let shared = shared(&lua)?;
    let args = match arguments_of(&lua, &args) {
        Ok(args) => args,
        Err(message) => return nil_and(&lua, format!("{method}: {message}")),
    };
    let backend = shared.backend.clone();
    let answer = shared
        .executor
        .offload("server", move || {
            backend.call_server(&client_id, &server, &method, args)
        })
        .await;
    match answer {
        Some(Ok(result)) => Ok(MultiValue::from_iter([to_lua(&lua, &result)?])),
        Some(Err(error)) => nil_and(&lua, error.message),
        None => nil_and(&lua, "no thread could be started for the call".to_string()),
    }
}

pub(crate) fn install(lua: &Lua, paneflow: &Table, guard: &Function) -> mlua::Result<()> {
    let action = lua.create_table()?;
    let metatable = lua.create_table()?;
    let plain: Function = lua.named_registry_value(crate::guard::PLAIN_KEY)?;
    let call = lua.create_function(|lua, (_, spec): (LuaValue, LuaValue)| declare(lua, spec))?;
    metatable.set("__call", plain.call::<Function>(call)?)?;
    action.set_metatable(Some(metatable))?;
    paneflow.set("action", action)?;
    paneflow.set("bind", lua.create_function(bind)?)?;
    paneflow.set("unbind", lua.create_function(unbind)?)?;
    paneflow.set("bindings", lua.create_function(bindings)?)?;
    paneflow.set("mode", lua.create_function(declare_mode)?)?;
    paneflow.set("modes", lua.create_function(modes)?)?;
    let invoke = lua.create_async_function(invoke)?;
    paneflow.set(
        "invoke",
        crate::guard::guarded(guard, "paneflow.invoke", invoke)?,
    )?;
    let client = lua.create_table()?;
    let queue = lua.create_async_function(queue)?;
    client.set(
        "queue",
        crate::guard::guarded(guard, "paneflow.client.queue", queue)?,
    )?;
    client.set("server", lua.create_function(server)?)?;
    client.set("servers", lua.create_function(servers)?)?;
    paneflow.set("client", client)?;
    Ok(())
}

pub(crate) struct Deadline<F> {
    future: Pin<Box<F>>,
    shared: Rc<Shared>,
    task: TaskId,
    armed: Option<(Duration, crate::executor::Sleep)>,
    surface: Option<(Arc<ActionLifetime>, Duration)>,
}

impl<F: Future> Future for Deadline<F> {
    type Output = Option<F::Output>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        if self
            .surface
            .as_ref()
            .is_some_and(|(lifetime, _)| !lifetime.watch(context.waker()))
        {
            return Poll::Ready(None);
        }
        if let Poll::Ready(value) = self.future.as_mut().poll(context) {
            return Poll::Ready(Some(value));
        }
        let configured = self
            .shared
            .tasks
            .borrow()
            .get(&self.task)
            .and_then(|scope| scope.deadline);
        let at = self.surface.as_ref().map_or(configured, |(_, end)| {
            Some(configured.map_or(*end, |configured| configured.min(*end)))
        });
        let Some(at) = at else {
            self.armed = None;
            return Poll::Pending;
        };
        if self.armed.as_ref().is_none_or(|(armed, _)| *armed != at) {
            let sleep = self.shared.executor.sleep_until(at);
            self.armed = Some((at, sleep));
        }
        let expired = self
            .armed
            .as_mut()
            .is_some_and(|(_, sleep)| Pin::new(sleep).poll(context).is_ready());
        if expired {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

pub(crate) struct PausedDeadline {
    shared: Rc<Shared>,
    task: TaskId,
    remaining: Duration,
}

impl PausedDeadline {
    pub(crate) fn pause(shared: &Rc<Shared>) -> Option<Self> {
        let task = current_task(shared)?;
        let mut tasks = shared.tasks.borrow_mut();
        let scope = tasks.get_mut(&task)?;
        let at = scope.deadline.take()?;
        Some(Self {
            shared: shared.clone(),
            task,
            remaining: at.saturating_sub(shared.executor.now()),
        })
    }
}

impl Drop for PausedDeadline {
    fn drop(&mut self) {
        let resumed = self.shared.executor.now() + self.remaining;
        if let Some(scope) = self.shared.tasks.borrow_mut().get_mut(&self.task) {
            scope.deadline = Some(resumed);
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ActionFailure {
    pub message: String,
    pub timeout: bool,
}

pub type ActionResult = Result<Option<Value>, ActionFailure>;

pub type Reply = Box<dyn FnOnce(ActionResult) + Send>;

pub fn timeout_message(name: &str) -> String {
    timeout_after(name, ACTION_TIME_LIMIT)
}

fn timeout_after(name: &str, limit: Duration) -> String {
    stopped_after(&format!("the action {name}"), limit)
}

fn stopped_after(what: &str, limit: Duration) -> String {
    format!("timeout: {what} was stopped after {} s", limit.as_secs())
}

pub(crate) fn spawn_action(
    lua: &Lua,
    shared: &Rc<Shared>,
    name: String,
    args: Value,
    context: InvokeContext,
    reply: Reply,
    mode: ActionMode,
) {
    let Some(action) = shared.config.action(&name) else {
        reply(Err(ActionFailure {
            message: format!("no action named '{name}'"),
            timeout: false,
        }));
        return;
    };
    spawn(
        lua,
        shared,
        Work::Action(action, args),
        context,
        reply,
        mode,
    );
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KeyPress {
    pub event: ClientKey,
    pub keybinding: String,
    pub physical_keybinding: String,
    pub prefix: Vec<String>,
}

impl KeyPress {
    fn table(&self, lua: &Lua) -> mlua::Result<Table> {
        let table = match lua.to_value(&self.event)? {
            LuaValue::Table(table) => table,
            _ => lua.create_table()?,
        };
        table.set("keybinding", self.keybinding.as_str())?;
        table.set("physical_keybinding", self.physical_keybinding.as_str())?;
        if !self.prefix.is_empty() {
            table.set("prefix", self.prefix.clone())?;
        }
        Ok(table)
    }
}

pub(crate) fn spawn_function(
    lua: &Lua,
    shared: &Rc<Shared>,
    index: usize,
    press: KeyPress,
    context: InvokeContext,
    reply: Reply,
) {
    let Some(function) = shared.config.function(index) else {
        reply(Err(ActionFailure {
            message: format!("no function is bound to {}", press.keybinding),
            timeout: false,
        }));
        return;
    };
    let work = Work::Function(function, Box::new(press));
    spawn(lua, shared, work, context, reply, ActionMode::Key);
}

enum Work {
    Action(Rc<ActionDef>, Value),
    Function(Function, Box<KeyPress>),
}

impl Work {
    fn label(&self) -> Option<ActionLabel> {
        match self {
            Self::Action(action, _) => Some(ActionLabel::of(action)),
            Self::Function(..) => None,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Action(action, _) => format!("the action {}", action.summary.name),
            Self::Function(_, press) => {
                let keys: Vec<_> = press
                    .prefix
                    .iter()
                    .chain([&press.keybinding])
                    .map(String::as_str)
                    .collect();
                format!("the function bound to {}", keys.join(">"))
            }
        }
    }

    async fn run(self, lua: &Lua, shared: &Rc<Shared>) -> Result<Option<Value>, String> {
        match self {
            Self::Action(action, args) => call_action(lua, shared, &action, args).await,
            Self::Function(function, press) => call_function(lua, shared, &function, &press).await,
        }
    }
}

async fn call_function(
    lua: &Lua,
    shared: &Rc<Shared>,
    function: &Function,
    press: &KeyPress,
) -> Result<Option<Value>, String> {
    let scope = current_task(shared)
        .and_then(|task| shared.tasks.borrow().get(&task).cloned())
        .unwrap_or_default();
    let ctx = scope_table(lua, &scope).map_err(|error| error::describe(&error))?;
    let event = press.table(lua).map_err(|error| error::describe(&error))?;
    let run = crate::isolated::shielded(lua, function).map_err(|error| error::describe(&error))?;
    let called = crate::profile::placed(
        shared,
        crate::profile::place_of(function),
        run.call_async::<LuaValue>((ctx, event)),
    );
    let callback = format!("key {}", press.keybinding);
    match crate::profile::measured(shared, callback, called).await {
        Ok(LuaValue::Nil | LuaValue::Boolean(false)) => Ok(None),
        Ok(_) => Ok(Some(Value::Bool(true))),
        Err(error) => Err(match error::halt_of(&error) {
            Some(halt) => halt.to_string(),
            None => error::describe(&error),
        }),
    }
}

fn spawn(
    lua: &Lua,
    shared: &Rc<Shared>,
    work: Work,
    context: InvokeContext,
    reply: Reply,
    mode: ActionMode,
) {
    let key = matches!(mode, ActionMode::Key);
    let surface = match mode {
        ActionMode::Scoped(lifetime) => Some(lifetime),
        ActionMode::Normal | ActionMode::Key => None,
    };
    let lua = lua.weak();
    let task_shared = shared.clone();
    let executor = shared.executor.clone();
    executor.clone().spawn(TaskKind::Action, async move {
        let shared = task_shared;
        let lua = lua.upgrade();
        let Some(task) = current_task(&shared) else {
            return;
        };
        let limit = surface
            .as_ref()
            .map_or_else(|| action_limit(key), |lifetime| lifetime.remaining());
        let deadline = executor.now() + limit;
        shared.tasks.borrow_mut().insert(
            task,
            TaskScope {
                ids: PaneContext {
                    surface_id: context.surface_id,
                    pane_id: context.pane_id,
                    slot_id: None,
                    tab_id: context.tab_id,
                    workspace_id: context.workspace_id,
                },
                action: work.label(),
                origin: context.origin.clone().unwrap_or_else(|| "api".to_string()),
                client_id: context.client_id.clone(),
                grant: context.grant.clone(),
                deadline: Some(deadline),
                key,
                depth: 1,
                queue: Vec::new(),
                server: context.server.clone(),
                servers: context.servers.clone(),
                dispatches_at_once: false,
                agent: (context.origin.as_deref() == Some("agent"))
                    .then(|| context.agent.clone())
                    .flatten(),
            },
        );
        let what = work.describe();
        let run = {
            let lua = lua.clone();
            let shared = shared.clone();
            async move { work.run(&lua, &shared).await }
        };
        let outcome = Deadline {
            future: Box::pin(run),
            shared: shared.clone(),
            task,
            armed: None,
            surface: surface
                .as_ref()
                .map(|lifetime| (Arc::clone(lifetime), deadline)),
        }
        .await;
        let scope = shared.tasks.borrow_mut().remove(&task);
        let late = scope
            .as_ref()
            .and_then(|scope| scope.deadline)
            .is_some_and(|deadline| executor.now() >= deadline);
        let revoked = || surface.as_ref().is_some_and(|lifetime| !lifetime.active());
        let outcome = if (key && late) || revoked() {
            None
        } else {
            outcome
        };
        let result = match outcome {
            Some(Ok(value)) => {
                let (queue, grant) = scope
                    .map(|scope| (scope.queue, scope.grant))
                    .unwrap_or_default();
                for queued in queue {
                    if revoked() {
                        break;
                    }
                    let backend = shared.backend.clone();
                    let grant = grant.clone();
                    let answer = executor
                        .offload("dispatch", move || backend.queue(queued, grant.as_deref()))
                        .await;
                    if let Some(Err(error)) = answer {
                        shared.sink.report(&format!(
                            "{what} queued a built-in action that failed: {}",
                            error.message
                        ));
                    }
                }
                if revoked() {
                    Err(surface_action_ended())
                } else {
                    Ok(value)
                }
            }
            Some(Err(message)) => Err(ActionFailure {
                timeout: message.starts_with("timeout:"),
                message,
            }),
            None if surface.is_some() => Err(surface_action_ended()),
            None => Err(ActionFailure {
                message: stopped_after(&what, limit),
                timeout: true,
            }),
        };
        reply(result);
    });
}

fn surface_action_ended() -> ActionFailure {
    ActionFailure {
        message: "the surface action ended".into(),
        timeout: false,
    }
}

pub fn deadline_error(lua: &Lua) -> mlua::Error {
    deadline_error_after(lua, ACTION_TIME_LIMIT)
}

pub(crate) fn deadline_error_after(lua: &Lua, limit: Duration) -> mlua::Error {
    mlua::Error::RuntimeError(format!(
        "{}timeout: the action ran for more than {} s",
        error::location(lua),
        limit.as_secs()
    ))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadReport {
    pub ok: bool,
    pub error: Option<String>,
    pub actions: Vec<ActionSummary>,
    pub keymap: Keymap,
    pub problems: Vec<ConfigProblem>,
    pub handlers: usize,
    pub timers: usize,
    pub required: Vec<PathBuf>,
    pub settings: Vec<crate::settings::DeclaredSetting>,
    pub hosts: crate::hosts::DeclaredHosts,
    pub plugins: Vec<crate::plugins::Declaration>,
}

impl LoadReport {
    pub fn has_errors(&self) -> bool {
        self.problems
            .iter()
            .any(|problem| problem.severity == Severity::Error)
    }
}

pub(crate) fn report(shared: &Shared, error: Option<String>) -> LoadReport {
    if shared.confined.is_some() {
        shared.config.forget_actions();
    }
    shared.config.finalize();
    shared.hosts.summarize(&shared.config);
    let mut problems = shared.config.problems();
    if let Some(message) = &error {
        problems.push(problem_from_message(Severity::Error, message));
    }
    LoadReport {
        ok: error.is_none(),
        error,
        actions: shared.config.summaries(),
        keymap: shared.config.keymap(),
        problems,
        handlers: shared.events.handler_count(),
        timers: shared.timers.active(),
        required: shared.required.borrow().clone(),
        settings: shared.settings.declared(),
        hosts: shared.hosts.declared(),
        plugins: shared.plugins.borrow().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_location_splits_into_its_file_and_line() {
        assert_eq!(
            split_location("init.lua:12:"),
            (Some("init.lua".to_string()), Some(12))
        );
        assert_eq!(
            split_location("lua/dev.lua:3"),
            (Some("lua/dev.lua".to_string()), Some(3))
        );
        assert_eq!(split_location(""), (None, None));
        let problem = problem_from_message(Severity::Error, "init.lua:7: unexpected symbol");
        assert_eq!(problem.file.as_deref(), Some("init.lua"));
        assert_eq!(problem.line, Some(7));
        assert_eq!(problem.message, "unexpected symbol");
    }

    #[test]
    fn names_are_lowercase_letters_digits_and_underscores() {
        assert!(valid_name("dev_layout2"));
        assert!(!valid_name("Dev"));
        assert!(!valid_name("dev.layout"));
        assert!(!valid_name("dev-layout"));
        assert!(!valid_name(""));
    }

    #[test]
    fn keys_compare_with_either_separator_and_any_case() {
        let same = |one, other| same_keys(&WrittenKeys::parse(one), &WrittenKeys::parse(other));
        assert!(same("Ctrl+Alt+D", "ctrl-alt-d"));
        assert!(same("Ctrl+Nope", "ctrl+nope"));
        assert!(!same("ctrl-alt-d", "ctrl-d"));
        assert!(same("Ctrl+B>C", "ctrl-b>c"));
        assert!(!same("ctrl-b", "ctrl-b>c"));
        assert!(!same("resize/left", "left"));
    }
}
