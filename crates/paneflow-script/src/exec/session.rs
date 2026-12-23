use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};
use serde_json::{Map, Value, json};

use crate::error::located;
use crate::options::{self, nil_and, one};
use crate::runtime::{Backend, shared};

const WHAT: &str = "paneflow.exec.session";
const OPTIONS: &[&str] = &[
    "surface_id",
    "cwd",
    "env",
    "interactive",
    "max_bytes",
    "timeout",
];
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_MAX_BYTES: usize = 1024 * 1024;
const MOST_BYTES: i64 = i32::MAX as i64;
const FIRST_POLL: Duration = Duration::from_millis(20);
const LONGEST_POLL: Duration = Duration::from_millis(250);
const STOP_PATIENCE: Duration = Duration::from_secs(5);
const COLUMNS: u16 = 200;
const ROWS: u16 = 50;

struct Request {
    argv: Vec<String>,
    surface: Option<u64>,
    cwd: Option<String>,
    variables: Map<String, Value>,
    #[cfg(unix)]
    interactive: bool,
    max_bytes: usize,
    timeout: Duration,
    grant: Option<String>,
}

struct Output {
    code: Option<i64>,
    text: String,
    timed_out: bool,
    truncated: bool,
}

fn option(options: Option<&Table>, name: &str) -> mlua::Result<LuaValue> {
    options.map_or(Ok(LuaValue::Nil), |options| options.get(name))
}

fn variables(lua: &Lua, given: LuaValue) -> mlua::Result<Map<String, Value>> {
    let mut variables = Map::from_iter([
        ("PAGER".to_string(), json!("cat")),
        ("GIT_PAGER".to_string(), json!("cat")),
    ]);
    let given = match given {
        LuaValue::Nil => return Ok(variables),
        LuaValue::Table(given) => given,
        other => {
            return Err(located(
                lua,
                format!("{WHAT}: env must be a table, not a {}", other.type_name()),
            ));
        }
    };
    for pair in given.pairs::<LuaValue, LuaValue>() {
        let (name, value) = pair?;
        match (&name, &value) {
            (LuaValue::String(_), LuaValue::String(_) | LuaValue::Integer(_)) => {
                variables.insert(name.to_string()?, Value::String(value.to_string()?));
            }
            _ => {
                return Err(located(
                    lua,
                    format!("{WHAT}: env must map variable names to strings"),
                ));
            }
        }
    }
    Ok(variables)
}

fn request(lua: &Lua, argv: LuaValue, given: LuaValue) -> mlua::Result<Request> {
    let argv = super::argument_list(lua, WHAT, argv)?;
    let given = options::table(lua, WHAT, given, OPTIONS)?;
    let given = given.as_ref();
    let shared = shared(lua)?;
    let surface = match option(given, "surface_id")? {
        LuaValue::Nil => {
            crate::config::current_ids(&shared)
                .unwrap_or_else(|| shared.context.borrow().clone())
                .surface_id
        }
        LuaValue::Integer(surface) if surface >= 0 => u64::try_from(surface).ok(),
        _ => {
            return Err(located(
                lua,
                format!("{WHAT}: surface_id must be the number of a terminal"),
            ));
        }
    };
    let max_bytes = match option(given, "max_bytes")? {
        LuaValue::Nil => DEFAULT_MAX_BYTES,
        LuaValue::Integer(count) if (1..=MOST_BYTES).contains(&count) => {
            usize::try_from(count).unwrap_or(usize::MAX)
        }
        _ => {
            return Err(located(
                lua,
                format!("{WHAT}: max_bytes must be a whole number from 1 to {MOST_BYTES}"),
            ));
        }
    };
    let timeout = match option(given, "timeout")? {
        LuaValue::Nil => DEFAULT_TIMEOUT,
        LuaValue::Integer(seconds) => crate::timers::duration(lua, WHAT, seconds as f64)?,
        LuaValue::Number(seconds) => crate::timers::duration(lua, WHAT, seconds)?,
        _ => {
            return Err(located(
                lua,
                format!("{WHAT}: timeout must be a number of seconds"),
            ));
        }
    };
    let interactive = options::flag(lua, WHAT, given, "interactive")?;
    #[cfg(not(unix))]
    let _ = interactive;
    Ok(Request {
        argv,
        surface,
        cwd: options::string(lua, WHAT, given, "cwd")?,
        variables: variables(lua, option(given, "env")?)?,
        #[cfg(unix)]
        interactive,
        max_bytes,
        timeout,
        grant: crate::config::current_grant(&shared),
    })
}

fn folder_of(backend: &dyn Backend, request: &Request) -> Result<Option<String>, String> {
    let Some(surface) = request.surface else {
        return Ok(None);
    };
    let call = |method: &str, params: Value| {
        backend
            .call_granted(method, params, request.grant.as_deref())
            .map_err(|error| error.message)
    };
    let status = call("surface.status", json!({"surface_id": surface}))?;
    let Some(session) = status["session"].as_str() else {
        return Ok(None);
    };
    let session = call("session.inspect", json!({"session": session}))?;
    Ok(["current_cwd", "cwd"]
        .iter()
        .find_map(|key| session[*key].as_str())
        .map(str::to_string))
}

#[cfg(unix)]
fn launch(request: &Request, _cwd: &str) -> Result<(String, Vec<String>), String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| paneflow_process::is_posix_capture_shell(shell))
        .unwrap_or_else(|| "/bin/sh".to_string());
    let mut args = vec!["-l".to_string()];
    if request.interactive {
        args.push("-i".to_string());
    }
    args.push("-c".to_string());
    if shell.ends_with("fish") {
        args.push("exec $argv".to_string());
    } else {
        args.push("exec \"$@\"".to_string());
        args.push("paneflow".to_string());
    }
    args.extend(request.argv.iter().cloned());
    Ok((shell, args))
}

#[cfg(not(unix))]
fn launch(request: &Request, cwd: &str) -> Result<(String, Vec<String>), String> {
    let path = request
        .variables
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .and_then(|(_, value)| value.as_str())
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    let program = super::resolve_program(&request.argv[0], path, std::path::Path::new(cwd))?;
    Ok((
        program.to_string_lossy().into_owned(),
        request.argv[1..].to_vec(),
    ))
}

struct Session<'a> {
    backend: &'a dyn Backend,
    id: String,
}

impl Session<'_> {
    fn call(&self, method: &str, mut params: Value) -> Result<Value, String> {
        params["session"] = json!(self.id);
        self.backend
            .call(method, params)
            .map_err(|error| error.message)
    }

    fn state(&self) -> Result<Value, String> {
        Ok(self.call("session.inspect", json!({}))?["lifecycle"].take())
    }

    fn stop(&self) {
        let _ = self.call("session.stop", json!({}));
        let deadline = Instant::now() + STOP_PATIENCE;
        while self.state().is_ok_and(|state| is_running(&state)) && Instant::now() < deadline {
            std::thread::sleep(FIRST_POLL);
        }
    }

    fn text(&self, max_bytes: usize) -> Result<(String, bool), String> {
        let mut text = String::new();
        let mut complete = true;
        let mut from = 0;
        while text.len() <= max_bytes {
            let frame = self.call("session.text", json!({"from": from}))?;
            text.push_str(frame["text"].as_str().unwrap_or_default());
            complete &= frame["complete"].as_bool().unwrap_or(true);
            let total = frame["total_bytes"].as_u64().unwrap_or(0);
            match frame["next_offset"].as_u64() {
                Some(next) if next > from && next < total => from = next,
                _ => break,
            }
        }
        let mut text = text.trim_end().to_string();
        let mut truncated = !complete;
        if text.len() > max_bytes {
            text.truncate(text.floor_char_boundary(max_bytes));
            truncated = true;
        }
        Ok((text, truncated))
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.state().is_ok_and(|state| is_running(&state)) {
            self.stop();
        }
        let _ = self.call("session.remove", json!({}));
    }
}

fn is_running(state: &Value) -> bool {
    matches!(state["state"].as_str(), Some("starting" | "running"))
}

fn finished(
    session: &Session<'_>,
    request: &Request,
    cancelled: &AtomicBool,
) -> Result<Option<Value>, String> {
    let deadline = Instant::now().checked_add(request.timeout);
    let mut pause = FIRST_POLL;
    loop {
        let state = session.state()?;
        if !is_running(&state) {
            return Ok(Some(state));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("stopped".to_string());
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            session.stop();
            return Ok(None);
        }
        let left = deadline.map_or(pause, |deadline| deadline.saturating_duration_since(now));
        std::thread::sleep(pause.min(left));
        pause = (pause * 3 / 2).min(LONGEST_POLL);
    }
}

fn run(
    backend: &dyn Backend,
    request: &Request,
    fallback: Option<PathBuf>,
    cancelled: &AtomicBool,
) -> Result<Output, String> {
    let shown = match &request.cwd {
        Some(cwd) => Some(cwd.clone()),
        None => folder_of(backend, request)?,
    };
    let cwd = shown
        .or_else(|| fallback.map(|cwd| cwd.to_string_lossy().into_owned()))
        .ok_or("no directory to run in: give cwd")?;
    let (program, args) = launch(request, &cwd)?;
    if cancelled.load(Ordering::Acquire) {
        return Err("stopped".to_string());
    }
    let created = backend
        .call_granted(
            "session.create",
            json!({
                "cwd": cwd,
                "shell": program,
                "args": args,
                "env": request.variables,
                "cols": COLUMNS,
                "rows": ROWS,
                "title": request.argv[0],
            }),
            request.grant.as_deref(),
        )
        .map_err(|error| error.message)?;
    let session = Session {
        backend,
        id: created["session"]
            .as_str()
            .ok_or("the server named no session")?
            .to_string(),
    };
    let state = finished(&session, request, cancelled)?;
    let code = match &state {
        None => None,
        Some(state) if state["state"] == "exited" => {
            state["code"].as_i64().filter(|_| state["signal"].is_null())
        }
        Some(state) => {
            let reason = state["reason"]
                .as_str()
                .or(state["state"].as_str())
                .unwrap_or("the session was lost");
            return Err(format!("{}: {reason}", request.argv[0]));
        }
    };
    let (text, truncated) = session.text(request.max_bytes)?;
    Ok(Output {
        code,
        text,
        timed_out: state.is_none(),
        truncated,
    })
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn session(lua: Lua, (argv, given): (LuaValue, LuaValue)) -> mlua::Result<MultiValue> {
    let request = request(&lua, argv, given)?;
    let shared = shared(&lua)?;
    let fallback = if shared.serving {
        std::env::home_dir()
    } else {
        std::env::current_dir().ok()
    };
    let backend = shared.backend.clone();
    let cancel = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let cancelled = cancel.0.clone();
    let output = shared
        .executor
        .offload("session", move || {
            run(backend.as_ref(), &request, fallback, &cancelled)
        })
        .await;
    drop(cancel);
    let output = match output {
        Some(Ok(output)) => output,
        Some(Err(message)) => return nil_and(&lua, message),
        None => return nil_and(&lua, "no thread could be started to run the program"),
    };
    let table = lua.create_table()?;
    table.set("code", output.code)?;
    table.set("ok", output.code == Some(0))?;
    table.set("output", output.text)?;
    table.set("timed_out", output.timed_out)?;
    table.set("truncated", output.truncated)?;
    Ok(one(LuaValue::Table(table)))
}

async fn login_path(lua: Lua, (): ()) -> mlua::Result<MultiValue> {
    let shared = shared(&lua)?;
    let found = shared
        .executor
        .offload("login-path", paneflow_process::login_path)
        .await;
    match found {
        Some(Ok(path)) => Ok(one(LuaValue::String(lua.create_string(path)?))),
        Some(Err(message)) => nil_and(&lua, message),
        None => nil_and(&lua, "no thread could be started to read the login path"),
    }
}

pub(super) fn install(lua: &Lua, exec: &Table, guard: &Function) -> mlua::Result<()> {
    let session = lua.create_async_function(session)?;
    exec.set("session", crate::guard::guarded(guard, WHAT, session)?)?;
    let login_path = lua.create_async_function(login_path)?;
    exec.set(
        "login_path",
        crate::guard::guarded(guard, "paneflow.exec.login_path", login_path)?,
    )
}
