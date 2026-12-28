#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::{ClientHello, CreateSession, HostClient};

const OUTCOME_DEADLINE: Duration = Duration::from_secs(120);
const FIXTURE: &str = env!("CARGO_BIN_EXE_paneflow-session-fixture");
const PROGRAM_GATE: &str = "PANEFLOW_TEST_CHILD_START_GATE";

#[derive(Clone, Copy, PartialEq)]
enum Held {
    BeforeExec,
    AfterExec,
}

fn trace(request: libc::c_uint, pid: i32, data: usize) {
    let done = unsafe { libc::ptrace(request, pid, std::ptr::null_mut::<libc::c_void>(), data) };
    let error = std::io::Error::last_os_error();
    assert!(
        done == 0 || error.raw_os_error() == Some(libc::ESRCH),
        "ptrace {request} of {pid}: {error}"
    );
}

fn next_event() -> (i32, i32) {
    let deadline = Instant::now() + OUTCOME_DEADLINE;
    loop {
        let mut status = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::WNOHANG) };
        assert!(pid >= 0, "{}", std::io::Error::last_os_error());
        if pid > 0 {
            return (pid, status);
        }
        assert!(Instant::now() < deadline, "no traced process moved");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn is_over(status: i32) -> bool {
    libc::WIFEXITED(status) || libc::WIFSIGNALED(status)
}

fn go_on(pid: i32, status: i32) {
    let signal = if status >> 16 == 0 {
        libc::WSTOPSIG(status)
    } else {
        0
    };
    trace(libc::PTRACE_CONT, pid, signal as usize);
}

fn runs_the_fixture(pid: i32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .is_ok_and(|program| program == Path::new(FIXTURE).canonicalize().unwrap())
}

struct Launch {
    server: Child,
    gate: PathBuf,
    _root: tempfile::TempDir,
}

impl Launch {
    fn held_at_its_gate() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let gate = root.path().join("gate");
        let server = Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
            .arg("--home")
            .arg(&home)
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let endpoint = paneflow_host::endpoint::host_endpoint_path(&home);
        let deadline = Instant::now() + OUTCOME_DEADLINE;
        let mut client = loop {
            match HostClient::connect(&endpoint, &ClientHello::local("killed-launch-test")) {
                Ok(client) => break client,
                Err(error) => assert!(Instant::now() < deadline, "{error}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let asked = CreateSession {
            shell: Some(FIXTURE.to_owned()),
            args: vec!["idle".to_owned()],
            cwd: Some(root.path().display().to_string()),
            env: [(PROGRAM_GATE.to_owned(), gate.display().to_string())].into(),
            ..CreateSession::default()
        };
        std::thread::spawn(move || {
            let _ = client.create(&asked);
        });
        while !gate.exists() {
            assert!(
                Instant::now() < deadline,
                "the launch never reached its gate"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self {
            server,
            gate,
            _root: root,
        }
    }

    fn trace_every_thread(&self) {
        let options = libc::PTRACE_O_TRACEFORK
            | libc::PTRACE_O_TRACEVFORK
            | libc::PTRACE_O_TRACECLONE
            | libc::PTRACE_O_TRACEEXEC
            | libc::PTRACE_O_EXITKILL;
        for thread in std::fs::read_dir(format!("/proc/{}/task", self.server.id())).unwrap() {
            let thread = thread.unwrap().file_name();
            let thread = thread.to_str().unwrap().parse().unwrap();
            trace(libc::PTRACE_SEIZE, thread, options as usize);
        }
    }

    fn is_a_thread(&self, pid: i32) -> bool {
        Path::new(&format!("/proc/{}/task/{pid}", self.server.id())).exists()
    }

    fn program_held(&self, at: Held) -> i32 {
        loop {
            let (pid, status) = next_event();
            if is_over(status) {
                continue;
            }
            let is_held = match at {
                Held::BeforeExec => !self.is_a_thread(pid),
                Held::AfterExec => status >> 16 == libc::PTRACE_EVENT_EXEC && runs_the_fixture(pid),
            };
            if is_held {
                return pid;
            }
            go_on(pid, status);
        }
    }

    fn kill_server(&mut self) {
        self.server.kill().unwrap();
        loop {
            let (pid, status) = next_event();
            if is_over(status) && pid == self.server.id() as i32 {
                return;
            }
            if !is_over(status) {
                go_on(pid, status);
            }
        }
    }
}

fn a_program_held_ends_with_its_terminal(at: Held) {
    let mut launch = Launch::held_at_its_gate();
    launch.trace_every_thread();
    std::fs::remove_file(&launch.gate).unwrap();
    let program = launch.program_held(at);
    launch.kill_server();
    trace(libc::PTRACE_CONT, program, 0);
    let mut has_run = at == Held::AfterExec;
    let end = loop {
        let (pid, status) = next_event();
        if pid == program && is_over(status) {
            break status;
        }
        if is_over(status) {
            continue;
        }
        has_run |= pid == program && runs_the_fixture(pid);
        go_on(pid, status);
    };
    assert!(has_run, "the held process was not the program");
    assert!(libc::WIFSIGNALED(end), "status {end:#x}");
    assert_eq!(libc::WTERMSIG(end), libc::SIGHUP);
}

#[test]
fn a_server_killed_between_fork_and_exec_leaves_no_program() {
    a_program_held_ends_with_its_terminal(Held::BeforeExec);
}

#[test]
fn a_server_killed_as_its_program_begins_leaves_no_program() {
    a_program_held_ends_with_its_terminal(Held::AfterExec);
}
