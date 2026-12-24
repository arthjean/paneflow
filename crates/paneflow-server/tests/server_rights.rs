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
fn a_server_with_reduced_rights_runs_ordinary_and_sandboxed_programs_without_them() {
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
    for sandbox in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let created = asked(
            "session.create",
            json!({
                "cwd": folder.path(),
                "shell": "cmd.exe",
                "args": ["/d", "/k", "echo here>written.txt"],
                "sandbox": sandbox,
            }),
        );
        let deadline = Instant::now() + PATIENCE;
        while !folder.path().join("written.txt").exists() {
            assert!(Instant::now() < deadline, "sandbox {sandbox}: {created}");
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
    }
    asked("server.stop", json!({}));
    drop(client);
    assert!(server.ended_within(PATIENCE));
}
