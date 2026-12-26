#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;
use std::time::Duration;

use paneflow_api::methods::config::{BindingTarget, Severity};
use paneflow_script::{FakeClock, LoadReport, SystemClock, isolated};
use serde_json::{Value, json};
use support::{FakeBackend, Harness, harness_with, returned};

fn isolated_harness() -> Harness {
    harness_with(FakeBackend::new(), |options| {
        options.isolated = true;
        options.clock = Arc::new(FakeClock::ticking(Duration::from_millis(1)));
    })
}

fn real_harness() -> Harness {
    harness_with(FakeBackend::new(), |options| {
        options.isolated = true;
        options.clock = Arc::new(SystemClock::new());
    })
}

fn load_in(harness: &Harness, source: &[u8]) -> LoadReport {
    let chunk = harness.runtime.compile(source, "@client.lua").unwrap();
    harness.runtime.attach().unwrap();
    harness.runtime.load(chunk)
}

fn load(source: &str) -> LoadReport {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(isolated::STACK_BYTES)
            .spawn_scoped(scope, || load_in(&isolated_harness(), source.as_bytes()))
            .unwrap()
            .join()
            .unwrap()
    })
}

fn value(source: &str) -> Value {
    returned(isolated_harness().run(source))
}

#[test]
fn a_client_script_reaches_no_file_no_program_no_environment_and_no_loader() {
    for name in [
        "io",
        "os",
        "package",
        "debug",
        "require",
        "load",
        "loadstring",
        "loadfile",
        "dofile",
        "module",
        "newproxy",
        "collectgarbage",
        "print",
        "warn",
        "buffer",
        "string.dump",
        "paneflow.fs",
        "paneflow.exec",
        "paneflow.lock",
        "paneflow.profile",
        "paneflow.script_dir",
        "paneflow.stop",
        "paneflow.config_dir",
    ] {
        assert_eq!(value(&format!("return {name} == nil")), true, "{name}");
    }
    for (call, said) in [
        ("paneflow.host('box', {})", "hosts are declared"),
        ("paneflow.plugin({})", "plugins are declared"),
        ("paneflow.set('a', 1)", "settings are set"),
    ] {
        let report = load(call);
        assert!(report.error.unwrap().contains(said), "{call}");
    }
    let globals = value(
        "local names = {} for name in pairs(_G) do names[#names + 1] = name end table.sort(names) return names",
    );
    assert_eq!(
        globals,
        json!([
            "_G",
            "_VERSION",
            "assert",
            "bit",
            "coroutine",
            "error",
            "getmetatable",
            "ipairs",
            "math",
            "next",
            "pairs",
            "paneflow",
            "pcall",
            "rawequal",
            "rawget",
            "rawlen",
            "rawset",
            "select",
            "setmetatable",
            "string",
            "table",
            "tonumber",
            "tostring",
            "type",
            "utf8",
            "xpcall"
        ])
    );
}

#[test]
fn compiled_bytecode_is_refused_as_a_script() {
    let lua = mlua::Lua::new();
    let compiled = lua.load("return 1").into_function().unwrap().dump(false);
    assert!(
        isolated_harness()
            .runtime
            .compile(&compiled, "@client.lua")
            .is_err()
    );
}

#[test]
fn a_script_that_never_ends_is_stopped_wherever_it_loops() {
    let long = "('a'):rep(100000)";
    let hostile = [
        "while true do end".to_string(),
        "local function f() return f() end f()".to_string(),
        "while true do pcall(function() while true do end end) end".to_string(),
        "while true do xpcall(function() while true do end end, function() while true do end end) end"
            .to_string(),
        "while true do local c = coroutine.wrap(function() while true do end end) pcall(c) end"
            .to_string(),
        format!("return string.find({long}, ('a*'):rep(40) .. 'b')"),
        format!("return string.match({long}, ('(a-)'):rep(20) .. 'b')"),
        format!("return string.gsub({long}, ('a?'):rep(60) .. ('a'):rep(60) .. 'b', '')"),
        format!("for _ in string.gmatch({long}, ('a*'):rep(40) .. 'b') do end"),
        format!("while true do pcall(string.find, {long}, ('a*'):rep(40) .. 'b') end"),
        "return ('('):rep(4000000):find('%b()')".to_string(),
        "table.move({}, 1, 1 << 62, 2)".to_string(),
        "table.insert(setmetatable({}, { __len = function() return 1 << 62 end }), 1, 1)"
            .to_string(),
        "table.remove(setmetatable({}, { __len = function() return 1 << 62 end }), 1)".to_string(),
        "table.concat(setmetatable({}, { __len = function() return 1 << 62 end, __index = function() return '' end }))"
            .to_string(),
        "table.concat(setmetatable({}, { __metatable = '', __len = function() return 1 << 62 end, __index = getmetatable }))"
            .to_string(),
        "table.sort(setmetatable({}, { __len = function() return 2000000000 end, __index = function() return 1 end, __newindex = function() end }))"
            .to_string(),
        "local function deep(n) local a <close> = setmetatable({}, { __close = function() if n > 0 then deep(n - 1) deep(n - 1) end end }) if n > 0 then deep(n - 1) end end while true do deep(60) end"
            .to_string(),
        "local c = coroutine.wrap(function() local a <close> = setmetatable({}, { __close = function() while true do end end }) while true do end end) c()"
            .to_string(),
        "local c = coroutine.create(function() local a <close> = setmetatable({}, { __close = function() while true do end end }) while true do end end) coroutine.resume(c) coroutine.close(c)"
            .to_string(),
        "local a <close> = setmetatable({}, { __close = function() while true do end end }) while true do end"
            .to_string(),
        "for i = 1, 1000000000 do paneflow.json.encode({}) end".to_string(),
    ];
    for source in hostile {
        let report = load(&source);
        assert!(!report.ok, "{source}");
        let error = report.error.unwrap();
        assert!(
            ["timeout", "too complex", "stack overflow"]
                .iter()
                .any(|reason| error.contains(reason)),
            "{source}: {error}"
        );
    }
}

#[test]
fn the_real_clock_stops_a_pattern_that_never_ends() {
    for source in [
        "return string.find(('a'):rep(100000), ('a*'):rep(40) .. 'b')",
        "local a = ('a'):rep(4000000) return a:find(('a'):rep(2000000) .. 'b', 1, true)",
        "return ('a'):rep(20000):gsub('(b-)a', ('%1'):rep(2000000))",
        "local a, b = ('a'):rep(3000000) .. 'a', ('a'):rep(3000000) .. 'b' local list = {} for i = 1, 20000 do list[i] = i % 2 == 0 and a or b end table.sort(list)",
    ] {
        let harness = real_harness();
        let report = load_in(&harness, source.as_bytes());
        assert!(report.error.unwrap().contains("timeout"), "{source}");
    }
}

#[test]
fn a_script_that_takes_too_much_memory_or_depth_fails_alone() {
    for source in [
        "local t = {} for i = 1, 1e8 do t[i] = i end",
        "local s = 'aaaaaaaa' while true do s = s .. s end",
        "return ('a'):rep(1 << 40)",
        "return ('a'):rep(3000000):gsub('a', ('b'):rep(1000))",
        "return ('a'):rep(4000000):gsub('.*', ('%0'):rep(100000))",
        "return ('a'):rep(4000000):gsub('(.*)', ('%1'):rep(100000))",
        "local function f(n) return 1 + f(n + 1) end f(1)",
        "local f f = function() return (('a'):gsub('a', f)) end f()",
        "local f f = function() return pcall(f) and 1 end f() error('done')",
        "local t = setmetatable({}, {}) getmetatable(t).__index = function(t, k) return t[k + 1] end return t[1]",
        "setmetatable({}, { __gc = function() while true do end end })",
        "paneflow.text.width(('a'):rep(1000000))",
        "for i = 1, 100000 do paneflow.bind('ctrl-a', 'nothing') end",
        "for i = 1, 100000 do paneflow.after(100, function() end) end",
        "for i = 1, 100000 do paneflow.on('a', function() end) end",
    ] {
        assert!(!load(source).ok, "{source}");
    }
}

#[test]
fn a_value_that_doubles_at_each_level_is_refused_as_json() {
    let answer = value(
        "local shared = { 1 } for _ = 1, 100 do shared = { shared, shared } end \
         local text, problem = paneflow.json.encode(shared) \
         local wide = {} for i = 1, 20000 do wide[i] = i end \
         local many = {} for i = 1, 20000 do many[i] = wide end \
         local _, second = paneflow.json.encode(many) \
         local _, third = paneflow.json.decode(('['):rep(2000000)) \
         local ok, fourth = pcall(paneflow.call, 'system.ping', { a = shared }) \
         return { problem, second, third, fourth == nil and 'refused' }",
    );
    assert!(
        answer[0].as_str().unwrap().contains("too large"),
        "{answer}"
    );
    assert!(
        answer[1].as_str().unwrap().contains("too large"),
        "{answer}"
    );
    assert!(
        answer[2].as_str().unwrap().contains("too large"),
        "{answer}"
    );
    assert_eq!(answer[3], "refused");
}

#[test]
fn a_script_that_logs_without_end_is_cut_short() {
    let harness = real_harness();
    load_in(
        &harness,
        b"for i = 1, 1000 do paneflow.log(('x'):rep(5000)) end",
    );
    let logs = harness.sink.logs();
    assert_eq!(logs.len(), 201);
    assert!(logs.iter().all(|(_, message)| message.len() < 5000));
    assert!(logs[200].1.contains("logs too much"));
}

#[test]
fn keys_are_declared_and_actions_are_not_offered() {
    let report = load(
        "paneflow.action{ name = 'mine', title = 'Mine', run = function() end }\n\
         paneflow.bind('ctrl-a', 'new_tab')\n\
         paneflow.bind('ctrl-b', function() return true end)\n\
         paneflow.unbind('ctrl-c')\n\
         paneflow.mode('resize', { exclusive = true })",
    );
    assert!(report.ok, "{report:?}");
    assert!(report.actions.is_empty());
    let targets: Vec<_> = report
        .keymap
        .bindings
        .iter()
        .map(|row| (row.key.as_str(), row.target))
        .collect();
    assert_eq!(
        targets,
        [
            ("ctrl-a", BindingTarget::Builtin),
            ("ctrl-b", BindingTarget::Function)
        ]
    );
    assert_eq!(report.keymap.unbound[0].key, "ctrl-c");
    assert!(report.keymap.modes[0].exclusive);
    let problem = &report.problems[0];
    assert_eq!(problem.severity, Severity::Warning);
    assert!(
        problem
            .message
            .starts_with("1 action defined here is not offered anywhere")
    );
}

#[test]
fn the_bounded_functions_answer_what_lua_answers() {
    let source = r##"
        local out = {}
        local function add(...)
          local row = table.pack(...)
          for i = 1, row.n do row[i] = tostring(row[i]) end
          out[#out + 1] = table.concat(row, "|")
        end
        local function fails(f, ...)
          local ok = pcall(f, ...)
          add("fails", ok)
        end
        add(("hello world"):find("o w"))
        add(("hello world"):find("o", 6))
        add(("hello world"):find("(l)(l)"))
        add(("hello"):find("", 10))
        add(("hello"):find("", 6))
        add(("hello"):find("l", -2))
        add(("a.b"):find(".", 1, true))
        add(("a.b"):find("%."))
        add(("key = value"):match("^(%w+)%s*=%s*(%w+)$"))
        add(("key = value"):match("()=()"))
        add(("THE (quick) fox"):find("%((%a+)%)"))
        add(("THE (quick (brown)) fox"):match("%b()"))
        add(("THE (quick) fox"):gsub("%f[%a]%a+", "<%0>"))
        add(("abc"):gsub("", "-"))
        add(("abc"):gsub("%w", "%0%0", 2))
        add(("hello world"):gsub("o", { o = "0" }))
        add(("hello world"):gsub("%w+", function(word) return word == "world" and word:upper() end))
        add(("hello"):gsub("^h", "j"))
        add(("2024-01-02"):match("(%d+)-(%d+)-(%d+)"))
        add(("[[x]]"):match("%[(%b[])%]"))
        add(("a]b"):match("[]]"))
        add(("a-b^c"):gsub("[%-^]", "+"))
        add(("x^y"):match("[^x]"))
        add(("abcabc"):match("(abc)%1"))
        add(("  trim  "):match("^%s*(.-)%s*$") .. "|")
        add(("\0a\0"):find("%z*a"))
        for word, at in ("one two  three"):gmatch("(%a+)()") do add(word, at) end
        for empty in ("abc"):gmatch("x*") do add("empty", empty) end
        for digits in ("a1b22c"):gmatch("%d+", 3) do add(digits) end
        add(("%d"):rep(3, ","), (""):rep(5), ("x"):rep(0), ("x"):rep(-1), (""):rep(3, "-"))
        local list = { 1, 2, 3 }
        table.insert(list, 4) table.insert(list, 1, 0)
        add(table.unpack(list))
        add(table.remove(list), table.remove(list, 1), table.remove(list, 2), #list)
        add(table.unpack(table.move({ 1, 2, 3, 4 }, 2, 4, 1)))
        add(table.unpack(table.move({ 1, 2, 3 }, 1, 3, 2)))
        add(table.unpack(table.move({ 1, 2 }, 1, 2, 3, { 9, 9 })))
        add(table.remove({}))
        fails(string.find, "a", "[a")
        fails(string.find, "a", "%")
        fails(string.find, "a", "(a")
        fails(string.find, "a", "a)")
        fails(string.gsub, "a", "a", "%2")
        fails(string.gsub, "a", "a", "%x")
        fails(string.gsub, "a", "a", true)
        fails(table.insert, { 1 }, 5, 1)
        fails(table.insert, { 1 }, 1, 2, 3)
        return table.concat(out, "\n")
    "##;
    let expected: String = mlua::Lua::new().load(source).eval().unwrap();
    assert_eq!(value(source).as_str().unwrap(), expected);
}

#[test]
fn timers_wait_and_a_failed_one_leaves_the_others_running() {
    let answer = value(
        "local seen = {} \
         paneflow.after(0.1, function() paneflow.sleep(0.1) seen[#seen + 1] = 'waited' end) \
         paneflow.after(0.2, function() while true do end end) \
         paneflow.after(5, function() seen[#seen + 1] = 'later' end) \
         paneflow.sleep(8) return seen",
    );
    assert_eq!(answer, json!(["waited", "later"]));
}

const ONE_PASS_OVER_WHAT_LUA_HOLDS: &[&str] = &[
    "assert",
    "coroutine.close",
    "coroutine.create",
    "coroutine.isyieldable",
    "coroutine.resume",
    "coroutine.running",
    "coroutine.status",
    "coroutine.wrap",
    "coroutine.yield",
    "error",
    "getmetatable",
    "next",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "string.byte",
    "string.char",
    "string.format",
    "string.len",
    "string.lower",
    "string.pack",
    "string.packsize",
    "string.rep",
    "string.reverse",
    "string.sub",
    "string.unpack",
    "string.upper",
    "table.concat",
    "table.pack",
    "table.unpack",
    "tonumber",
    "type",
    "utf8.char",
    "utf8.codepoint",
    "utf8.codes",
    "utf8.len",
    "utf8.offset",
];
const CHECKED_AT_EACH_LUA_CALL_OR_STEP: &[&str] = &[
    "ipairs",
    "pairs",
    "pcall",
    "table.insert",
    "table.move",
    "table.remove",
    "table.sort",
    "tostring",
    "xpcall",
];
const COUNTED_BY_THE_PATTERN_BUDGET: &[&str] = &[
    "string.find",
    "string.gmatch",
    "string.gsub",
    "string.match",
];
const CAPPED_IN_VALUES_OR_BYTES: &[&str] = &[
    "paneflow.client.servers",
    "paneflow.json.array",
    "paneflow.json.decode",
    "paneflow.json.encode",
    "paneflow.layout.horizontal",
    "paneflow.layout.pane",
    "paneflow.layout.vertical",
    "paneflow.log",
    "paneflow.text.pad",
    "paneflow.text.truncate",
    "paneflow.text.truncate_left",
    "paneflow.text.width",
    "paneflow.text.wrap",
    "paneflow.time.format",
    "paneflow.time.monotonic",
    "paneflow.time.now",
    "paneflow.time.parse",
];
const CAPPED_IN_NUMBER: &[&str] = &[
    "paneflow.after",
    "paneflow.bind",
    "paneflow.bindings",
    "paneflow.client.queue",
    "paneflow.every",
    "paneflow.host",
    "paneflow.mode",
    "paneflow.modes",
    "paneflow.on",
    "paneflow.set",
    "paneflow.unbind",
];
const REFUSED_IN_CLIENT: &[&str] = &["paneflow.plugin"];
const WAITS_WITHOUT_RUNNING: &[&str] = &[
    "paneflow.action<meta>.__call",
    "paneflow.call",
    "paneflow.client.server",
    "paneflow.invoke",
    "paneflow.sleep",
    "paneflow.surface<meta>.__call",
    "paneflow.ui.input",
    "paneflow.ui.pick",
    "paneflow.wait",
];
const OF_NUMBERS_ONLY: &[&str] = &["bit.", "math.", "string<meta>."];

#[test]
fn every_function_a_script_reaches_has_a_known_bound() {
    let reached = returned(real_harness().run(
        "local found, seen = {}, {}
        local function walk(inside, name)
          if seen[inside] then return end
          seen[inside] = true
          for key, value in pairs(inside) do
            local path = name == '' and key or name .. '.' .. key
            if type(value) == 'function' then found[#found + 1] = path
            elseif type(value) == 'table' then walk(value, path) end
          end
          local meta = getmetatable(inside)
          if type(meta) == 'table' then walk(meta, name .. '<meta>') end
        end
        walk(_G, '')
        walk(getmetatable(''), 'string<meta>')
        return found",
    ));
    let catalog = paneflow_api::catalog().unwrap();
    let of_the_server: Vec<String> = catalog
        .iter()
        .map(|method| format!("paneflow.{}", method.name()))
        .collect();
    let listed = [
        ONE_PASS_OVER_WHAT_LUA_HOLDS,
        CHECKED_AT_EACH_LUA_CALL_OR_STEP,
        COUNTED_BY_THE_PATTERN_BUDGET,
        CAPPED_IN_VALUES_OR_BYTES,
        CAPPED_IN_NUMBER,
        REFUSED_IN_CLIENT,
        WAITS_WITHOUT_RUNNING,
    ]
    .concat();
    let reached: Vec<&str> = reached
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let unknown: Vec<&&str> = reached
        .iter()
        .filter(|name| {
            !listed.contains(*name)
                && !OF_NUMBERS_ONLY.iter().any(|group| name.starts_with(group))
                && !of_the_server.iter().any(|method| method == *name)
        })
        .collect();
    assert!(unknown.is_empty(), "say what bounds {unknown:?}");
    let gone: Vec<&&str> = listed
        .iter()
        .filter(|name| !reached.contains(name))
        .collect();
    assert!(gone.is_empty(), "{gone:?} is no longer reached");
}
