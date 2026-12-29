#![cfg(windows)]

use std::collections::BTreeMap;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::{ClientHello, CreateSession, HostClient};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, FlushInstructionCache, GetThreadContext, WriteProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetProcessHandleCount, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_SUSPEND_RESUME, TerminateProcess,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
    fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
}

const OUTCOME_DEADLINE: Duration = Duration::from_secs(120);
const FIXTURE: &str = env!("CARGO_BIN_EXE_paneflow-session-fixture");
const CONSOLE: &str = "OpenConsole.exe";
const SERVER: &str = "paneflow-server.exe";
const SHELL: &str = "cmd.exe";
const CONSOLE_GATE: &str = "PANEFLOW_TEST_CONSOLE_GATE";
const PROGRAM_GATE: &str = "PANEFLOW_TEST_CHILD_START_GATE";
#[cfg(target_arch = "x86_64")]
const LOOP_FOREVER: &[u8] = &[0xeb, 0xfe];
#[cfg(target_arch = "aarch64")]
const LOOP_FOREVER: &[u8] = &[0x00, 0x00, 0x00, 0x14];

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Everything(OwnedHandle);

impl Everything {
    fn started_by(server: &Child) -> Self {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null());
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let is_limited = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        assert_ne!(is_limited, 0);
        let is_assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), server.as_raw_handle()) };
        assert_ne!(is_assigned, 0, "{}", std::io::Error::last_os_error());
        Self(job)
    }

    fn running(&self) -> Vec<(u32, String)> {
        const IDS_AT: usize = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        const MOST: usize = 256;
        let mut list = [0_usize; IDS_AT / size_of::<usize>() + MOST];
        let is_read = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(&list) as u32,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(is_read, 0, "{}", std::io::Error::last_os_error());
        let header = list.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        let count = unsafe { (*header).NumberOfProcessIdsInList } as usize;
        let pids = &list[IDS_AT / size_of::<usize>()..][..count];
        paneflow_host::process::windows_process_entries_named()
            .unwrap()
            .into_iter()
            .filter(|process| pids.contains(&(process.pid as usize)))
            .map(|process| (process.pid, process.name))
            .collect()
    }

    fn named(&self, name: &str) -> Vec<u32> {
        self.running()
            .into_iter()
            .filter(|(_, running)| running.eq_ignore_ascii_case(name))
            .map(|(pid, _)| pid)
            .collect()
    }

    fn never_started(&self, name: &str) -> Option<u32> {
        self.named(name)
            .into_iter()
            .find(|pid| paneflow_peer::has_started(*pid).is_ok_and(|has_started| !has_started))
    }

    fn all_end(&self) {
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        loop {
            let left = self.running();
            if left.is_empty() {
                return;
            }
            assert!(Instant::now() < deadline, "left behind: {left:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

struct Bench {
    server: Child,
    everything: Everything,
    root: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("home")).unwrap();
        std::fs::create_dir_all(root.path().join("work")).unwrap();
        let server = Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(root.path().join("home"))
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let everything = Everything::started_by(&server);
        Self {
            server,
            everything,
            root,
        }
    }

    fn with_a_running_terminal() -> Self {
        let bench = Self::new();
        bench.open(FIXTURE, &["idle"], false, &[]);
        wait_for("the first terminal", || {
            let fixtures = bench.everything.named("paneflow-session-fixture.exe");
            fixtures
                .first()
                .is_some_and(|pid| paneflow_peer::has_started(*pid).unwrap_or(false))
                .then_some(())
        });
        bench
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join("work").join(name)
    }

    fn open(&self, shell: &str, args: &[&str], sandbox: bool, env: &[(&str, &Path)]) {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.root.path().join("home"));
        let client = wait_for("the server answering", || {
            HostClient::connect(&endpoint, &ClientHello::local("killed-launch-test")).ok()
        });
        let asked = CreateSession {
            shell: Some(shell.to_owned()),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: Some(self.root.path().join("work").display().to_string()),
            env: env
                .iter()
                .map(|(name, path)| ((*name).to_owned(), path.display().to_string()))
                .collect::<BTreeMap<_, _>>(),
            sandbox,
            ..CreateSession::default()
        };
        std::thread::spawn(move || {
            let mut client = client;
            let _ = client.create(&asked);
        });
    }

    fn launch_held_at(&self, gate: &str, sandbox: bool) -> PathBuf {
        let held = self.file("gate");
        self.open(SHELL, &["/D", "/Q"], sandbox, &[(gate, &held)]);
        wait_for("the held launch", || held.exists().then_some(()));
        held
    }

    fn start_no_program_it_creates(&self) -> Blocked<'_> {
        Blocked::at(&self.server, c"NtResumeThread")
    }

    fn kill_server(&mut self) {
        self.server.kill().unwrap();
        self.server.wait().unwrap();
    }

    fn stop_server(&mut self) {
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&self.root.path().join("home"));
        HostClient::connect(&endpoint, &ClientHello::local("killed-launch-test"))
            .unwrap()
            .shut_down(serde_json::json!({"force": true}))
            .unwrap();
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        while self.server.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the server never stopped");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn held_before_its_first_instruction(&self, program: &str) -> u32 {
        wait_for("the program held before its first instruction", || {
            self.everything.never_started(program)
        })
    }

    fn kill_server_once_it_created(&mut self, program: &str, gate: &Path) {
        let creating = self.start_no_program_it_creates();
        std::fs::remove_file(gate).unwrap();
        let created = self.held_before_its_first_instruction(program);
        suspend(created);
        Blocked::at(&self.server, c"NtAssignProcessToJobObject").for_good();
        creating.let_go();
        wait_for("the server starting the program it created", || {
            (times_suspended(created) == 1).then_some(())
        });
        self.kill_server();
        wait_for("the close of the consoles", || {
            (self.everything.named(CONSOLE).len() <= 1).then_some(())
        });
        if self
            .everything
            .running()
            .iter()
            .any(|(pid, _)| *pid == created)
        {
            resume(created);
        }
    }

    fn open_a_shell_that_starts_a_child(&self, how: &str, env: &[(&str, &Path)]) {
        let told = self.file("child").display().to_string();
        self.open(FIXTURE, &["start-child", how, &told], false, env);
    }

    fn child_of_the_open_shell(&self) -> u32 {
        wait_for("the child of the shell", || {
            std::fs::read_to_string(self.file("child"))
                .ok()?
                .parse()
                .ok()
        })
    }

    fn child_of_the_shell(&self, how: &str) -> u32 {
        self.open_a_shell_that_starts_a_child(how, &[]);
        self.child_of_the_open_shell()
    }

    fn guards(&self) -> Vec<u32> {
        let mut servers = self.everything.named(SERVER);
        servers.retain(|pid| *pid != self.server.id());
        servers
    }

    fn guard(&self) -> u32 {
        self.guards()[0]
    }

    fn another_guard_than(&self, ended: u32) -> u32 {
        wait_for("another guard", || {
            self.guards().into_iter().find(|pid| *pid != ended)
        })
    }

    fn end_the_guard_and_hold_the_one_that_took_over(&self) -> u32 {
        let creating = self.start_no_program_it_creates();
        let ended: Vec<_> = self
            .guards()
            .into_iter()
            .map(|guard| (guard, end(guard)))
            .collect();
        let replacement = wait_for("the server creating another guard", || {
            self.guards().into_iter().find(|pid| {
                ended.iter().all(|(guard, _)| guard != pid)
                    && paneflow_peer::has_started(*pid).is_ok_and(|has_started| !has_started)
            })
        });
        suspend_the_threads_of(replacement);
        let held_by_it = handles_of(replacement);
        creating.let_go();
        wait_for("the server handing itself over to the guard", || {
            (handles_of(replacement) > held_by_it).then_some(())
        });
        replacement
    }

    fn with_a_guard_held_at_its_first_instruction() -> (Self, u32) {
        let bench = Self::new();
        let gate = bench.file("gate");
        bench.open_a_shell_that_starts_a_child("suspended", &[(CONSOLE_GATE, &gate)]);
        wait_for("the held launch", || gate.exists().then_some(()));
        let creating = bench.start_no_program_it_creates();
        std::fs::remove_file(gate).unwrap();
        let guard = bench.held_before_its_first_instruction(SERVER);
        suspend_the_threads_of(guard);
        creating.let_go();
        (bench, guard)
    }

    fn kill_server_and_end_the_shell_of(&mut self, child: u32) {
        self.kill_server();
        wait_for("the shell ending with its console", || {
            let fixtures = self.everything.named("paneflow-session-fixture.exe");
            (fixtures == [child]).then_some(())
        });
    }
}

struct Blocked<'a> {
    server: &'a Child,
    call: *const std::ffi::c_void,
    kept: [u8; LOOP_FOREVER.len()],
}

impl<'a> Blocked<'a> {
    fn at(server: &'a Child, name: &std::ffi::CStr) -> Self {
        let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let call = unsafe { GetProcAddress(GetModuleHandleW(ntdll.as_ptr()), name.as_ptr().cast()) }
            .unwrap() as *const std::ffi::c_void;
        let kept = unsafe { call.cast::<[u8; LOOP_FOREVER.len()]>().read_unaligned() };
        let blocked = Self { server, call, kept };
        blocked.write(LOOP_FOREVER);
        blocked
    }

    fn write(&self, code: &[u8]) {
        let server = self.server.as_raw_handle();
        let written = unsafe {
            WriteProcessMemory(
                server,
                self.call,
                code.as_ptr().cast(),
                code.len(),
                std::ptr::null_mut(),
            )
        };
        assert_ne!(written, 0, "{}", std::io::Error::last_os_error());
        unsafe { FlushInstructionCache(server, self.call, code.len()) };
    }

    fn for_good(self) {}

    fn only_for_the_thread_in_it(self) {
        wait_for("a thread in the blocked call", || {
            threads_of(self.server.id()).into_iter().find(|thread| {
                unsafe { SuspendThread(thread.as_raw_handle()) };
                let is_in_it = instruction_of(thread) == self.call.addr() as u64;
                if !is_in_it {
                    unsafe { ResumeThread(thread.as_raw_handle()) };
                }
                is_in_it
            })
        });
        self.let_go();
    }

    fn let_go(self) {
        self.write(&self.kept);
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn a_server_killed_before_the_console_exists_leaves_nothing() {
    let mut bench = Bench::with_a_running_terminal();
    bench.launch_held_at(CONSOLE_GATE, false);
    bench.kill_server();
    bench.everything.all_end();
}

#[test]
fn a_server_killed_as_it_creates_its_guard_leaves_nothing() {
    let mut bench = Bench::new();
    let gate = bench.launch_held_at(CONSOLE_GATE, false);
    bench.start_no_program_it_creates().for_good();
    std::fs::remove_file(gate).unwrap();
    bench.held_before_its_first_instruction(SERVER);
    bench.kill_server();
    bench.everything.all_end();
}

#[test]
fn a_server_killed_between_the_console_and_the_program_leaves_nothing() {
    let mut bench = Bench::with_a_running_terminal();
    bench.launch_held_at(PROGRAM_GATE, false);
    assert_eq!(bench.everything.named(CONSOLE).len(), 2);
    bench.kill_server();
    bench.everything.all_end();
}

#[test]
fn a_server_killed_before_it_ties_a_starting_program_leaves_nothing() {
    let mut bench = Bench::with_a_running_terminal();
    let gate = bench.file("gate");
    let start = bench.file("start");
    bench.open(
        FIXTURE,
        &["idle"],
        false,
        &[
            (PROGRAM_GATE, &gate),
            ("PANEFLOW_FIXTURE_START_GATE", &start),
        ],
    );
    wait_for("the held launch", || gate.exists().then_some(()));
    Blocked::at(&bench.server, c"NtAssignProcessToJobObject").for_good();
    std::fs::remove_file(gate).unwrap();
    wait_for("the program joining its console", || {
        start.exists().then_some(())
    });
    bench.kill_server();
    wait_for("the close of the other terminal", || {
        (bench.everything.named(CONSOLE).len() <= 1).then_some(())
    });
    std::fs::remove_file(start).unwrap();
    bench.everything.all_end();
}

fn nothing_stays_of_a_launch_killed_as_it_creates(program: &str, gate: &str, sandbox: bool) {
    let mut bench = Bench::with_a_running_terminal();
    let held = bench.launch_held_at(gate, sandbox);
    bench.start_no_program_it_creates().for_good();
    std::fs::remove_file(held).unwrap();
    bench.held_before_its_first_instruction(program);
    bench.kill_server();
    bench.everything.all_end();
}

fn nothing_stays_of_a_launch_killed_once_it_created(program: &str, gate: &str, sandbox: bool) {
    let mut bench = Bench::with_a_running_terminal();
    let held = bench.launch_held_at(gate, sandbox);
    bench.kill_server_once_it_created(program, &held);
    bench.everything.all_end();
}

#[test]
fn a_server_killed_as_it_creates_the_console_leaves_nothing() {
    nothing_stays_of_a_launch_killed_as_it_creates(CONSOLE, CONSOLE_GATE, false);
}

#[test]
fn a_server_killed_before_the_console_runs_leaves_nothing() {
    nothing_stays_of_a_launch_killed_once_it_created(CONSOLE, CONSOLE_GATE, false);
}

#[test]
fn a_server_killed_as_it_creates_the_program_leaves_nothing() {
    nothing_stays_of_a_launch_killed_as_it_creates(SHELL, PROGRAM_GATE, false);
}

#[test]
fn a_server_killed_before_the_program_runs_leaves_nothing() {
    nothing_stays_of_a_launch_killed_once_it_created(SHELL, PROGRAM_GATE, false);
}

#[test]
fn a_server_killed_as_it_creates_a_sandboxed_program_leaves_nothing() {
    nothing_stays_of_a_launch_killed_as_it_creates(SERVER, PROGRAM_GATE, true);
}

#[test]
fn a_server_killed_before_a_sandboxed_program_runs_leaves_nothing() {
    nothing_stays_of_a_launch_killed_once_it_created(SERVER, PROGRAM_GATE, true);
}

#[test]
fn a_program_that_joins_its_console_after_the_close_ends_too() {
    let mut bench = Bench::new();
    let late = bench.child_of_the_shell("suspended");
    bench.kill_server_and_end_the_shell_of(late);
    resume(late);
    wait_for("the late program starting", || {
        paneflow_peer::has_started(late)
            .unwrap_or(true)
            .then_some(())
    });
    bench.everything.all_end();
}

fn nothing_stays_of_a_child_never_started_and_unseen(mut bench: Bench) {
    let never_started = bench.child_of_the_shell("suspended");
    let guard = bench.guard();
    suspend(guard);
    bench.kill_server_and_end_the_shell_of(never_started);
    resume(guard);
    bench.everything.all_end();
}

#[test]
fn a_program_its_ended_shell_never_started_ends_too() {
    nothing_stays_of_a_child_never_started_and_unseen(Bench::new());
}

#[test]
fn a_program_never_started_by_a_shell_the_server_had_not_tied_ends_too() {
    let bench = Bench::with_a_running_terminal();
    Blocked::at(&bench.server, c"NtAssignProcessToJobObject").for_good();
    nothing_stays_of_a_child_never_started_and_unseen(bench);
}

#[test]
fn terminals_open_while_the_launch_of_their_guard_is_held() {
    let mut bench = Bench::new();
    let gate = bench.launch_held_at(CONSOLE_GATE, false);
    let creating = bench.start_no_program_it_creates();
    std::fs::remove_file(gate).unwrap();
    bench.held_before_its_first_instruction(SERVER);
    creating.only_for_the_thread_in_it();
    for _ in 0..9 {
        bench.open(SHELL, &["/D", "/Q"], false, &[]);
    }
    wait_for("the ten terminals", || {
        (bench.everything.named(SHELL).len() == 10).then_some(())
    });
    bench.kill_server();
    bench.everything.all_end();
}

#[test]
fn a_guard_held_as_it_starts_ends_what_a_killed_server_left() {
    let (mut bench, guard) = Bench::with_a_guard_held_at_its_first_instruction();
    let never_started = bench.child_of_the_open_shell();
    bench.kill_server_and_end_the_shell_of(never_started);
    if bench.guards().contains(&guard) {
        resume_the_threads_of(guard);
    }
    bench.everything.all_end();
}

#[test]
fn a_guard_still_held_ends_with_a_server_that_ended_every_program() {
    let (mut bench, _) = Bench::with_a_guard_held_at_its_first_instruction();
    bench.child_of_the_open_shell();
    bench.stop_server();
    bench.everything.all_end();
}

#[test]
fn a_guard_still_held_outlives_a_stopped_server_that_left_a_console() {
    let (mut bench, guard) = Bench::with_a_guard_held_at_its_first_instruction();
    bench.child_of_the_open_shell();
    let console = bench.everything.named(CONSOLE)[0];
    suspend(console);
    bench.stop_server();
    assert!(bench.everything.named(CONSOLE).contains(&console));
    assert_ne!(bench.guards(), [0_u32; 0]);
    if bench.guards().contains(&guard) {
        resume_the_threads_of(guard);
    }
    bench.everything.all_end();
}

#[test]
fn a_guard_that_stays_held_is_replaced_without_another_terminal() {
    let (mut bench, held) = Bench::with_a_guard_held_at_its_first_instruction();
    let never_started = bench.child_of_the_open_shell();
    let replacement = bench.another_guard_than(held);
    wait_for("the end of the held guard", || {
        (bench.guards() == [replacement]).then_some(())
    });
    bench.kill_server_and_end_the_shell_of(never_started);
    bench.everything.all_end();
}

#[test]
fn a_guard_ended_as_it_starts_is_replaced_without_another_terminal() {
    let (mut bench, _) = Bench::with_a_guard_held_at_its_first_instruction();
    let never_started = bench.child_of_the_open_shell();
    let replacement = bench.end_the_guard_and_hold_the_one_that_took_over();
    bench.kill_server_and_end_the_shell_of(never_started);
    resume_the_threads_of(replacement);
    bench.everything.all_end();
}

#[test]
fn a_replacement_held_as_the_server_dies_ends_what_the_open_terminals_left() {
    let mut bench = Bench::new();
    let never_started = bench.child_of_the_shell("suspended");
    let replacement = bench.end_the_guard_and_hold_the_one_that_took_over();
    bench.kill_server_and_end_the_shell_of(never_started);
    resume_the_threads_of(replacement);
    bench.everything.all_end();
}

#[test]
fn a_program_detached_from_its_console_outlives_a_killed_server() {
    let mut bench = Bench::new();
    let detached = bench.child_of_the_shell("detached");
    bench.kill_server_and_end_the_shell_of(detached);
    let alone = wait_for("the end of the console and of its guard", || {
        let left = bench.everything.running();
        (left.len() <= 1).then_some(left)
    });
    assert_eq!(alone.first().map(|(pid, _)| *pid), Some(detached));
}

#[test]
fn a_program_slow_to_start_never_delays_a_terminal() {
    paneflow_host::console_guard::guard_with(env!("CARGO_BIN_EXE_paneflow-server").into());
    let _starting = paneflow_process::as_if_a_program_were_starting();
    let (tell, opened) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tell.send(paneflow_host::pty::open(portable_pty::PtySize::default()).map(drop))
    });
    opened.recv_timeout(OUTCOME_DEADLINE).unwrap().unwrap();
    let guards = paneflow_host::process::windows_process_entries_named()
        .unwrap()
        .into_iter()
        .filter(|process| {
            process.parent_pid == std::process::id() && process.name.eq_ignore_ascii_case(SERVER)
        });
    assert_eq!(guards.count(), 1);
}

#[test]
fn the_guard_keeps_the_copy_it_runs_from() {
    let copy = tempfile::tempdir().unwrap();
    let program = copy.path().join(SERVER);
    std::fs::copy(env!("CARGO_BIN_EXE_paneflow-server"), &program).unwrap();
    let lease = copy.path().join("server.lock");
    std::fs::write(&lease, "").unwrap();
    let server = Command::new(FIXTURE)
        .arg("idle")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = EndsWithTheTest(server);
    let mut guard = Command::new(&program)
        .arg(paneflow_host::console_guard::CONSOLE_GUARD_SUBCOMMAND)
        .arg(server.0.id().to_string())
        .arg(
            paneflow_peer::process_start_time(server.0.id())
                .unwrap()
                .to_string(),
        )
        .spawn()
        .unwrap();
    let lock = std::fs::File::open(&lease).unwrap();
    wait_for("the guard holding its copy", || match lock.try_lock() {
        Ok(()) => {
            lock.unlock().unwrap();
            None
        }
        Err(_) => Some(()),
    });
    assert!(guard.try_wait().unwrap().is_none());
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    guard.wait().unwrap();
    lock.try_lock().unwrap();
}

struct EndsWithTheTest(Child);

impl Drop for EndsWithTheTest {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn open_to_suspend(pid: u32) -> OwnedHandle {
    let process = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
    assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
    unsafe { OwnedHandle::from_raw_handle(process) }
}

fn suspend(pid: u32) {
    let process = open_to_suspend(pid);
    assert_eq!(unsafe { NtSuspendProcess(process.as_raw_handle()) }, 0);
}

fn resume(pid: u32) {
    let process = open_to_suspend(pid);
    assert_eq!(unsafe { NtResumeProcess(process.as_raw_handle()) }, 0);
}

fn end(pid: u32) -> OwnedHandle {
    let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    assert_ne!(unsafe { TerminateProcess(process.as_raw_handle(), 1) }, 0);
    process
}

fn handles_of(pid: u32) -> u32 {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut count = 0;
    let is_read = unsafe { GetProcessHandleCount(process.as_raw_handle(), &mut count) };
    assert_ne!(is_read, 0, "{}", std::io::Error::last_os_error());
    count
}

#[repr(align(16))]
struct Aligned(CONTEXT);

#[cfg(target_arch = "x86_64")]
fn instruction_of(thread: &OwnedHandle) -> u64 {
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_AMD64;
    context_of(thread, CONTEXT_CONTROL_AMD64).Rip
}

#[cfg(target_arch = "aarch64")]
fn instruction_of(thread: &OwnedHandle) -> u64 {
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_ARM64;
    context_of(thread, CONTEXT_CONTROL_ARM64).Pc
}

fn context_of(thread: &OwnedHandle, flags: u32) -> CONTEXT {
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = flags;
    let is_read = unsafe { GetThreadContext(thread.as_raw_handle(), &mut context.0) };
    assert_ne!(is_read, 0, "{}", std::io::Error::last_os_error());
    context.0
}

fn threads_of(pid: u32) -> Vec<OwnedHandle> {
    let listed = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    let listed = unsafe { OwnedHandle::from_raw_handle(listed) };
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut threads = Vec::new();
    let mut is_read = unsafe { Thread32First(listed.as_raw_handle(), &mut entry) };
    while is_read != 0 {
        if entry.th32OwnerProcessID == pid {
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT;
            let thread = unsafe { OpenThread(access, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                threads.push(unsafe { OwnedHandle::from_raw_handle(thread) });
            }
        }
        is_read = unsafe { Thread32Next(listed.as_raw_handle(), &mut entry) };
    }
    threads
}

fn suspend_the_threads_of(pid: u32) {
    for thread in threads_of(pid) {
        assert_ne!(unsafe { SuspendThread(thread.as_raw_handle()) }, u32::MAX);
    }
}

fn resume_the_threads_of(pid: u32) {
    for thread in threads_of(pid) {
        assert_ne!(unsafe { ResumeThread(thread.as_raw_handle()) }, u32::MAX);
    }
}

fn times_suspended(pid: u32) -> u32 {
    let threads = threads_of(pid);
    let thread = threads.first().expect("a process has a thread");
    let before = unsafe { SuspendThread(thread.as_raw_handle()) };
    unsafe { ResumeThread(thread.as_raw_handle()) };
    before
}
