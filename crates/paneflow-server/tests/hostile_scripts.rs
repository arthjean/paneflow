use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::one_server::{PATIENCE, Server, host_identity, server_executable};
use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_wire::client::{Control, Opened, hello};
use serde_json::{Value, json};

const MEMORY_OF_SERVER_AND_SCRIPTS: usize = 2 * 1024 * 1024 * 1024;
const LONGEST_REFUSAL: Duration = Duration::from_secs(45);
const SCRIPTS_OF_ONE_CALLER: usize = 8;

#[cfg(windows)]
struct Cap(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for Cap {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(windows)]
fn capped(mut command: Command) -> (Child, Cap) {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    limits.JobMemoryLimit = MEMORY_OF_SERVER_AND_SCRIPTS;
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    assert!(!job.is_null());
    let set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(size_of_val(&limits)).unwrap(),
        )
    };
    assert_ne!(set, 0);
    let child = command.creation_flags(CREATE_NO_WINDOW).spawn().unwrap();
    assert_ne!(
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) },
        0
    );
    (child, Cap(job))
}

#[cfg(unix)]
struct Cap;

#[cfg(unix)]
fn capped(mut command: Command) -> (Child, Cap) {
    use std::os::unix::process::CommandExt;
    let limit = libc::rlimit {
        rlim_cur: MEMORY_OF_SERVER_AND_SCRIPTS as libc::rlim_t,
        rlim_max: MEMORY_OF_SERVER_AND_SCRIPTS as libc::rlim_t,
    };
    unsafe {
        command.pre_exec(move || {
            libc::setrlimit(libc::RLIMIT_DATA, &raw const limit);
            Ok(())
        });
    }
    (command.spawn().unwrap(), Cap)
}

struct Bench {
    server: Server,
    _home: tempfile::TempDir,
    pid: u32,
    _cap: Cap,
}

impl Bench {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new(server_executable());
        command
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (child, cap) = capped(command);
        let pid = child.id();
        let server = Server {
            home: home.path().to_path_buf(),
            child: Some(child),
        };
        host_identity(home.path());
        Self {
            _home: home,
            server,
            pid,
            _cap: cap,
        }
    }

    fn home(&self) -> &Path {
        &self.server.home
    }

    fn client(&self) -> Box<Control> {
        let hello = hello(API_REVISION, API_MIN_REVISION, None);
        let endpoint = paneflow_home::host_endpoint_path(self.home());
        match Control::open(&endpoint, &hello, PATIENCE).unwrap() {
            Opened::Welcome(control) => control,
            _ => panic!("the server did not welcome the client"),
        }
    }

    fn is_unharmed(&mut self, after: &str) {
        let child = self.server.child.as_mut().unwrap();
        let ended = child.try_wait().unwrap();
        assert!(
            ended.is_none(),
            "the server ended with {ended:?} after {after}"
        );
        let mut other = self.client();
        let status = other.call("server.status", json!({})).unwrap();
        assert_eq!(status["payload"]["pid"], self.pid, "{after}: {status}");
        other.close();
    }
}

fn give(client: &mut Control, source: &str) -> Value {
    client.set_timeout(LONGEST_REFUSAL);
    let answer = client.call(
        "client.set_script",
        json!({"scripts": [{"name": "hostile.lua", "source": source}]}),
    );
    client.set_timeout(PATIENCE);
    answer.unwrap_or_else(|error| panic!("no answer to {source}: {error}"))
}

const SORTED_FOREVER: &str = "\
    local a, b = ('a'):rep(3000000) .. 'a', ('a'):rep(3000000) .. 'b'\n\
    local list = {} for i = 1, 20000 do list[i] = i % 2 == 0 and a or b end table.sort(list)";

const HOSTILE: &[&str] = &[
    "('a'):rep(4000000):gsub('.*', ('%0'):rep(100000))",
    "('a'):rep(4000000):gsub('.*', ('x'):rep(12000000))",
    "('a'):rep(20000):gsub('(b-)a', ('%1'):rep(2000000))",
    "('a'):rep(20000):gsub('()a', ('%1'):rep(2000000))",
    "('a'):rep(200000):gsub('a', function() return ('x'):rep(3000000) end)",
    "pcall(string.gsub, ('a'):rep(4000000), '.*', ('%0'):rep(100000)) while true do end",
    SORTED_FOREVER,
    "local s = ('a'):rep(7000000) local t = s .. '' local n = 0 while true do if s .. 'a' == t .. 'b' then n = n + 1 end end",
    "local a, b = ('a'):rep(5000000) .. 'a', ('a'):rep(5000000) .. 'b' while true do local _ = a < b, a < b, a < b, a < b, a < b end",
    "local t = {} for i = 1, 1000 do t[i] = ('x'):rep(1000000) end",
    "local t = {} for i = 1, 100000 do t[i] = coroutine.create(function() end) end",
    "local t = {} for i = 1, 200000 do t[i] = coroutine.wrap(function() coroutine.yield() end) t[i]() end",
    "for i = 1, 1e9 do local t = setmetatable({}, { __gc = function() while true do end end }) end",
    "local t = {} for i = 1, 500000 do t[i] = 1 end for i = 1, 500000 do t[i] = nil end while true do next(t) end",
    "string.pack('c2000000000', '')",
    "while true do pcall(string.pack, 'c15000000', '') end",
    "while true do pcall(string.format, ('%s'):rep(100), ('x'):rep(3000000)) end",
    "while true do pcall(table.concat, { ('x'):rep(4000000), ('x'):rep(4000000), ('x'):rep(4000000), ('x'):rep(4000000) }) end",
    "while true do pcall(utf8.len, ('a'):rep(8000000)) end",
    "while true do pcall(table.unpack, {}, 1, 900000) end",
    "local v = {} for i = 1, 90000 do v[i] = i end while true do paneflow.json.encode(v) end",
    "while true do paneflow.json.decode(('[1,'):rep(1000)) end",
    "for i = 1, 1e6 do paneflow.on('*', function() end) end",
    "for i = 1, 1e6 do paneflow.bind('ctrl-' .. ('a'):rep(100000) .. i, function() end) end",
    "for i = 1, 2000 do paneflow.bind('ctrl-a', ('x'):rep(10000) .. i) end",
    "error(('x'):rep(8000000))",
    "error(setmetatable({}, { __tostring = function() while true do end end }))",
    "local function deep() return pcall(deep) end while true do deep() end",
    "local t = {} for i = 1, 100 do t = { t } end while true do paneflow.json.encode(t) end",
];

const FUZZ: &str = r##"
local state = SEED
local function pick(count)
  state = (state * 1103515245 + 12345) % 2147483648
  return state // 65536 % count + 1
end
local big = ('a'):rep(pick(4) == 1 and 2000000 or 20000)
local values = {
  function() return nil end,
  function() return pick(5) - 2 end,
  function() return ({ 1 << 62, -(1 << 62), math.maxinteger, math.mininteger, 0x7fffffff, 1e308, 0 / 0, 1 / 0 })[pick(8)] end,
  function() return pick(({ 10, 1000, 100000 })[pick(3)]) end,
  function() return ({ '', 'a', '%', '%0', '(a*', '.-b', ('a*'):rep(30) .. 'b', '%b()', '[a', 'i16', 's4', '%99.99f' })[pick(12)] end,
  function() return big .. pick(3) end,
  function() return ('%0'):rep(pick(({ 10, 1000, 100000 })[pick(3)])) end,
  function() return ('(a-)'):rep(pick(30)) end,
  function() return pick(2) == 1 end,
  function() return function(...) return ... end end,
  function() return coroutine.create(function() while true do coroutine.yield(big) end end) end,
  function()
    local list = {}
    for i = 1, pick(300) do list[i] = i > 4 and list[i % 4 + 1] or big .. i end
    return list
  end,
  function()
    return setmetatable({}, {
      __len = function() return 1 << 60 end, __index = function() return big end, __newindex = function() end,
      __tostring = function() return big end, __lt = function() return true end, __call = function() return big end,
      __concat = function() return big end, __pairs = function() return next, {} end,
    })
  end,
}
local targets, seen = {}, {}
local function collect(table, name, depth)
  if seen[table] or depth > 4 then return end
  seen[table] = true
  local names = {}
  for key in next, table do if type(key) == 'string' then names[#names + 1] = key end end
  table_sort(names)
  for _, key in ipairs(names) do
    local value, path = rawget(table, key), name .. '.' .. key
    if type(value) == 'function' then
      if not EXCLUDED[path] then targets[#targets + 1] = { path, value } end
    elseif type(value) == 'table' and not EXCLUDED[path] then
      collect(value, path, depth + 1)
    end
  end
end
collect(_G, '_G', 0)
assert(#targets > 60, #targets)
local kept = {}
for _ = 1, CALLS do
  local target = targets[pick(#targets)]
  local args = { values[pick(#values)](), values[pick(#values)](), values[pick(#values)](), values[pick(#values)]() }
  if target[1]:find('bind', 1, true) then args[1] = 'ctrl-a' end
  kept[pick(2)] = { pcall(target[2], args[1], args[2], args[3], args[4]) }
end
error(FINISHED, 0)
"##;
const CALLS_OF_ONE_SCRIPT: usize = 400;
const FINISHED: &str = "every call was made";

fn fuzz_script(seed: u64) -> String {
    let mut excluded: Vec<String> = paneflow_api::catalog()
        .unwrap()
        .iter()
        .filter_map(|descriptor| descriptor.name().split_once('.'))
        .map(|(namespace, _)| format!("_G.paneflow.{namespace}"))
        .collect();
    excluded.extend(["call", "sleep", "wait"].map(|name| format!("_G.paneflow.{name}")));
    excluded.sort();
    excluded.dedup();
    let excluded: String = excluded
        .iter()
        .map(|name| format!("['{name}'] = true, "))
        .collect();
    format!(
        "local table_sort, EXCLUDED, SEED = table.sort, {{ {excluded} }}, {seed}\n\
         local CALLS, FINISHED = {CALLS_OF_ONE_SCRIPT}, '{FINISHED}'\n{FUZZ}"
    )
}

fn still_loads(client: &mut Control, after: &str) {
    let answer = give(client, "paneflow.bind('f5', function() return true end)");
    assert!(answer.get("error").is_none(), "{after}: {answer}");
}

#[test]
fn no_known_hostile_script_harms_the_server_or_its_own_client() {
    let mut bench = Bench::open();
    for chunk in HOSTILE.chunks(SCRIPTS_OF_ONE_CALLER / 2) {
        std::thread::scope(|scope| {
            for source in chunk {
                let mut client = bench.client();
                scope.spawn(move || {
                    give(&mut client, source);
                    still_loads(&mut client, source);
                    client.close();
                });
            }
        });
        bench.is_unharmed(&chunk.join("\n"));
    }
}

#[test]
fn no_random_mix_of_the_functions_a_script_reaches_harms_the_server() {
    let mut bench = Bench::open();
    let seeds: u64 = std::env::var("PANEFLOW_FUZZ_SEEDS")
        .ok()
        .and_then(|seeds| seeds.parse().ok())
        .unwrap_or(16);
    let seeds: Vec<u64> = (1..=seeds).collect();
    for seeds in seeds.chunks(SCRIPTS_OF_ONE_CALLER / 2) {
        std::thread::scope(|scope| {
            for seed in seeds {
                let mut client = bench.client();
                scope.spawn(move || {
                    let answer = give(&mut client, &fuzz_script(*seed));
                    let said = answer["error"]["message"].as_str().unwrap_or_default();
                    assert!(
                        ["timeout", "memory", "overflow", "stopped", FINISHED]
                            .iter()
                            .any(|reason| said.contains(reason)),
                        "seed {seed} ended for another reason: {answer}"
                    );
                    still_loads(&mut client, &format!("seed {seed}"));
                    client.close();
                });
            }
        });
        bench.is_unharmed(&format!("seeds {seeds:?}"));
    }
}

#[test]
fn a_script_whose_client_leaves_stops_at_once_whatever_it_is_doing() {
    let mut bench = Bench::open();
    for _ in 0..3 {
        for _ in 0..SCRIPTS_OF_ONE_CALLER {
            let mut client = bench.client();
            client
                .send_request(
                    "client.set_script",
                    json!({"scripts": [{"name": "hostile.lua", "source": SORTED_FOREVER}]}),
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(100));
            client.close();
        }
    }
    let mut client = bench.client();
    let deadline = std::time::Instant::now() + LONGEST_REFUSAL;
    while give(&mut client, "paneflow.bind('f5', function() end)")
        .get("error")
        .is_some()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the scripts of clients that left still run"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    client.close();
    bench.is_unharmed("the departures");
}

#[cfg(windows)]
fn script_processes(server: u32) -> Vec<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap();
    let mut found = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut more = Process32FirstW(snapshot, &raw mut entry);
        while more != 0 {
            let length = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap();
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
            if entry.th32ParentProcessID == server && name.starts_with("paneflow-server") {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &raw mut entry);
        }
        CloseHandle(snapshot);
    }
    found
}

#[cfg(unix)]
fn listed_processes() -> Vec<(u32, u32, String)> {
    let listed = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,stat=,args="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let parent = words.next()?.parse().ok()?;
            let state = words.next()?;
            (!state.starts_with('Z')).then(|| (pid, parent, words.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

#[cfg(unix)]
fn script_processes(server: u32) -> Vec<u32> {
    listed_processes()
        .into_iter()
        .filter(|(_, parent, line)| *parent == server && line.ends_with("client-script"))
        .map(|(pid, _, _)| pid)
        .collect()
}

#[cfg(windows)]
fn runs(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return false;
        }
        let running = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        CloseHandle(process);
        running
    }
}

#[cfg(unix)]
fn runs(pid: u32) -> bool {
    listed_processes().iter().any(|(other, _, _)| *other == pid)
}

#[cfg(windows)]
fn freeze(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
    }
    unsafe {
        let process = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
        assert!(!process.is_null());
        assert_eq!(NtSuspendProcess(process), 0);
        CloseHandle(process);
    }
}

#[cfg(unix)]
fn freeze(pid: u32) {
    assert_eq!(
        unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGSTOP) },
        0
    );
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + LONGEST_REFUSAL;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_script_runs_in_its_own_process_that_ends_with_its_client() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    still_loads(&mut client, "the first script");
    let first = script_processes(bench.pid);
    assert_eq!(first.len(), 1);
    still_loads(&mut client, "the second script");
    until("the replaced script ends", || !runs(first[0]));
    let second = script_processes(bench.pid);
    assert_eq!(second.len(), 1);
    client.close();
    until("the script of the gone client ends", || !runs(second[0]));
    bench.is_unharmed("the end of its scripts");
}

#[cfg(windows)]
fn end_at_once(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!process.is_null());
        assert_ne!(TerminateProcess(process, 1), 0);
        CloseHandle(process);
    }
}

#[cfg(unix)]
fn end_at_once(pid: u32) {
    assert_eq!(
        unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGKILL) },
        0
    );
}

fn reason_told(client: &mut Control) -> Value {
    client.set_timeout(LONGEST_REFUSAL);
    loop {
        let event = client
            .event()
            .expect("the client is told its script stopped");
        if event["payload"]["type"] == "client_script_stopped" {
            client.set_timeout(PATIENCE);
            return event["payload"]["payload"].clone();
        }
    }
}

fn lists_f5(client: &mut Control) -> bool {
    let answer = client.call("client.keymap", json!({})).unwrap();
    answer["payload"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["key"] == "f5")
}

fn a_stopped_script_tells_its_client(stop: fn(u32), expected: &str) {
    let mut bench = Bench::open();
    let mut client = bench.client();
    let mut watcher = bench.client();
    let watching = watcher.call("workspace.attach_all", json!({"event_scope": "all"}));
    assert!(watching.unwrap().get("error").is_none());
    still_loads(&mut client, "the script");
    assert!(lists_f5(&mut client));
    let scripts = script_processes(bench.pid);
    assert_eq!(scripts.len(), 1);
    stop(scripts[0]);
    for told in [reason_told(&mut client), reason_told(&mut watcher)] {
        assert_eq!(told["client_id"], client.client_id(), "{told}");
        assert!(
            told["reason"].as_str().unwrap().contains(expected),
            "{told}"
        );
    }
    assert!(
        !lists_f5(&mut client),
        "a stopped script keeps its shortcut"
    );
    until("the stopped script ends", || !runs(scripts[0]));
    still_loads(&mut client, "the stopped script");
    assert!(lists_f5(&mut client));
    client.close();
    watcher.close();
    bench.is_unharmed("the stopped script");
}

#[test]
fn a_script_process_that_dies_leaves_the_keymap_and_its_client_is_told() {
    a_stopped_script_tells_its_client(end_at_once, "the script stopped");
}

#[test]
fn a_script_process_that_answers_nothing_more_is_ended_and_its_client_is_told() {
    a_stopped_script_tells_its_client(freeze, "no longer answered");
}

#[test]
fn a_server_killed_at_once_leaves_no_script_behind() {
    let mut bench = Bench::open();
    let mut client = bench.client();
    still_loads(&mut client, "the script");
    let scripts = script_processes(bench.pid);
    assert_eq!(scripts.len(), 1);
    let mut child = bench.server.child.take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    until("the script ends with its server", || !runs(scripts[0]));
}
