use std::ffi::OsString;
use std::io::{self, Read as _};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_UNSUPPORTED_TYPE,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};

use super::scm::wide;
use super::{
    Activity, Command, Definition, LOGIN, Registration, Result, ServiceError, StartsAt, bootstrap,
    location, name, server, wait_until_stopped,
};
use crate::process::{ProcessIdentity, ProcessVerdict};

pub(super) const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn registry_error(code: u32) -> ServiceError {
    ServiceError::Refused(format!(
        "Windows login entry: {}",
        io::Error::from_raw_os_error(code as i32)
    ))
}

fn registered(home: &Path) -> Result<Option<Definition>> {
    let mut buffer = [0u16; 261];
    let mut size = size_of_val(&buffer) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide(&name(home)).as_ptr(),
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let foreign = || ServiceError::Foreign(location(home, StartsAt::Login));
    match code {
        ERROR_FILE_NOT_FOUND => return Ok(None),
        ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => return Err(foreign()),
        0 => {}
        _ => return Err(registry_error(code)),
    }
    let Some((&0, text)) = buffer[..size as usize / 2].split_last() else {
        return Err(foreign());
    };
    let line = String::from_utf16(text).map_err(|_| foreign())?;
    Command::read(&line, home, StartsAt::Login).map(Some)
}

fn enabled(home: &Path) -> Result<bool> {
    let mut value = [0u8; 12];
    let mut size = value.len() as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(APPROVED).as_ptr(),
            wide(&name(home)).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match code {
        ERROR_FILE_NOT_FOUND => Ok(true),
        0 => Ok(value[0] & 1 == 0),
        _ => Err(registry_error(code)),
    }
}

#[derive(Deserialize)]
struct Supervisor {
    #[serde(flatten)]
    process: ProcessIdentity,
    stopping: bool,
    waiting: bool,
    failed: bool,
    restarts: u32,
}

fn supervisor(home: &Path) -> Result<Option<Supervisor>> {
    let path = bootstrap::login_supervisor_record(home);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ServiceError::File(path, error)),
    };
    let record: Supervisor = serde_json::from_reader(file.take(4096)).map_err(|error| {
        ServiceError::Refused(format!(
            "Cannot verify the login server in {}: {error}",
            path.display()
        ))
    })?;
    if record.failed {
        return Ok(Some(record));
    }
    match record.process.verify() {
        ProcessVerdict::Live => Ok(Some(record)),
        ProcessVerdict::Gone => Ok(None),
        ProcessVerdict::Unverifiable => Err(ServiceError::Refused(
            "Windows cannot verify the login server process".into(),
        )),
    }
}

fn activity(record: &Supervisor, home: &Path) -> Activity {
    if record.failed {
        Activity::Failed
    } else if record.stopping {
        Activity::Stopping
    } else if record.waiting {
        Activity::Restarting
    } else if bootstrap::read_instance_record(home).is_some_and(|identity| {
        Path::new(&identity.endpoint) == paneflow_home::host_endpoint_path(home)
            && crate::process::process_is_running(identity.pid) == Some(true)
    }) {
        Activity::Running
    } else {
        Activity::Starting
    }
}

pub(super) fn read(home: &Path) -> Result<Option<Registration>> {
    let Some(definition) = registered(home)? else {
        return Ok(None);
    };
    let record = supervisor(home)?;
    Ok(Some(Registration {
        definition,
        enabled: enabled(home)?,
        activity: record
            .as_ref()
            .map_or(Activity::Stopped, |record| activity(record, home)),
        restarts: record.map(|record| record.restarts),
    }))
}

pub(super) fn install(
    home: &Path,
    command: &Command,
    existing: Option<&Registration>,
) -> Result<()> {
    if registered(home)?.as_ref() != existing.map(|item| &item.definition) {
        return Err(ServiceError::Foreign(location(home, StartsAt::Login)));
    }
    if !enabled(home)? {
        return Err(ServiceError::Refused("Windows has disabled this login entry. Enable it in Task Manager under Startup apps. Nothing was changed".into()));
    }
    let line = wide(&command.line());
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide(&name(home)).as_ptr(),
            REG_SZ,
            line.as_ptr().cast(),
            size_of_val(line.as_slice()) as u32,
        )
    };
    if code != 0 {
        return Err(registry_error(code));
    }
    Ok(())
}

fn arguments(definition: &Definition) -> Vec<OsString> {
    let mut args = bootstrap::service_arguments(&definition.home, &definition.executable, &[]);
    args.push(LOGIN.into());
    args.push(name(&definition.home).into());
    args.extend(definition.options.iter().map(OsString::from));
    args
}

pub fn login_arguments(home: &Path) -> Result<Option<Vec<OsString>>> {
    Ok(registered(home)?.as_ref().map(arguments))
}

pub(super) fn start_if_needed(
    activity: Activity,
    after_failures: bool,
    stop: impl FnOnce() -> Result<()>,
    start: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if after_failures && activity == Activity::Restarting {
        stop()?;
    } else if activity.may_have_programs() {
        return Ok(());
    }
    start()
}

pub(super) fn start(definition: &Definition) -> Result<()> {
    let token = bootstrap::ordinary_token_if_needed().map_err(|error| {
        ServiceError::Refused(format!("Cannot reduce login server privileges: {error}"))
    })?;
    let args = arguments(definition);
    let args: Vec<_> = args.iter().map(OsString::as_os_str).collect();
    let mut child = bootstrap::spawn_as(
        token.as_ref(),
        &server(&definition.executable),
        &args,
        None,
        None,
        None,
        &[],
    )
    .map_err(|error| ServiceError::Refused(error.to_string()))?;
    let deadline = Instant::now() + bootstrap::STARTUP_WAIT;
    loop {
        if supervisor(&definition.home)?.is_some_and(|record| !record.failed) {
            bootstrap::release_child(child);
            return Ok(());
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|error| ServiceError::Refused(error.to_string()))?
        {
            return Err(ServiceError::Refused(format!(
                "The login server stopped before registering: {status}"
            )));
        }
        if Instant::now() >= deadline {
            return Err(ServiceError::Refused(
                "The login server did not register in time".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn stop(home: &Path) -> Result<()> {
    let Some(record) = supervisor(home)?.filter(|record| !record.failed) else {
        return Ok(());
    };
    if !record.stopping {
        let signal = bootstrap::login_stop_event(home, record.process.pid);
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, signal.as_ptr()) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            if record.process.verify() == ProcessVerdict::Gone {
                return Ok(());
            }
            return Err(ServiceError::Refused(format!(
                "Cannot signal the login server: {error}"
            )));
        }
        let event = unsafe { OwnedHandle::from_raw_handle(handle) };
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(ServiceError::Refused(format!(
                "Cannot stop the login server: {}",
                io::Error::last_os_error()
            )));
        }
    }
    wait_until_stopped(|| {
        Ok(if record.process.verify() == ProcessVerdict::Gone {
            Activity::Stopped
        } else {
            Activity::Stopping
        })
    })
}

fn remove_entries(
    definition: &Definition,
    current: Option<&Definition>,
    mut delete: impl FnMut(&str) -> u32,
) -> Result<()> {
    if current != Some(definition) {
        return Err(ServiceError::Foreign(location(
            &definition.home,
            StartsAt::Login,
        )));
    }
    for key in [APPROVED, RUN] {
        match delete(key) {
            0 | ERROR_FILE_NOT_FOUND => {}
            code => return Err(registry_error(code)),
        }
    }
    Ok(())
}

pub(super) fn remove(definition: &Definition) -> Result<()> {
    let home = &definition.home;
    stop(home)?;
    let value = wide(&name(home));
    remove_entries(definition, registered(home)?.as_ref(), |key| unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), value.as_ptr())
    })?;
    let path = bootstrap::login_supervisor_record(home);
    if bootstrap::read_json_record::<Supervisor>(&path, 4096)
        .is_some_and(|record| record.failed || record.process.verify() == ProcessVerdict::Gone)
    {
        std::fs::remove_file(&path).map_err(|error| ServiceError::File(path, error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstall_clears_the_disabled_marker_only_for_the_unchanged_login_command() {
        let definition = Definition {
            executable: r"C:\Program Files\PaneFlow\paneflow.exe".into(),
            home: r"C:\Users\Alice\.paneflow".into(),
            starts_at: StartsAt::Login,
            options: vec![],
        };
        let mut other = definition.clone();
        other.options.push("--log-level=debug".into());
        for current in [None, Some(&other)] {
            assert!(matches!(
                remove_entries(&definition, current, |_| panic!("foreign registration")),
                Err(ServiceError::Foreign(_))
            ));
        }
        for marker in [0, ERROR_FILE_NOT_FOUND] {
            let mut keys = Vec::new();
            remove_entries(&definition, Some(&definition), |key| {
                keys.push(key.to_owned());
                if key == APPROVED { marker } else { 0 }
            })
            .unwrap();
            assert_eq!(keys, [APPROVED, RUN]);
        }
    }

    #[test]
    fn only_an_explicit_start_interrupts_a_pending_retry_before_launching_again() {
        for (activity, explicit, expected) in [
            (Activity::Restarting, true, "stop start"),
            (Activity::Restarting, false, ""),
            (Activity::Running, true, ""),
            (Activity::Starting, true, ""),
            (Activity::Stopped, true, "start"),
        ] {
            let calls = std::cell::RefCell::new(Vec::new());
            start_if_needed(
                activity,
                explicit,
                || {
                    calls.borrow_mut().push("stop");
                    Ok(())
                },
                || {
                    calls.borrow_mut().push("start");
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(calls.into_inner().join(" "), expected);
        }
        let error = start_if_needed(
            Activity::Restarting,
            true,
            || Err(ServiceError::Refused("still running".into())),
            || panic!("a second supervisor must not start"),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "still running");
    }

    #[test]
    fn run_launches_the_cli_but_the_manager_launches_a_supervisor_with_the_saved_options() {
        let definition = Definition {
            executable: r"C:\Program Files\PaneFlow\paneflow.exe".into(),
            home: r"C:\Users\Alice\.paneflow".into(),
            starts_at: StartsAt::Login,
            options: vec!["--log-level=debug".into()],
        };
        let args = arguments(&definition);
        let mut expected =
            bootstrap::service_arguments(&definition.home, &definition.executable, &[]);
        expected.push("--windows-login".into());
        expected.push(name(&definition.home).into());
        expected.push("--log-level=debug".into());
        assert_eq!(args, expected);
        assert!(
            Command::new(&definition)
                .unwrap()
                .line()
                .ends_with(r#""--" "--log-level=debug""#)
        );
    }

    #[test]
    fn a_reused_pid_does_not_identify_a_login_supervisor() {
        let home = tempfile::tempdir().unwrap();
        let path = bootstrap::login_supervisor_record(home.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(supervisor(home.path()).unwrap().is_none());
        let record = serde_json::json!({
            "pid": std::process::id(), "started_at": 1, "failed": false,
            "stopping": false, "waiting": false, "restarts": 0,
        });
        std::fs::write(&path, record.to_string()).unwrap();
        assert!(supervisor(home.path()).unwrap().is_none());
        std::fs::write(&path, "invalid").unwrap();
        assert!(supervisor(home.path()).is_err());
    }

    #[test]
    fn waiting_to_restart_and_exhausting_the_retries_are_distinct_states() {
        let mut record = Supervisor {
            process: ProcessIdentity::capture(std::process::id()),
            stopping: false,
            waiting: true,
            failed: false,
            restarts: 1,
        };
        let home = tempfile::tempdir().unwrap();
        assert_eq!(activity(&record, home.path()), Activity::Restarting);
        record.failed = true;
        assert_eq!(activity(&record, home.path()), Activity::Failed);
    }
}
