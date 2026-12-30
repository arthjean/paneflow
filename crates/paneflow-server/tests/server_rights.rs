use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::time::{Duration, Instant};

use paneflow_process::rights::{
    ORDINARY_INTEGRITY, integrity_of_process, integrity_of_this_process, ordinary_token,
};
use serde_json::{Value, json};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};

use crate::one_server::{PATIENCE, control, host_identity, server_executable};

pub(crate) fn ordinary() -> bool {
    integrity_of_this_process().unwrap() <= ORDINARY_INTEGRITY
}

fn at_login(home: &Path) -> crate::one_server::Server {
    let name = format!("PaneflowServer-{}", paneflow_home::home_fingerprint(home));
    crate::one_server::serve(
        home,
        &server_executable(),
        &[
            "--as-service",
            home.join("unverified.exe").to_str().unwrap(),
            "--windows-login",
            &name,
        ],
    )
}

fn supervisor_finished(mut server: crate::one_server::Server) {
    let process = server.child.as_ref().unwrap();
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), PATIENCE.as_millis() as u32) },
        0
    );
    let status = server.child.take().unwrap().wait().unwrap();
    assert!(status.success(), "{status}");
}

#[test]
fn the_windows_service_at_login_waits_for_a_shutdown_and_exits_successfully() {
    if paneflow_process::rights::ran_with_ordinary_rights(
        the_windows_service_at_login_waits_for_a_shutdown_and_exits_successfully,
    )
    .unwrap()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let server = at_login(home.path());
    let identity = host_identity(home.path());
    assert_ne!(identity.pid, server.child.as_ref().unwrap().id());
    supervisor_finished(at_login(home.path()));
    assert_eq!(identity.pid, host_identity(home.path()).pid);
    paneflow_host::bootstrap::stop_incompatible_host(
        home.path(),
        &paneflow_home::host_endpoint_path(home.path()),
        |_| {},
    )
    .unwrap();
    supervisor_finished(server);
    assert!(!paneflow_host::bootstrap::login_supervisor_record(home.path()).exists());
    assert!(!paneflow_bootstrap::paths::ai_hook_binary_path_in(home.path()).exists());
}

#[test]
fn the_windows_service_at_login_can_update_and_stop_during_recovery() {
    use paneflow_host::bootstrap::{login_stop_event, login_supervisor_record, login_update_event};
    use windows_sys::Win32::System::Threading::{
        EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_TERMINATE, SetEvent,
    };

    if paneflow_process::rights::ran_with_ordinary_rights(
        the_windows_service_at_login_can_update_and_stop_during_recovery,
    )
    .unwrap()
    {
        return;
    }
    let signal = |name: Vec<u16>| {
        let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        assert!(!event.is_null());
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        assert_ne!(unsafe { SetEvent(event.as_raw_handle()) }, 0);
    };
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let record = login_supervisor_record(home);
    let crash_and_wait = || {
        let pid = host_identity(home).pid;
        let process = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        assert!(!process.is_null());
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        assert_eq!(host_identity(home).pid, pid);
        assert_ne!(unsafe { TerminateProcess(process.as_raw_handle(), 1) }, 0);
        let deadline = Instant::now() + PATIENCE;
        loop {
            let state: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
            if state["waiting"] == true {
                return state["pid"].as_u64().unwrap() as u32;
            }
            assert!(Instant::now() < deadline, "{state}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let server = at_login(home);
    let original = crash_and_wait();
    assert_eq!(original, server.child.as_ref().unwrap().id());
    signal(login_update_event(home, original));
    supervisor_finished(server);
    let updated = crash_and_wait();
    assert_ne!(updated, original);
    signal(login_stop_event(home, updated));
    let deadline = Instant::now() + PATIENCE;
    while record.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_windows_service_child_runs_with_reduced_rights_and_stops_when_its_dispatcher_leaves() {
    use paneflow_host::bootstrap::{log_path_in, spawn_service};
    let home = tempfile::tempdir().unwrap();
    let install = tempfile::tempdir().unwrap();
    let executable = install.path().join("paneflow-server.exe");
    let controller = install.path().join("paneflow.exe");
    std::fs::hard_link(server_executable(), &executable)
        .or_else(|_| std::fs::copy(server_executable(), &executable).map(|_| ()))
        .unwrap();
    std::fs::write(&controller, "test controller").unwrap();
    let retired = paneflow_bootstrap::paths::retired_bridge_path_in(home.path());
    std::fs::create_dir_all(retired.parent().unwrap()).unwrap();
    std::fs::write(&retired, "retired").unwrap();
    let args = [
        "--home".into(),
        home.path().into(),
        "serve".into(),
        "--as-service".into(),
        controller.into(),
        "--log-level=info".into(),
    ];
    let (mut child, stop) = spawn_service(&executable, &args).unwrap();
    let identity = host_identity(home.path());
    assert_eq!(
        integrity_of_process(identity.pid).unwrap(),
        ORDINARY_INTEGRITY
    );
    drop(stop);
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the server did not stop when the service closed its pipe");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
    assert!(log.contains("stopped on request"), "{log}");
    assert!(
        paneflow_bootstrap::paths::ai_hook_binary_path_in(home.path()).is_file(),
        "{log}"
    );
    assert!(
        paneflow_bootstrap::paths::resume_binary_path_in(home.path()).is_file(),
        "{log}"
    );
    assert!(!retired.exists(), "{log}");
    let tmux = paneflow_host::tmux_compat::compat_dir_in(home.path()).join("tmux.exe");
    assert_eq!(std::fs::read_to_string(tmux).unwrap(), "test controller");
    assert!(
        !paneflow_home::host_dir_in(home.path())
            .join("restoring")
            .exists()
    );
}

pub(crate) struct Reduced(OwnedHandle, u32);

impl Reduced {
    pub(crate) fn serve(home: &Path) -> Self {
        let line = format!(
            "\"{}\" --home \"{}\" serve --reduced-rights",
            server_executable().display(),
            home.display()
        );
        let mut line: Vec<u16> = std::ffi::OsStr::new(&line)
            .encode_wide()
            .chain([0])
            .collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let token = ordinary_token().unwrap();
        let created = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_NO_WINDOW,
                std::ptr::null(),
                std::ptr::null(),
                &startup,
                &mut started,
            )
        };
        assert_ne!(created, 0, "{}", std::io::Error::last_os_error());
        drop(unsafe { OwnedHandle::from_raw_handle(started.hThread) });
        Self(
            unsafe { OwnedHandle::from_raw_handle(started.hProcess) },
            started.dwProcessId,
        )
    }

    pub(crate) fn ended_within(&self, patience: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), patience.as_millis() as u32) == 0 }
    }
}

impl Drop for Reduced {
    fn drop(&mut self) {
        if !self.ended_within(Duration::ZERO) {
            unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
            self.ended_within(PATIENCE);
        }
    }
}

#[test]
fn a_server_with_reduced_rights_runs_its_programs_without_them() {
    let home = tempfile::tempdir().unwrap();
    let server = Reduced::serve(home.path());
    assert_eq!(host_identity(home.path()).pid, server.1);
    assert_eq!(integrity_of_process(server.1).unwrap(), ORDINARY_INTEGRITY);
    let mut client = control(home.path());
    let mut asked = |method: &str, payload: Value| {
        let answer = client.call(method, payload).unwrap();
        assert!(answer.get("error").is_none(), "{method}: {answer}");
        answer["payload"].clone()
    };
    let folder = tempfile::tempdir().unwrap();
    let created = asked(
        "session.create",
        json!({
            "cwd": folder.path(),
            "shell": "cmd.exe",
            "args": ["/d", "/k", "echo here>written.txt"],
        }),
    );
    let deadline = Instant::now() + PATIENCE;
    while !folder.path().join("written.txt").exists() {
        assert!(Instant::now() < deadline, "{created}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let session = created["session"].clone();
    let pid = loop {
        let seen = asked("session.inspect", json!({"session": session}));
        if let Some(pid) = seen["process"]["pid"].as_u64() {
            break pid;
        }
        assert!(Instant::now() < deadline, "{seen}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        integrity_of_process(pid as u32).unwrap(),
        ORDINARY_INTEGRITY
    );
    asked("session.stop", json!({"session": session}));
    asked("server.stop", json!({}));
    drop(client);
    assert!(server.ended_within(PATIENCE));
}
