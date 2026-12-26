use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use clap::Args;
use paneflow_api::Catalog;
use paneflow_api::methods::config::InvokeContext;
use paneflow_api::methods::target::TargetKind;
use paneflow_api::surface_numbers::surface_typed_in;
use paneflow_script::{
    Backend, CallError, Discovery, EventFeed, FeedFrame, Level, Options, Outcome, PaneContext,
    Runtime, SessionIds, Sink,
};
use serde_json::{Map, Value, json};

use super::selector::Pane;
use super::sliced_wait::{Budget, Clock, SystemClock};
use super::{CliError, EXIT_RUNTIME, EXIT_TIMEOUT};

#[derive(Args, Debug)]
pub(super) struct DoArgs {
    #[arg(
        short = 'e',
        value_name = "CHUNK",
        help = "Run this Lua chunk instead of a file; every argument after it is a key=value pair"
    )]
    chunk: Option<String>,
    #[arg(
        value_name = "SCRIPT",
        help = "A Lua file (ends in .lua or contains a path separator), - for stdin, or an action name, then key=value pairs for paneflow.args"
    )]
    items: Vec<String>,
    #[arg(
        long,
        value_name = "JSON",
        help = "Raw JSON for paneflow.args, @path for a file, or - for stdin; replaces the key=value pairs"
    )]
    args: Option<String>,
    #[arg(long, short = 's', help = "Select the script or action's workspace")]
    session: Option<String>,
    #[arg(long, short = 'b', help = "Select the script or action's surface")]
    block: Option<String>,
    #[arg(long, value_parser = ["cli", "api", "key", "palette"], help = "Report an action origin without changing the caller's authority")]
    origin: Option<String>,
    #[arg(long, help = "Indent the JSON the script returns")]
    json: bool,
    #[arg(
        long,
        conflicts_with_all = ["session", "block"],
        help = "Hear the events of every workspace, not only the one of the pane the script runs in"
    )]
    all: bool,
    #[arg(
        long = "for",
        value_name = "DURATION",
        help = "Stop after this long and exit 0, such as 30s, 10m or 2h"
    )]
    run_for: Option<String>,
    #[arg(
        long,
        help = "Exit 1 as soon as an event handler or a timer raises an error"
    )]
    fail_fast: bool,
    #[arg(
        long,
        value_name = "MIB",
        help = "Cap the memory of the Lua state at this many MiB; no cap when absent"
    )]
    memory_limit: Option<u64>,
    #[arg(
        long,
        value_name = "SECONDS",
        help = "Stop Lua code that runs this long without waiting; no deadline when absent"
    )]
    deadline: Option<f64>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Load the script as a configuration such as init.lua and run this action from it, in this process; the worker's loaded configuration is untouched"
    )]
    action: Option<String>,
    #[arg(
        long,
        value_name = "DURATION",
        conflicts_with_all = ["chunk", "action"],
        help = "For an action name: wait at most this long, such as 30s or 10m. If the action still runs, print `running <run_id>` and exit 4; without --wait, wait until it ends"
    )]
    wait: Option<String>,
    #[arg(
        long,
        value_name = "RUN_ID",
        conflicts_with_all = ["chunk", "action", "items", "args", "session", "block", "origin"],
        help = "Keep waiting for the action run a previous `paneflow do <action> --wait` printed as `running <run_id>`; with --wait, wait at most that long"
    )]
    resume: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Script {
    File(PathBuf),
    Inline(String),
    Stdin,
    Action(String),
}

pub(super) fn is_file_target(target: &str) -> bool {
    target.ends_with(".lua") || target.contains('/') || target.contains(std::path::MAIN_SEPARATOR)
}

pub(super) fn classify(
    chunk: Option<&str>,
    items: &[String],
) -> Result<(Script, Vec<String>), CliError> {
    if let Some(chunk) = chunk {
        return Ok((Script::Inline(chunk.to_string()), items.to_vec()));
    }
    let Some((target, pairs)) = items.split_first() else {
        return Err(CliError::runtime(
            "paneflow do needs a script file, -e '<chunk>', or - to read the script from stdin",
        ));
    };
    let script = if target == "-" {
        Script::Stdin
    } else if is_file_target(target) {
        Script::File(PathBuf::from(target))
    } else {
        Script::Action(target.clone())
    };
    Ok((script, pairs.to_vec()))
}

pub(super) fn typed_pair(raw: &str) -> Value {
    if let Ok(integer) = raw.parse::<i64>() {
        return Value::from(integer);
    }
    if let Some(number) = raw
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
        .and_then(serde_json::Number::from_f64)
        && raw.chars().any(|c| c.is_ascii_digit())
    {
        return Value::Number(number);
    }
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => Value::String(raw.to_string()),
    }
}

pub(super) fn script_args(pairs: &[String], raw: Option<&str>) -> Result<Value, CliError> {
    if let Some(raw) = raw {
        if !pairs.is_empty() {
            return Err(CliError::runtime(
                "use either key=value pairs or --args, not both",
            ));
        }
        let text = match raw.strip_prefix('@') {
            Some(path) => std::fs::read_to_string(path)
                .map_err(|error| CliError::runtime(format!("cannot read {path}: {error}")))?,
            None if raw == "-" => {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|error| {
                        CliError::runtime(format!("cannot read --args from stdin: {error}"))
                    })?;
                text
            }
            None => raw.to_string(),
        };
        return serde_json::from_str(&text)
            .map_err(|error| CliError::runtime(format!("--args is not valid JSON: {error}")));
    }
    let mut args = Map::new();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| CliError::runtime(format!("'{pair}' is not a key=value pair")))?;
        args.insert(key.to_string(), typed_pair(value));
    }
    Ok(Value::Object(args))
}

pub(super) fn parse_duration(raw: &str) -> Result<Duration, CliError> {
    let raw = raw.trim();
    let split = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    let value: f64 = number.parse().map_err(|_| {
        CliError::runtime(format!("'{raw}' is not a duration such as 30s, 10m or 2h"))
    })?;
    let seconds = match unit {
        "" | "s" => value,
        "ms" => value / 1000.0,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        _ => {
            return Err(CliError::runtime(format!(
                "'{raw}' is not a duration such as 30s, 10m or 2h"
            )));
        }
    };
    Duration::try_from_secs_f64(seconds)
        .map_err(|_| CliError::runtime(format!("'{raw}' is not a duration such as 30s, 10m or 2h")))
}

struct StderrSink;

impl Sink for StderrSink {
    fn log(&self, level: Level, message: &str) {
        eprintln!("[{}] {message}", level.label());
    }

    fn report(&self, message: &str) {
        eprintln!("{message}");
    }
}

fn link_code(message: &str) -> i64 {
    let code = message
        .rsplit_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap_or_default();
    match code {
        "method_not_found" => CallError::METHOD_NOT_FOUND,
        "bad_request" => CallError::INVALID_PARAMS,
        "not_found" | "session_not_found" => -32004,
        "refused" => -32010,
        _ => CallError::UNAVAILABLE,
    }
}

fn env_id(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
}

struct EventsFeed {
    server: &'static super::server::Server,
}

impl EventFeed for EventsFeed {
    fn next(&mut self, timeout: Duration) -> FeedFrame {
        match self.server.next_frame("events.follow", timeout) {
            super::server::Frame::Data(event) if event["seq"].is_u64() => FeedFrame::Event(event),
            super::server::Frame::Data(_) | super::server::Frame::Quiet => FeedFrame::Idle,
            super::server::Frame::Restarted => FeedFrame::Resync,
            super::server::Frame::Ended(reason) => FeedFrame::Disconnected(reason),
        }
    }
}

pub(crate) struct CliBackend {
    catalog: Catalog,
    sessions: Mutex<HashMap<String, SessionIds>>,
    selected: Option<PaneContext>,
}

impl CliBackend {
    pub(crate) fn new(catalog: Catalog) -> Self {
        Self {
            catalog,
            sessions: Mutex::new(HashMap::new()),
            selected: None,
        }
    }

    fn with_context(mut self, args: &DoArgs, context: &InvokeContext) -> Self {
        if args.session.is_some() || args.block.is_some() {
            self.selected = Some(PaneContext {
                surface_id: context.surface_id,
                pane_id: context.pane_id,
                tab_id: context.tab_id,
                workspace_id: context.workspace_id,
                ..PaneContext::default()
            });
        }
        self
    }

    fn send(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let server = super::server::server()
            .map_err(|error| CallError::new(error.message, CallError::UNAVAILABLE))?;
        paneflow_ipc_client::IpcTransport::try_call(server, method, params).map_err(|error| {
            match error {
                paneflow_ipc_client::IpcCallError::Unreachable(message)
                | paneflow_ipc_client::IpcCallError::TimedOut(message) => {
                    CallError::new(message, CallError::UNAVAILABLE)
                }
                paneflow_ipc_client::IpcCallError::Busy(message)
                | paneflow_ipc_client::IpcCallError::Failed(message) => {
                    let code = link_code(&message);
                    CallError::new(message, code)
                }
            }
        })
    }

    fn refuse_a_document(&self, method: &str, params: &Value) -> Result<(), CallError> {
        let Some(surface) = surface_typed_in(method, params) else {
            return Ok(());
        };
        let described = self.send("surface.describe", json!({"surface_id": surface}))?;
        match super::send_cmd::refusal_of(&Pane::of_layout(surface), &described) {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => Err(CallError::new(refusal, CallError::INVALID_PARAMS)),
            Err(unknown) => Err(CallError::new(unknown, CallError::UNAVAILABLE)),
        }
    }

    fn context(&self, reachable: bool) -> PaneContext {
        if let Some(selected) = &self.selected {
            return selected.clone();
        }
        let surface_id = env_id("PANEFLOW_SURFACE_ID");
        let workspace_id = env_id("PANEFLOW_WORKSPACE_ID");
        let mut context = PaneContext {
            surface_id,
            workspace_id,
            ..PaneContext::default()
        };
        if let (true, Some(surface)) = (reachable, surface_id) {
            let params = workspace_id.map_or_else(|| json!({}), |id| json!({"workspace_id": id}));
            if let Ok(listed) = self.send("surface.list", params)
                && let Some(row) = listed["surfaces"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|row| row["surface_id"].as_u64() == Some(surface))
            {
                context.tab_id = row["tab_id"].as_u64();
                context.workspace_id = context.workspace_id.or(row["workspace_id"].as_u64());
            }
        }
        context
    }

    fn learn(&self, surface_id: u64, tab_id: Option<u64>, workspace_id: Option<u64>) {
        if let Ok(status) = self.send("surface.status", json!({"surface_id": surface_id}))
            && let Some(session) = status["session"].as_str()
        {
            self.sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    session.to_string(),
                    SessionIds {
                        surface_id: Some(surface_id),
                        pane_id: None,
                        tab_id,
                        workspace_id,
                    },
                );
        }
    }

    fn refresh_sessions(&self) {
        let mut queries = vec![json!({})];
        if let Some(own) = self.context(false).workspace_id {
            queries.push(json!({"workspace_id": own}));
        }
        let mut seen = HashSet::new();
        for query in queries {
            let Ok(listed) = self.send("surface.list", query) else {
                continue;
            };
            for row in listed["surfaces"].as_array().into_iter().flatten() {
                let Some(surface) = row["surface_id"].as_u64() else {
                    continue;
                };
                if seen.insert(surface) {
                    self.learn(
                        surface,
                        row["tab_id"].as_u64(),
                        row["workspace_id"].as_u64(),
                    );
                }
            }
        }
    }

    fn learn_from_result(&self, method: &str, result: &Value) {
        let created: Vec<u64> = match method {
            "surface.split" => result["surface_id"].as_u64().into_iter().collect(),
            "workspace.up" => result["surface_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect(),
            _ => Vec::new(),
        };
        for surface in created {
            self.learn(surface, None, env_id("PANEFLOW_WORKSPACE_ID"));
        }
    }
}

impl Backend for CliBackend {
    fn discover(&self) -> Discovery {
        let linked = || {
            self.catalog
                .iter()
                .map(|descriptor| descriptor.describe_from(false))
                .collect::<Vec<_>>()
        };
        match super::api_cmd::running_list_rows() {
            Ok(mut rows) => {
                for row in &mut rows {
                    if let Some(fields) = row.as_object_mut()
                        && let Some(description) = fields.get("description").cloned()
                    {
                        fields.entry("summary").or_insert(description);
                    }
                }
                let served: HashSet<String> = rows
                    .iter()
                    .filter_map(|row| row["name"].as_str().map(str::to_string))
                    .collect();
                rows.extend(linked().into_iter().filter(|row| {
                    row["name"]
                        .as_str()
                        .is_some_and(|name| !served.contains(name))
                }));
                Discovery {
                    methods: rows,
                    unavailable: None,
                    context: self.context(true),
                }
            }
            Err(_) => Discovery {
                methods: linked(),
                unavailable: None,
                context: self.context(false),
            },
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.refuse_a_document(method, &params)?;
        let result = self.send(method, params)?;
        self.learn_from_result(method, &result);
        Ok(result)
    }

    fn follow(&self) -> Result<Box<dyn EventFeed>, CallError> {
        let server = super::server::running_server().ok_or_else(|| {
            CallError::new(
                "no Paneflow server is running for this PANEFLOW_HOME",
                CallError::UNAVAILABLE,
            )
        })?;
        server
            .follow("events.follow", json!({}))
            .map(|_| Box::new(EventsFeed { server }) as Box<dyn EventFeed>)
            .map_err(|error| CallError::new(error.message, CallError::UNAVAILABLE))
    }

    fn window_attached(&self, _grant: Option<&str>) -> bool {
        false
    }

    fn resolve_session(&self, session: &str) -> Option<SessionIds> {
        let cached = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned();
        if cached.is_some() {
            return cached;
        }
        self.refresh_sessions();
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned()
    }
}

fn read_script(script: &Script) -> Result<(Vec<u8>, String, Option<PathBuf>), CliError> {
    match script {
        Script::File(path) => {
            let source = std::fs::read(path)
                .map_err(|error| CliError::runtime(format!("{}: {error}", path.display())))?;
            let dir = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => PathBuf::from("."),
            };
            Ok((source, format!("@{}", path.display()), Some(dir)))
        }
        Script::Inline(chunk) => Ok((
            chunk.clone().into_bytes(),
            "=(command line)".to_string(),
            std::env::current_dir().ok(),
        )),
        Script::Stdin => {
            let mut source = Vec::new();
            std::io::stdin()
                .read_to_end(&mut source)
                .map_err(|error| CliError::runtime(format!("cannot read stdin: {error}")))?;
            Ok((source, "=stdin".to_string(), std::env::current_dir().ok()))
        }
        Script::Action(name) => Err(CliError::runtime(format!(
            "'{name}' is an action name, which the worker runs; give a script path ending in .lua, -e '<chunk>' or - for stdin"
        ))),
    }
}

fn options(
    args: &DoArgs,
    script_dir: Option<PathBuf>,
    script_args: Value,
) -> Result<Options, CliError> {
    let mut options = Options::new(Arc::new(StderrSink));
    options.script_dir = script_dir;
    options.lua_dir = paneflow_script::stdlib::lua_dir();
    options.args = script_args;
    if let Some(origin) = &args.origin {
        options.origin.clone_from(origin);
    }
    options.all_workspaces = args.all;
    options.fail_fast = args.fail_fast;
    options.run_for = args.run_for.as_deref().map(parse_duration).transpose()?;
    options.memory_limit = args
        .memory_limit
        .map(|mib| usize::try_from(mib.saturating_mul(1024 * 1024)).unwrap_or(usize::MAX));
    options.deadline = args
        .deadline
        .map(|seconds| {
            Duration::try_from_secs_f64(seconds).map_err(|_| {
                CliError::runtime(format!("--deadline {seconds} is not a number of seconds"))
            })
        })
        .transpose()?;
    Ok(options)
}

pub(super) fn with_full_path(message: &str, path: Option<&str>) -> String {
    let Some(path) = path else {
        return message.to_string();
    };
    let Some(shortened) = message.strip_prefix("...") else {
        return message.to_string();
    };
    let Some(colon) = shortened.find(':') else {
        return message.to_string();
    };
    let (tail, rest) = shortened.split_at(colon);
    if path.ends_with(tail) {
        format!("{path}{rest}")
    } else {
        message.to_string()
    }
}

pub(super) fn script_label(chunk_name: &str) -> String {
    match chunk_name.strip_prefix('@') {
        Some(path) => std::path::Path::new(path).file_name().map_or_else(
            || path.to_string(),
            |name| name.to_string_lossy().to_string(),
        ),
        None => chunk_name
            .trim_start_matches('=')
            .trim_start_matches('(')
            .trim_end_matches(')')
            .to_string(),
    }
}

fn report_error(message: &str) -> i32 {
    eprintln!("Error: {message}");
    EXIT_RUNTIME
}

fn invoke_context() -> InvokeContext {
    InvokeContext {
        origin: Some("cli".to_string()),
        surface_id: env_id("PANEFLOW_SURFACE_ID"),
        workspace_id: env_id("PANEFLOW_WORKSPACE_ID"),
        ..Default::default()
    }
}

fn requested_context(args: &DoArgs) -> Result<InvokeContext, CliError> {
    let mut context = invoke_context();
    if let Some(origin) = &args.origin {
        context.origin = Some(origin.clone());
    }
    if let Some(block) = &args.block {
        let scope = super::run_cmd::Scope {
            session: args.session.clone(),
            window: None,
        };
        let target = scope.pick(super::server::server()?, TargetKind::Surface, block)?;
        context.surface_id = Some(
            target
                .surface_id
                .ok_or_else(|| CliError::target("the target is outside the layout"))?,
        );
        context.workspace_id = target.workspace_id;
        context.tab_id = target.tab_id;
    } else if let Some(workspace) = &args.session {
        let target =
            super::resolve_cmd::one(super::server::server()?, TargetKind::Workspace, workspace)?;
        context.workspace_id = target.workspace_id;
        context.surface_id = None;
    }
    Ok(context)
}

fn print_result(value: Option<&Value>, indent: bool) {
    if let Some(value) = value {
        let rendered = if indent {
            serde_json::to_string_pretty(value)
        } else {
            serde_json::to_string(value)
        };
        println!("{}", rendered.unwrap_or_default());
    }
}

pub(super) fn invoke_on_worker(
    name: &str,
    args: Value,
    context: paneflow_api::methods::config::InvokeContext,
) -> Result<Option<Value>, CliError> {
    let params = json!({
        "name": name,
        "args": args,
        "ctx": serde_json::to_value(context).unwrap_or_else(|_| json!({})),
    });
    let reply = super::server::call("action.invoke", params)?;
    Ok(reply
        .get("result")
        .filter(|value| !value.is_null())
        .cloned())
}

pub(super) enum RunStart {
    Invoke { name: String, args: Value },
    Resume(String),
}

pub(super) enum RunEnded {
    Done(Option<Value>),
    Running(String),
}

pub(super) fn sliced_run(
    call: &mut dyn FnMut(&str, Value) -> Result<Value, CliError>,
    clock: &dyn Clock,
    limit: Option<Duration>,
    start: RunStart,
    context: &paneflow_api::methods::config::InvokeContext,
) -> Result<RunEnded, CliError> {
    use paneflow_api::methods::config::MAX_ACTION_WAIT_MS;
    let budget = Budget::new(clock, limit, MAX_ACTION_WAIT_MS);
    let (mut reply, mut run_id) = match start {
        RunStart::Invoke { name, args } => (
            call(
                "action.invoke",
                json!({
                    "name": name,
                    "args": args,
                    "ctx": serde_json::to_value(context).unwrap_or_else(|_| json!({})),
                    "wait_ms": budget.slice_ms(),
                }),
            )?,
            None,
        ),
        RunStart::Resume(run_id) => (
            call(
                "action.wait",
                json!({"run_id": run_id, "wait_ms": budget.slice_ms()}),
            )?,
            Some(run_id),
        ),
    };
    loop {
        match reply["status"].as_str() {
            Some("running") => {
                let Some(running) = reply["run_id"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| run_id.clone())
                else {
                    return Err(CliError::runtime(
                        "the worker reported a running action without its run id",
                    ));
                };
                if budget.spent() {
                    return Ok(RunEnded::Running(running));
                }
                reply = call(
                    "action.wait",
                    json!({"run_id": running, "wait_ms": budget.slice_ms()}),
                )?;
                run_id = Some(running);
            }
            Some("rate_limited") => {
                return Err(CliError::runtime(
                    "rate limited: an agent runs at most 3 actions in a burst, then 1 per second; retry in a second",
                ));
            }
            _ => {
                return Ok(RunEnded::Done(
                    reply
                        .get("result")
                        .filter(|value| !value.is_null())
                        .cloned(),
                ));
            }
        }
    }
}

fn run_with_wait(start: RunStart, args: &DoArgs, context: &InvokeContext) -> i32 {
    let limit = match args.wait.as_deref().map(parse_duration).transpose() {
        Ok(limit) => limit,
        Err(error) => return report_error(&error.message),
    };
    let owners = match super::router::Owners::from_environment() {
        Ok(owners) => owners,
        Err(error) => return report_error(&error.message),
    };
    let clock = SystemClock::start();
    match sliced_run(
        &mut |method, params| owners.call(method, params),
        &clock,
        limit,
        start,
        context,
    ) {
        Ok(RunEnded::Done(value)) => {
            print_result(value.as_ref(), args.json);
            super::EXIT_OK
        }
        Ok(RunEnded::Running(run_id)) => {
            println!("running {run_id}");
            EXIT_TIMEOUT
        }
        Err(error) => report_error(&error.message),
    }
}

fn run_worker_action(name: &str, pairs: &[String], args: &DoArgs, context: InvokeContext) -> i32 {
    let values = match script_args(pairs, args.args.as_deref()) {
        Ok(values) => values,
        Err(error) => return report_error(&error.message),
    };
    if args.wait.is_some() {
        return run_with_wait(
            RunStart::Invoke {
                name: name.to_string(),
                args: values,
            },
            args,
            &context,
        );
    }
    match invoke_on_worker(name, values, context) {
        Ok(value) => {
            print_result(value.as_ref(), args.json);
            super::EXIT_OK
        }
        Err(error) => report_error(&error.message),
    }
}

fn run_local_action(
    action: &str,
    path: &std::path::Path,
    pairs: &[String],
    args: &DoArgs,
    context: InvokeContext,
) -> i32 {
    let values = match script_args(pairs, args.args.as_deref()) {
        Ok(values) => values,
        Err(error) => return report_error(&error.message),
    };
    let source = match std::fs::read(path) {
        Ok(source) => source,
        Err(error) => return report_error(&format!("{}: {error}", path.display())),
    };
    let root = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut options = match options(args, Some(root.clone()), json!({})) {
        Ok(options) => options,
        Err(error) => return report_error(&error.message),
    };
    options.config_root = Some(root.clone());
    options.lua_dir = Some(root.join(paneflow_home::LUA_DIR_NAME));
    options.script_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string());
    let catalog = match paneflow_api::catalog() {
        Ok(catalog) => catalog,
        Err(error) => return report_error(&error.to_string()),
    };
    let backend = Arc::new(CliBackend::new(catalog).with_context(args, &context));
    let runtime = match Runtime::new(backend, options) {
        Ok(runtime) => runtime,
        Err(message) => return report_error(&message),
    };
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().to_string(),
    );
    let chunk = match runtime.compile(&source, &format!("@{name}")) {
        Ok(chunk) => chunk,
        Err(message) => return report_error(&message),
    };
    let interrupter = runtime.interrupter();
    let _ = ctrlc::set_handler(move || interrupter.interrupt());
    if let Err(message) = runtime.attach() {
        return report_error(&message);
    }
    let report = runtime.load(chunk);
    for problem in &report.problems {
        eprintln!("{}", super::config_cmd::problem_line(problem));
    }
    if !report.ok {
        return EXIT_RUNTIME;
    }
    let outcome = runtime.run_action(action.to_string(), values, context);
    print_outcome(&outcome, args.json);
    outcome.status()
}

pub(super) fn run(args: DoArgs) -> i32 {
    if let Some(run_id) = args.resume.clone() {
        return run_with_wait(RunStart::Resume(run_id), &args, &invoke_context());
    }
    if args.chunk.is_none()
        && args.items.first().is_some_and(|item| item == "-")
        && args.args.as_deref() == Some("-")
    {
        return report_error("read the script or --args from stdin, not both");
    }
    let context = match requested_context(&args) {
        Ok(context) => context,
        Err(error) => {
            eprintln!("Error: {}", error.message);
            return error.code;
        }
    };
    match (
        classify(args.chunk.as_deref(), &args.items),
        args.action.as_deref(),
    ) {
        (Ok((Script::Action(name), pairs)), None) => {
            return run_worker_action(&name, &pairs, &args, context);
        }
        (Ok((Script::File(path), pairs)), Some(action)) => {
            return run_local_action(action, &path, &pairs, &args, context);
        }
        (Ok(_), Some(_)) => {
            return report_error(
                "--action needs a configuration file such as ~/.paneflow/init.lua",
            );
        }
        (Ok(_), None) if args.wait.is_some() => {
            return report_error(
                "--wait applies to an action of init.lua, run by its name; a script runs in this process until it ends",
            );
        }
        _ => {}
    }
    let prepared = classify(args.chunk.as_deref(), &args.items).and_then(|(script, pairs)| {
        let values = script_args(&pairs, args.args.as_deref())?;
        let (source, name, dir) = read_script(&script)?;
        Ok((source, name, dir, values))
    });
    let script_path = match classify(args.chunk.as_deref(), &args.items) {
        Ok((Script::File(path), _)) => Some(path.display().to_string()),
        _ => None,
    };
    let (source, name, dir, values) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return report_error(&error.message),
    };
    let mut options = match options(&args, dir, values) {
        Ok(options) => options,
        Err(error) => return report_error(&error.message),
    };
    options.script_name = Some(script_label(&name));
    let catalog = match paneflow_api::catalog() {
        Ok(catalog) => catalog,
        Err(error) => return report_error(&error.to_string()),
    };
    let backend = Arc::new(CliBackend::new(catalog).with_context(&args, &context));
    let runtime = match Runtime::new(backend, options) {
        Ok(runtime) => runtime,
        Err(message) => return report_error(&message),
    };
    let chunk = match runtime.compile(&source, &name) {
        Ok(chunk) => chunk,
        Err(message) => return report_error(&with_full_path(&message, script_path.as_deref())),
    };
    let interrupter = runtime.interrupter();
    let _ = ctrlc::set_handler(move || interrupter.interrupt());
    if let Err(message) = runtime.attach() {
        return report_error(&message);
    }
    let outcome = match runtime.run(chunk) {
        Outcome::Failed(message) => {
            Outcome::Failed(with_full_path(&message, script_path.as_deref()))
        }
        other => other,
    };
    print_outcome(&outcome, args.json);
    outcome.status()
}

fn print_outcome(outcome: &Outcome, indent: bool) {
    match outcome {
        Outcome::Returned(Some(value)) => {
            let rendered = if indent {
                serde_json::to_string_pretty(value)
            } else {
                serde_json::to_string(value)
            };
            println!("{}", rendered.unwrap_or_default());
        }
        Outcome::Returned(None) | Outcome::Stopped(_) => {}
        Outcome::Failed(message) => {
            eprintln!("Error: {message}");
        }
        Outcome::Interrupted => eprintln!("Error: interrupted"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_names_a_file_script_by_its_file_name_and_the_others_by_their_source() {
        assert_eq!(script_label("@/home/me/scripts/deploy.lua"), "deploy.lua");
        assert_eq!(script_label("=stdin"), "stdin");
        assert_eq!(script_label("=(command line)"), "command line");
    }

    #[test]
    fn a_path_like_argument_is_a_file_and_anything_else_an_action() {
        let items = |list: &[&str]| {
            list.iter()
                .map(|item| (*item).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            classify(None, &items(&["./deploy.lua", "n=2"])).unwrap(),
            (Script::File("./deploy.lua".into()), items(&["n=2"]))
        );
        assert_eq!(
            classify(None, &items(&["scripts/deploy"])).unwrap().0,
            Script::File("scripts/deploy".into())
        );
        assert_eq!(
            classify(None, &items(&["deploy.lua"])).unwrap().0,
            Script::File("deploy.lua".into())
        );
        assert_eq!(
            classify(None, &items(&["deploy"])).unwrap().0,
            Script::Action("deploy".into())
        );
        assert_eq!(classify(None, &items(&["-"])).unwrap().0, Script::Stdin);
        assert_eq!(
            classify(Some("return 1"), &items(&["n=2"])).unwrap(),
            (Script::Inline("return 1".into()), items(&["n=2"]))
        );
        assert!(classify(None, &[]).is_err());
        let refused = read_script(&Script::Action("deploy".into())).unwrap_err();
        assert!(
            refused.message.starts_with("'deploy' is an action name"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn pairs_are_typed_by_their_spelling_and_args_replace_them() {
        let pairs = [
            "n=2",
            "ratio=0.5",
            "on=true",
            "off=false",
            "name=x",
            "id=007x",
            "empty=",
        ]
        .map(str::to_string);
        assert_eq!(
            script_args(&pairs, None).unwrap(),
            json!({"n": 2, "ratio": 0.5, "on": true, "off": false, "name": "x", "id": "007x", "empty": ""})
        );
        assert_eq!(
            script_args(&[], Some(r#"{"list": [1, 2]}"#)).unwrap(),
            json!({"list": [1, 2]})
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("args.json");
        std::fs::write(&file, r#"{"from": "file"}"#).unwrap();
        assert_eq!(
            script_args(&[], Some(&format!("@{}", file.display()))).unwrap(),
            json!({"from": "file"})
        );
        assert!(script_args(&["n=2".to_string()], Some("{}")).is_err());
        assert!(script_args(&["oops".to_string()], None).is_err());
    }

    #[test]
    fn durations_take_a_unit_and_default_to_seconds() {
        assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("1.5").unwrap(), Duration::from_millis(1500));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5d").is_err());
    }

    #[test]
    fn a_path_lua_shortened_is_printed_in_full() {
        let path = "/home/someone/a/very/long/directory/that/lua/shortens/in/messages/script.lua";
        assert_eq!(
            with_full_path(
                "...ory/that/lua/shortens/in/messages/script.lua:2: unexpected symbol",
                Some(path)
            ),
            format!("{path}:2: unexpected symbol")
        );
        assert_eq!(
            with_full_path("short.lua:1: x", Some("short.lua")),
            "short.lua:1: x"
        );
        assert_eq!(with_full_path("...x:1: y", None), "...x:1: y");
    }

    #[test]
    fn a_script_without_limit_flags_runs_without_a_memory_cap_or_a_deadline() {
        let args = DoArgs {
            chunk: Some("return 1".into()),
            items: Vec::new(),
            args: None,
            session: None,
            block: None,
            origin: None,
            json: false,
            all: false,
            run_for: None,
            fail_fast: false,
            memory_limit: None,
            deadline: None,
            action: None,
            wait: None,
            resume: None,
        };
        let options = options(&args, None, json!({})).unwrap();
        assert_eq!(options.memory_limit, None);
        assert_eq!(options.deadline, None);
        assert_eq!(options.run_for, None);
    }

    struct ScriptedRun<'c> {
        clock: &'c super::super::sliced_wait::fake::FakeClock,
        ends_at_ms: u64,
        calls: Vec<(String, Value)>,
    }

    impl ScriptedRun<'_> {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, CliError> {
            self.calls.push((method.to_string(), params.clone()));
            if method == "action.wait" && params["run_id"] != "r1" {
                return Err(CliError::runtime("no action run r9"));
            }
            let wait = params["wait_ms"].as_u64().unwrap_or(0);
            let now = self.clock.now_ms();
            if now + wait >= self.ends_at_ms {
                self.clock.advance_ms(self.ends_at_ms.saturating_sub(now));
                return Ok(json!({"status": "done", "result": {"deployed": true}}));
            }
            self.clock.advance_ms(wait);
            Ok(json!({"status": "running", "run_id": "r1"}))
        }
    }

    fn invoke(name: &str) -> RunStart {
        RunStart::Invoke {
            name: name.to_string(),
            args: json!({}),
        }
    }

    #[test]
    fn an_action_of_forty_seconds_ends_through_waits_of_at_most_twenty_five_seconds() {
        let clock = super::super::sliced_wait::fake::FakeClock::default();
        let mut scripted = ScriptedRun {
            clock: &clock,
            ends_at_ms: 40_000,
            calls: Vec::new(),
        };
        let ended = sliced_run(
            &mut |method, params| scripted.call(method, params),
            &clock,
            Some(Duration::from_secs(60)),
            invoke("deploy"),
            &invoke_context(),
        )
        .unwrap();
        assert!(matches!(ended, RunEnded::Done(Some(ref value)) if value["deployed"] == true));
        let methods: Vec<&str> = scripted.calls.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(methods, ["action.invoke", "action.wait"]);
        for (_, params) in &scripted.calls {
            assert!(params["wait_ms"].as_u64().unwrap() <= 25_000, "{params}");
        }
        assert_eq!(scripted.calls[0].1["wait_ms"], 25_000);
        assert_eq!(scripted.calls[1].1["run_id"], "r1");
    }

    #[test]
    fn a_run_still_going_when_the_wait_passes_hands_back_its_run_id() {
        let clock = super::super::sliced_wait::fake::FakeClock::default();
        let mut scripted = ScriptedRun {
            clock: &clock,
            ends_at_ms: 5_000,
            calls: Vec::new(),
        };
        let ended = sliced_run(
            &mut |method, params| scripted.call(method, params),
            &clock,
            Some(Duration::from_secs(1)),
            invoke("deploy"),
            &invoke_context(),
        )
        .unwrap();
        assert!(matches!(ended, RunEnded::Running(ref id) if id == "r1"));
        assert_eq!(scripted.calls.len(), 1);
        assert_eq!(scripted.calls[0].1["wait_ms"], 1_000);
    }

    #[test]
    fn a_resume_without_a_wait_follows_the_run_to_its_end() {
        let clock = super::super::sliced_wait::fake::FakeClock::default();
        let mut scripted = ScriptedRun {
            clock: &clock,
            ends_at_ms: 90_000,
            calls: Vec::new(),
        };
        let ended = sliced_run(
            &mut |method, params| scripted.call(method, params),
            &clock,
            None,
            RunStart::Resume("r1".into()),
            &invoke_context(),
        )
        .unwrap();
        assert!(matches!(ended, RunEnded::Done(Some(_))));
        assert!(
            scripted
                .calls
                .iter()
                .all(|(method, params)| method == "action.wait"
                    && params["wait_ms"].as_u64().unwrap() <= 25_000)
        );
        assert_eq!(scripted.calls.len(), 4);

        let refused = sliced_run(
            &mut |method, params| scripted.call(method, params),
            &clock,
            None,
            RunStart::Resume("r9".into()),
            &invoke_context(),
        )
        .err()
        .unwrap();
        assert_eq!(refused.message, "no action run r9");
    }

    #[test]
    fn a_rate_limited_run_is_an_error() {
        let refused = sliced_run(
            &mut |_, _| Ok(json!({"status": "rate_limited"})),
            &super::super::sliced_wait::fake::FakeClock::default(),
            Some(Duration::from_secs(1)),
            invoke("deploy"),
            &invoke_context(),
        )
        .err()
        .unwrap();
        assert!(
            refused.message.starts_with("rate limited"),
            "{}",
            refused.message
        );
    }
}
