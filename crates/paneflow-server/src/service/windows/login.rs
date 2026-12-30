use std::ffi::OsString;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use paneflow_host::bootstrap::{
    DetachedChild, OwnerLock, OwnerLockError, WINDOWS_RETRY_DELAYS, WINDOWS_RETRY_RESET,
    login_stop_event, login_supervisor_record, login_update_event, spawn_service_child,
};
use paneflow_host::service::{ServiceError, windows::login_arguments};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateEventW, INFINITE, WaitForMultipleObjects,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Stop,
    Update,
}

#[derive(Clone, Copy)]
enum Target {
    Child,
    Supervisor,
}

fn arguments(
    name: &str,
    original: &[OsString],
    registered: Result<Option<Vec<OsString>>, ServiceError>,
    target: Target,
) -> io::Result<Vec<OsString>> {
    let mut args = registered
        .map_err(io::Error::other)?
        .unwrap_or_else(|| original.to_vec());
    let flag = args
        .iter()
        .position(|arg| arg == "--windows-login")
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if args.get(flag + 1).is_none_or(|value| value != name) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    if matches!(target, Target::Child) {
        args.drain(flag..flag + 2);
    }
    Ok(args)
}

fn event(name: &[u16]) -> io::Result<OwnedHandle> {
    let sid = paneflow_process::rights::user_of_this_process()?;
    let rights: Vec<_> = format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let handle = unsafe { CreateEventW(&attributes, 1, 0, name.as_ptr()) };
    let error = unsafe { GetLastError() };
    unsafe { LocalFree(descriptor) };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    if error == ERROR_ALREADY_EXISTS {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    Ok(handle)
}

#[derive(Default)]
struct Recovery {
    restarts: usize,
    last_failure: Option<Instant>,
}

impl Recovery {
    fn after_failure(&mut self, now: Instant) -> Option<u32> {
        if self.last_failure.replace(now).is_some_and(|last| {
            now.duration_since(last).as_secs() >= u64::from(WINDOWS_RETRY_RESET)
        }) {
            self.restarts = 0;
        }
        WINDOWS_RETRY_DELAYS.get(self.restarts).copied()
    }
}

struct Supervisor<'a> {
    record: &'a Path,
    started_at: u64,
    stop: OwnedHandle,
    update: OwnedHandle,
    recovery: Recovery,
}

#[derive(PartialEq, Eq)]
enum State {
    Running,
    Waiting,
    Stopping,
    Failed,
}

impl Supervisor<'_> {
    fn publish(&self, state: State) -> io::Result<()> {
        let value = serde_json::json!({
            "pid": std::process::id(),
            "started_at": self.started_at,
            "restarts": self.recovery.restarts,
            "waiting": state == State::Waiting,
            "stopping": state == State::Stopping,
            "failed": state == State::Failed,
        });
        paneflow_home::write_atomically(self.record, &serde_json::to_vec(&value)?)
    }

    fn wait(&self, child: Option<&DetachedChild>, delay: u32) -> io::Result<Option<Request>> {
        let handles = [
            self.stop.as_raw_handle(),
            self.update.as_raw_handle(),
            child.map_or(null_mut(), AsRawHandle::as_raw_handle),
        ];
        let count = if child.is_some() { 3 } else { 2 };
        match unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, delay) } {
            WAIT_OBJECT_0 => Ok(Some(Request::Stop)),
            n if n == WAIT_OBJECT_0 + 1 => Ok(Some(Request::Update)),
            n if n == WAIT_OBJECT_0 + 2 || n == WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn supervise(
        &mut self,
        executable: &Path,
        mut arguments: Vec<OsString>,
        refresh: impl Fn() -> io::Result<Vec<OsString>>,
    ) -> io::Result<Request> {
        loop {
            self.publish(State::Running)?;
            if let Some(request) = self.wait(None, 0)? {
                return Ok(request);
            }
            let failure = match spawn_service_child(executable, &arguments, None) {
                Ok((mut child, stop)) => {
                    let request = self.wait(Some(&child), INFINITE);
                    if matches!(request, Ok(Some(_))) {
                        let _ = self.publish(State::Stopping);
                    }
                    drop(stop);
                    let status = child.wait()?;
                    if let Some(request) = request? {
                        return Ok(request);
                    }
                    if status.success() {
                        return Ok(Request::Stop);
                    }
                    io::Error::other(format!("the server exited with {status}"))
                }
                Err(error) => error,
            };
            let Some(delay) = self.recovery.after_failure(Instant::now()) else {
                self.publish(State::Failed)?;
                return Err(failure);
            };
            self.publish(State::Waiting)?;
            if let Some(request) = self.wait(None, delay)? {
                return Ok(request);
            }
            arguments = match refresh() {
                Ok(args) => args,
                Err(error) => {
                    self.publish(State::Failed)?;
                    return Err(error);
                }
            };
            self.recovery.restarts += 1;
        }
    }
}

pub fn run(home: &Path, name: &str) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let original: Vec<_> = std::env::args_os().skip(1).collect();
    if name != format!("PaneflowServer-{}", paneflow_home::home_fingerprint(home)) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let first = arguments(name, &original, Ok(None), Target::Child)?;
    let refresh = |target| arguments(name, &original, login_arguments(home), target);
    let record = login_supervisor_record(home);
    let request = {
        let _lock = match OwnerLock::acquire_at(&record.with_extension("lock"), Duration::ZERO) {
            Ok(lock) => lock,
            Err(OwnerLockError::Held(_)) => return Ok(()),
            Err(OwnerLockError::Io(error)) => return Err(error),
        };
        let pid = std::process::id();
        let mut supervisor = Supervisor {
            record: &record,
            started_at: paneflow_host::process::process_start_time(pid)
                .ok_or_else(|| io::Error::other("cannot identify the login supervisor"))?,
            stop: event(&login_stop_event(home, pid))?,
            update: event(&login_update_event(home, pid))?,
            recovery: Recovery::default(),
        };
        let request = supervisor.supervise(&executable, first, || refresh(Target::Child))?;
        let _ = std::fs::remove_file(record);
        request
    };
    if request == Request::Update {
        drop(
            Command::new(executable)
                .args(refresh(Target::Supervisor)?)
                .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_and_update_use_new_login_options_and_refuse_a_foreign_entry() {
        let original =
            ["serve", "--windows-login", "profile", "--log-level=info"].map(OsString::from);
        let updated = [
            "serve",
            "--windows-login",
            "profile",
            "--log-level",
            "debug",
        ]
        .map(OsString::from);
        let restart = |target, entry| arguments("profile", &original, entry, target);
        assert_eq!(
            restart(Target::Child, Ok(Some(updated.to_vec()))).unwrap(),
            ["serve", "--log-level", "debug"].map(OsString::from)
        );
        assert_eq!(
            restart(Target::Supervisor, Ok(Some(updated.to_vec()))).unwrap(),
            updated
        );
        assert_eq!(restart(Target::Supervisor, Ok(None)).unwrap(), original);
        for target in [Target::Child, Target::Supervisor] {
            let foreign = ServiceError::Foreign("Run".into());
            assert!(restart(target, Err(foreign)).is_err());
        }
    }

    #[test]
    fn two_retries_then_a_day_without_failure_resets_recovery() {
        let mut recovery = Recovery::default();
        let now = Instant::now();
        assert_eq!(recovery.after_failure(now), Some(10_000));
        recovery.restarts += 1;
        assert_eq!(recovery.after_failure(now), Some(60_000));
        recovery.restarts += 1;
        assert_eq!(recovery.after_failure(now), None);
        assert_eq!(
            recovery.after_failure(now + Duration::from_secs(86_400)),
            Some(10_000)
        );
        assert_eq!(recovery.restarts, 0);
    }
}
