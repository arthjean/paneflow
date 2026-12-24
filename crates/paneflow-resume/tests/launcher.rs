#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions, Stream};
use interprocess::TryClone;
use paneflow_resume_handoff::{CwdSource, Handoff};
use serde_json::{json, Value};

const RESUME: &str = env!("CARGO_BIN_EXE_paneflow-resume");
const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";
const SESSION: &str = "550e8400-e29b-41d4-a716-446655440000";
const DEADLINE: Duration = Duration::from_secs(10);

fn workspace_binary(name: &str) -> PathBuf {
    let path = Path::new(RESUME).parent().unwrap().join(name);
    assert!(
        path.is_file(),
        "{} is missing: build the workspace binaries first (cargo build --workspace, or run the suite with --workspace)",
        path.display()
    );
    path
}

struct MockHost {
    endpoint: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl MockHost {
    fn start(directory: &Path) -> Self {
        let endpoint = directory.join("host.sock");
        let listener = ListenerOptions::new()
            .name(endpoint.as_path().to_fs_name::<GenericFilePath>().unwrap())
            .create_sync()
            .unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    return;
                };
                serve(stream, &recorded);
            }
        });
        Self { endpoint, requests }
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn serve(stream: Stream, recorded: &Mutex<Vec<Value>>) {
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let Some(request) = read_call(&mut reader) else {
        return;
    };
    recorded
        .lock()
        .unwrap()
        .push(json!({"method": request["method"], "params": request["payload"]}));
    let body = json!({"payload": {}}).to_string();
    let _ = writer.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

fn read_call(reader: &mut BufReader<Stream>) -> Option<Value> {
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    if !request_line.starts_with("POST /api/call ") {
        return None;
    }
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn resume_attempt(outcome: Value) -> Value {
    let mut params = json!({"session": SESSION, "attempt": ATTEMPT});
    params
        .as_object_mut()
        .unwrap()
        .extend(outcome.as_object().unwrap().clone());
    json!({"method": "session.resume_attempt", "params": params})
}

struct Bench {
    root: tempfile::TempDir,
    launcher: PathBuf,
    host: MockHost,
}

impl Bench {
    fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let bin = root.path().join("helpers");
        std::fs::create_dir_all(&bin).unwrap();
        let launcher = bin.join("paneflow-resume");
        std::fs::copy(RESUME, &launcher).unwrap();
        let host = MockHost::start(root.path());
        Self {
            root,
            launcher,
            host,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn handoff(&self, argv: &[&str], cwd: &Path, source: CwdSource) -> PathBuf {
        let path = self.path("resume.handoff");
        let text = paneflow_resume_handoff::encode(&Handoff {
            attempt: ATTEMPT.to_owned(),
            cwd: cwd.display().to_string(),
            cwd_source: source,
            program_path: None,
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            variables: Vec::new(),
        });
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    fn command(&self, handoff: &Path, path_var: &str) -> Command {
        let mut command = Command::new(&self.launcher);
        command
            .arg(handoff)
            .env("PATH", path_var)
            .env("PANEFLOW_SESSION_ID", SESSION)
            .env("PANEFLOW_HOST_ENDPOINT", &self.host.endpoint)
            .env_remove("PANEFLOW_HOOK_LOG");
        command
    }

    fn run(&self, handoff: &Path, path_var: &str) -> Output {
        self.command(handoff, path_var).output().unwrap()
    }
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[cfg(target_os = "linux")]
fn process_arguments(pid: u32) -> Vec<u8> {
    std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn process_executable(pid: u32) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/exe"))
}

#[cfg(target_os = "macos")]
fn process_arguments(pid: u32) -> Vec<u8> {
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return Vec::new();
    };
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    let probed = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if probed != 0 || size == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u8; size];
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 || size < 4 {
        return Vec::new();
    }
    buffer.truncate(size);
    let count = usize::try_from(i32::from_ne_bytes([
        buffer[0], buffer[1], buffer[2], buffer[3],
    ]))
    .unwrap_or(0);
    let rest = &buffer[4..];
    let Some(after_path) = rest.iter().position(|byte| *byte == 0) else {
        return Vec::new();
    };
    let Some(start) = rest[after_path..]
        .iter()
        .position(|byte| *byte != 0)
        .map(|offset| after_path + offset)
    else {
        return Vec::new();
    };
    let mut arguments = Vec::new();
    for field in rest[start..].split(|byte| *byte == 0).take(count) {
        arguments.extend_from_slice(field);
        arguments.push(0);
    }
    arguments
}

#[cfg(target_os = "macos")]
fn process_executable(pid: u32) -> PathBuf {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let written = unsafe {
        libc::proc_pidpath(
            libc::c_int::try_from(pid).unwrap(),
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer.len()).unwrap(),
        )
    };
    buffer.truncate(usize::try_from(written).unwrap_or(0));
    PathBuf::from(String::from_utf8(buffer).unwrap())
}

fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "the outcome never came");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_handoff_is_deleted_before_the_program_starts() {
    let bench = Bench::new();
    let seen = bench.path("seen");
    let handoff_path = bench.path("resume.handoff");
    let program = bench.path("program");
    write_script(
        &program,
        &format!(
            "if [ -e '{}' ]; then echo present > '{}'; else echo absent > '{}'; fi\n",
            handoff_path.display(),
            seen.display(),
            seen.display()
        ),
    );
    let program_text = program.display().to_string();
    let handoff = bench.handoff(&[&program_text], bench.root.path(), CwdSource::Report);
    let output = bench.run(&handoff, "/usr/bin:/bin");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "absent\n");
    assert!(!handoff.exists());
}

#[test]
fn the_program_keeps_the_launcher_pid_and_receives_argv0_as_written() {
    let bench = Bench::new();
    let sleep = ["/usr/bin/sleep", "/bin/sleep"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap();
    let dir = Path::new(sleep).parent().unwrap().display().to_string();
    let handoff = bench.handoff(&["sleep", "30"], bench.root.path(), CwdSource::Spawn);
    let mut child = bench.command(&handoff, &dir).spawn().unwrap();
    let pid = child.id();
    let cmdline = || process_arguments(pid);
    wait_for(|| cmdline().starts_with(b"sleep\0"));
    assert_eq!(cmdline(), b"sleep\x0030\0");
    assert_eq!(
        std::fs::canonicalize(process_executable(pid)).unwrap(),
        std::fs::canonicalize(sleep).unwrap()
    );
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_bare_program_is_found_on_the_launchers_path_so_an_agent_shim_first_on_path_runs() {
    let bench = Bench::new();
    let shims = bench.path("shims");
    let real = bench.path("real");
    std::fs::create_dir_all(&shims).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    std::fs::copy(workspace_binary("paneflow-shim"), shims.join("claude")).unwrap();
    let marker = bench.path("marker");
    write_script(
        &real.join("claude"),
        &format!(
            "printf '%s|%s\\n' \"$PANEFLOW_SHIM_TARGET\" \"$*\" > '{}'\n",
            marker.display()
        ),
    );
    let handoff = bench.handoff(
        &["claude", "--resume", "abc"],
        bench.root.path(),
        CwdSource::Spawn,
    );
    let path_var = format!("{}:{}:/usr/bin:/bin", shims.display(), real.display());
    let output = bench.run(&handoff, &path_var);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        format!("{}|--resume abc\n", real.join("claude").display())
    );
}

#[test]
fn an_absolute_program_starts_without_a_path_lookup() {
    let bench = Bench::new();
    let marker = bench.path("marker");
    let program = bench.path("absolute-program");
    write_script(&program, &format!("echo ran > '{}'\n", marker.display()));
    let program_text = program.display().to_string();
    let handoff = bench.handoff(&[&program_text], bench.root.path(), CwdSource::Spawn);
    let output = bench.run(&handoff, "");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran\n");
}

#[test]
fn a_program_that_is_not_found_exits_127_names_itself_and_reports_the_failure() {
    let bench = Bench::new();
    let handoff = bench.handoff(
        &["paneflow-no-such-program"],
        bench.root.path(),
        CwdSource::Spawn,
    );
    let empty = bench.path("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let output = bench.run(&handoff, &empty.display().to_string());
    assert_eq!(output.status.code(), Some(127));
    assert_eq!(
        stderr(&output),
        "paneflow-resume: paneflow-no-such-program: not found\n"
    );
    assert_eq!(
        bench.host.requests(),
        [resume_attempt(
            json!({"outcome": "failed", "reason": "not_found"})
        )]
    );
}

#[test]
fn a_started_program_is_reported_with_the_launcher_pid_before_it_runs() {
    let bench = Bench::new();
    let marker = bench.path("marker");
    let program = bench.path("program");
    write_script(&program, &format!("echo \"$$\" > '{}'\n", marker.display()));
    let program_text = program.display().to_string();
    let handoff = bench.handoff(&[&program_text], bench.root.path(), CwdSource::Spawn);
    let output = bench.run(&handoff, "/usr/bin:/bin");
    assert!(output.status.success(), "{}", stderr(&output));
    let pid: u32 = std::fs::read_to_string(&marker)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        bench.host.requests(),
        [resume_attempt(json!({"outcome": "started", "pid": pid}))]
    );
}

#[test]
fn a_missing_report_directory_blocks_the_resume_and_another_source_stays_in_place() {
    let bench = Bench::new();
    let marker = bench.path("marker");
    let program = bench.path("program");
    write_script(&program, &format!("pwd > '{}'\n", marker.display()));
    let program_text = program.display().to_string();
    let gone = bench.path("deleted-directory");
    let handoff = bench.handoff(&[&program_text], &gone, CwdSource::Report);
    let output = bench.run(&handoff, "/usr/bin:/bin");
    assert_eq!(output.status.code(), Some(126));
    assert!(!marker.exists());
    assert_eq!(
        bench.host.requests(),
        [resume_attempt(
            json!({"outcome": "failed", "reason": "cwd_missing"})
        )]
    );

    let handoff = bench.handoff(&[&program_text], &gone, CwdSource::Owner);
    let output = bench
        .command(&handoff, "/usr/bin:/bin")
        .current_dir(bench.root.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        Path::new(std::fs::read_to_string(&marker).unwrap().trim_end()),
        std::fs::canonicalize(bench.root.path()).unwrap()
    );
}

#[test]
fn a_handoff_with_another_mode_or_behind_a_link_is_refused_with_126() {
    let bench = Bench::new();
    let marker = bench.path("marker");
    let program = bench.path("program");
    write_script(&program, &format!("echo ran > '{}'\n", marker.display()));
    let program_text = program.display().to_string();
    let handoff = bench.handoff(&[&program_text], bench.root.path(), CwdSource::Spawn);
    std::fs::set_permissions(&handoff, std::fs::Permissions::from_mode(0o644)).unwrap();
    let output = bench.run(&handoff, "/usr/bin:/bin");
    assert_eq!(output.status.code(), Some(126));
    assert!(stderr(&output).contains("mode 0600"), "{}", stderr(&output));
    assert!(handoff.exists());

    std::fs::set_permissions(&handoff, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = bench.path("link.handoff");
    std::os::unix::fs::symlink(&handoff, &link).unwrap();
    let output = bench.run(&link, "/usr/bin:/bin");
    assert_eq!(output.status.code(), Some(126));
    assert!(handoff.exists());
    assert!(!marker.exists());
}

#[test]
fn a_missing_or_malformed_handoff_exits_126_without_starting_anything() {
    let bench = Bench::new();
    let output = bench.run(&bench.path("never-written.handoff"), "/usr/bin:/bin");
    assert_eq!(output.status.code(), Some(126));
    let output = Command::new(&bench.launcher)
        .env("PANEFLOW_SESSION_ID", SESSION)
        .env("PANEFLOW_HOST_ENDPOINT", &bench.host.endpoint)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126));

    let malformed = bench.path("malformed.handoff");
    std::fs::write(
        &malformed,
        format!("paneflow-resume 1\nattempt {ATTEMPT}\ncwd Lw== spawn\nenv UEFUSD0v\n"),
    )
    .unwrap();
    std::fs::set_permissions(&malformed, std::fs::Permissions::from_mode(0o600)).unwrap();
    let output = bench.run(&malformed, "/usr/bin:/bin");
    assert_eq!(output.status.code(), Some(126));
    assert!(!malformed.exists());
    assert_eq!(
        bench.host.requests(),
        [resume_attempt(
            json!({"outcome": "failed", "reason": "handoff_invalid"})
        )]
    );
}
