use std::cell::Cell;
use std::ffi::{CStr, c_int, c_void};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use mlua::{Function, Lua, StdLib, Table, ffi};

use crate::error::{Halt, INTERNAL_CHUNK, located};
use crate::runtime::{Level, Options, Shared, Sink, shared};

pub const MEMORY_LIMIT: usize = 16 * 1024 * 1024;
pub const SLICE_LIMIT: Duration = Duration::from_secs(2);
const HOOK_INSTRUCTIONS: c_int = 100;
pub const MAX_TIMERS: usize = 32;
pub const MAX_HANDLERS: usize = 64;
pub const MAX_DECLARATIONS: usize = 2000;
pub const MAX_QUEUED: usize = 64;
pub const MAX_JSON_VALUES: usize = 100_000;
pub const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_JSON_TEXT_BYTES: usize = 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
pub const INBOX_CAPACITY: usize = 256;
pub const SHORTEST_WAIT: Duration = Duration::from_millis(10);
pub const STACK_BYTES: usize = 16 * 1024 * 1024;
const SHIELD_KEY: &str = "paneflow.shield";
const MAX_LOG_BYTES: usize = 4096;
const LOGS_PER_WINDOW: usize = 200;
const LOG_WINDOW: Duration = Duration::from_secs(60);
const BUSY_WINDOW: Duration = Duration::from_secs(60);
const BUSY_LIMIT: Duration = Duration::from_secs(20);

const REMOVED_GLOBALS: &[&str] = &[
    "collectgarbage",
    "dofile",
    "load",
    "loadfile",
    "loadstring",
    "module",
    "print",
    "require",
    "newproxy",
    "warn",
];

pub(crate) fn libraries() -> StdLib {
    StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH | StdLib::COROUTINE
}

pub(crate) fn confine(options: &mut Options) {
    options.serving = true;
    options.memory_limit = Some(MEMORY_LIMIT);
    options.deadline = Some(SLICE_LIMIT);
    options.script_dir = None;
    options.lua_dir = None;
    options.config_root = None;
    options.sink = Arc::new(QuietSink {
        sink: options.sink.clone(),
        window: Mutex::new((Instant::now(), 0)),
    });
}

fn stop_reason(shared: &Shared) -> Option<&'static CStr> {
    if shared.halted() {
        return Some(c"interrupted");
    }
    if crate::config::expired_limit(shared).is_some() {
        return Some(c"timeout: the function ran for too long");
    }
    (shared.executor.ran_without_waiting() > SLICE_LIMIT)
        .then_some(c"timeout: the Lua code ran for more than 2 s without waiting")
}

pub(crate) fn within_limits(lua: &Lua) -> mlua::Result<()> {
    match stop_reason(&*shared(lua)?) {
        Some(reason) => Err(located(lua, reason.to_string_lossy())),
        None => Ok(()),
    }
}

static WATCHED: u8 = 0;

fn watched_key() -> *const c_void {
    (&raw const WATCHED).cast()
}

unsafe extern "C-unwind" fn watch(state: *mut ffi::lua_State, _: *mut ffi::lua_Debug) {
    unsafe {
        ffi::lua_rawgetp(state, ffi::LUA_REGISTRYINDEX, watched_key());
        let shared = ffi::lua_touserdata(state, -1).cast::<Shared>().as_ref();
        ffi::lua_pop(state, 1);
        if let Some(reason) = shared.and_then(stop_reason) {
            ffi::luaL_where(state, 0);
            ffi::lua_pushstring(state, reason.as_ptr());
            ffi::lua_concat(state, 2);
            ffi::lua_error(state);
        }
    }
}

pub(crate) fn install_hook(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<()> {
    let watched = Rc::as_ptr(shared).cast_mut().cast::<c_void>();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            ffi::lua_pushlightuserdata(state, watched);
            ffi::lua_rawsetp(state, ffi::LUA_REGISTRYINDEX, watched_key());
            ffi::lua_sethook(
                state,
                Some(watch),
                ffi::LUA_MASKCALL | ffi::LUA_MASKCOUNT,
                HOOK_INSTRUCTIONS,
            );
        })
    }
}

pub(crate) fn restrict(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    for name in REMOVED_GLOBALS {
        globals.raw_remove(*name)?;
    }
    globals.get::<Table>("string")?.raw_remove("dump")
}

const BOUNDED_LIBRARY: &str = r##"
local plain = ...
local pcall, pack, unpack = pcall, table.pack, table.unpack
local type, error, select, rep, tointeger, maxinteger = type, error, select, string.rep, math.tointeger, math.maxinteger

local function whole(name, position, value)
  local integer = tointeger(value)
  if not integer then
    error("bad argument #" .. position .. " to '" .. name .. "' (an integer is expected)", 3)
  end
  return integer
end

for _, name in ipairs({ "find", "match", "gsub" }) do
  string[name] = plain(string[name])
end
local gmatch = plain(string.gmatch)
string.gmatch = function(...)
  return plain(gmatch(...))
end

local function shield(call)
  return function(...)
    local results = pack(pcall(call, ...))
    if results[1] then
      return unpack(results, 2, results.n)
    end
    error(results[2], 0)
  end
end

for _, name in ipairs({ "create", "wrap" }) do
  local make = coroutine[name]
  coroutine[name] = function(call)
    if type(call) == "function" then
      call = shield(call)
    end
    return make(call)
  end
end

xpcall = function(call, handler, ...)
  local results = pack(pcall(call, ...))
  if results[1] then
    return unpack(results, 1, results.n)
  end
  local handled = pack(pcall(handler, results[2]))
  return false, unpack(handled, 2, handled.n)
end

string.rep = function(text, count, separator)
  if text == "" and (separator == nil or separator == "") then
    return ""
  end
  return rep(text, count, separator)
end

local sort = table.sort
table.sort = function(list, before)
  return sort(list, before or function(a, b)
    return a < b
  end)
end

table.insert = function(list, ...)
  local given = select("#", ...)
  local after = #list + 1
  if given == 1 then
    list[after] = (...)
  elseif given == 2 then
    local position, value = ...
    position = whole("insert", 2, position)
    if position < 1 or position > after then
      error("bad argument #2 to 'insert' (position out of bounds)", 2)
    end
    for index = after, position + 1, -1 do
      list[index] = list[index - 1]
    end
    list[position] = value
  else
    error("wrong number of arguments to 'insert'", 2)
  end
end

table.remove = function(list, position)
  local size = #list
  if position == nil then
    position = size
  else
    position = whole("remove", 2, position)
    if position ~= size and (position < 1 or position > size + 1) then
      error("bad argument #2 to 'remove' (position out of bounds)", 2)
    end
  end
  local removed = list[position]
  while position < size do
    list[position] = list[position + 1]
    position = position + 1
  end
  list[position] = nil
  return removed
end

table.move = function(from, first, last, target, into)
  first, last, target = whole("move", 2, first), whole("move", 3, last), whole("move", 4, target)
  into = into or from
  if last < first then
    return into
  end
  if first <= 0 and last >= maxinteger + first then
    error("bad argument #3 to 'move' (too many elements to move)", 2)
  end
  if target > maxinteger - (last - first + 1) + 1 then
    error("bad argument #4 to 'move' (destination wrap around)", 2)
  end
  if target > last or target <= first or into ~= from then
    for offset = 0, last - first do
      into[target + offset] = from[first + offset]
    end
  else
    for offset = last - first, 0, -1 do
      into[target + offset] = from[first + offset]
    end
  end
  return into
end

return shield
"##;

pub(crate) fn install_library(lua: &Lua, plain: &Function) -> mlua::Result<()> {
    crate::library::install_patterns(lua, &lua.globals().get::<Table>("string")?)?;
    let shield: Function = lua
        .load(BOUNDED_LIBRARY)
        .set_name(format!("={INTERNAL_CHUNK}"))
        .call(plain)?;
    lua.set_named_registry_value(SHIELD_KEY, shield)
}

pub(crate) fn shielded(lua: &Lua, function: &Function) -> mlua::Result<Function> {
    if !is_confined(lua) {
        return Ok(function.clone());
    }
    lua.named_registry_value::<Function>(SHIELD_KEY)?
        .call(function)
}

pub(crate) fn install_refusals(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    for (name, message) in [
        ("host", "hosts are declared in the server's init.lua"),
        ("plugin", "plugins are declared in the server's init.lua"),
        ("set", "settings are set in the server's init.lua"),
    ] {
        paneflow.set(
            name,
            lua.create_function(move |lua, _: mlua::MultiValue| -> mlua::Result<()> {
                Err(located(lua, format!("paneflow.{name}: {message}")))
            })?,
        )?;
    }
    Ok(())
}

pub(crate) fn count_declaration(lua: &Lua, shared: &Shared) -> mlua::Result<()> {
    let Some(confined) = &shared.confined else {
        return Ok(());
    };
    let declared = confined.declared.get() + 1;
    confined.declared.set(declared);
    if declared > MAX_DECLARATIONS {
        return Err(located(
            lua,
            format!("a client script declares at most {MAX_DECLARATIONS} keys, modes and actions"),
        ));
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Confined {
    declared: Cell<usize>,
    busy: Cell<(Duration, Duration)>,
    pub listening: Arc<AtomicBool>,
}

impl Confined {
    pub fn hears(&self, listening: bool) {
        self.listening.store(listening, Ordering::Release);
    }

    pub fn worked(&self, started: Duration, ended: Duration) -> Option<Halt> {
        let (mut since, mut busy) = self.busy.get();
        if started.saturating_sub(since) > BUSY_WINDOW {
            (since, busy) = (started, Duration::ZERO);
        }
        busy += ended.saturating_sub(started);
        self.busy.set((since, busy));
        (busy > BUSY_LIMIT).then(|| {
            Halt::Fatal(format!(
                "the client script was stopped: it ran for more than {} s within {} s",
                BUSY_LIMIT.as_secs(),
                BUSY_WINDOW.as_secs()
            ))
        })
    }
}

struct QuietSink {
    sink: Arc<dyn Sink>,
    window: Mutex<(Instant, usize)>,
}

pub fn clipped(message: &str) -> String {
    if message.len() <= MAX_LOG_BYTES {
        return message.to_string();
    }
    let mut end = MAX_LOG_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", &message[..end])
}

impl QuietSink {
    fn admits(&self) -> Option<bool> {
        let mut window = self.window.lock().unwrap_or_else(PoisonError::into_inner);
        if window.0.elapsed() > LOG_WINDOW {
            *window = (Instant::now(), 0);
        }
        window.1 += 1;
        match window.1 {
            count if count <= LOGS_PER_WINDOW => Some(true),
            count if count == LOGS_PER_WINDOW + 1 => Some(false),
            _ => None,
        }
    }

    fn write(&self, message: &str, write: impl Fn(&str)) {
        match self.admits() {
            Some(true) => write(&clipped(message)),
            Some(false) => write("the script logs too much: its next messages are left out"),
            None => {}
        }
    }
}

impl Sink for QuietSink {
    fn log(&self, level: Level, message: &str) {
        self.write(message, |message| self.sink.log(level, message));
    }

    fn report(&self, message: &str) {
        self.write(message, |message| self.sink.report(message));
    }
}

pub(crate) fn is_confined(lua: &Lua) -> bool {
    shared(lua).is_ok_and(|shared| shared.confined.is_some())
}
