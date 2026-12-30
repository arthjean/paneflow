use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use paneflow_host::bootstrap;
use windows_sys::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};

pub mod login;

pub fn open_log(home: &Path) -> io::Result<()> {
    std::fs::create_dir_all(paneflow_home::host_dir_in(home))?;
    let (_, file) = bootstrap::writable_log(home)?;
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(file);
    Ok(())
}

struct Service {
    name: Vec<u16>,
    arguments: Vec<OsString>,
}

static SERVICE: OnceLock<Service> = OnceLock::new();
static RUNNING: Mutex<Option<(usize, io::PipeWriter)>> = Mutex::new(None);

fn service(name: &str, mut arguments: Vec<OsString>) -> Option<Service> {
    let flag = arguments
        .iter()
        .position(|arg| arg == "--windows-service")?;
    if name.is_empty() || arguments.get(flag + 1)? != name {
        return None;
    }
    arguments.drain(flag..flag + 2);
    Some(Service {
        name: name.encode_utf16().chain([0]).collect(),
        arguments,
    })
}

pub fn dispatch(name: &str) -> i32 {
    let Some(service) = service(name, std::env::args_os().skip(1).collect()) else {
        return crate::EXIT_USAGE;
    };
    let mut name = service.name.clone();
    if SERVICE.set(service).is_err() {
        return crate::EXIT_RUNTIME;
    }
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        eprintln!(
            "paneflow-server: cannot connect to the Windows service manager: {}",
            io::Error::last_os_error()
        );
        return crate::EXIT_RUNTIME;
    }
    crate::EXIT_OK
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let Some(service) = SERVICE.get() else {
        return;
    };
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(service.name.as_ptr(), Some(control), null()) };
    if handle.is_null() {
        std::process::exit(crate::EXIT_RUNTIME);
    }
    if let Err(code) = finish(supervise(handle, service), |state| report(handle, state)) {
        std::process::exit(code);
    }
}

fn finish(
    result: io::Result<i32>,
    announce: impl FnOnce(u32) -> io::Result<()>,
) -> Result<(), i32> {
    match result.unwrap_or(crate::EXIT_RUNTIME) {
        crate::EXIT_OK => announce(SERVICE_STOPPED).map_err(|_| crate::EXIT_RUNTIME),
        code => Err(code),
    }
}

fn supervise(handle: SERVICE_STATUS_HANDLE, service: &Service) -> io::Result<i32> {
    report(handle, SERVICE_START_PENDING)?;
    let (mut child, stop) =
        bootstrap::spawn_service(&std::env::current_exe()?, &service.arguments)?;
    {
        let mut running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
        *running = Some((handle as usize, stop));
        if let Err(error) = report(handle, SERVICE_RUNNING) {
            running.take();
            drop(running);
            let _ = child.wait();
            return Err(error);
        }
    }
    let ended = child.wait();
    RUNNING
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    ended.map(|status| status.code().unwrap_or(crate::EXIT_RUNTIME))
}

unsafe extern "system" fn control(command: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match command {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            let mut running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
            if let Some((handle, stop)) = running.take() {
                let _ = report(handle as SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING);
                drop(stop);
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

fn report(handle: SERVICE_STATUS_HANDLE, state: u32) -> io::Result<()> {
    if unsafe { SetServiceStatus(handle, &status(state)) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn status(state: u32) -> SERVICE_STATUS {
    let pending = matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: NO_ERROR,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: u32::from(pending),
        dwWaitHint: if pending { 65_000 } else { 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    fn arguments() -> Vec<OsString> {
        let mut args = bootstrap::service_arguments(
            Path::new(r"C:\State home"),
            Path::new(r"C:\Program Files\Paneflow\paneflow.exe"),
            &[],
        );
        args.extend(["--windows-service", "PaneflowServer-123"].map(OsString::from));
        args
    }

    #[test]
    fn the_service_child_gets_the_configured_home_and_options_without_a_dispatcher() {
        let mut args = arguments();
        args.extend(["--config", r"C:\My files\settings.lua"].map(OsString::from));
        let child = service("PaneflowServer-123", args).unwrap();
        let expected = bootstrap::service_arguments(
            Path::new(r"C:\State home"),
            Path::new(r"C:\Program Files\Paneflow\paneflow.exe"),
            &["--config".into(), r"C:\My files\settings.lua".into()],
        );
        assert_eq!(child.arguments, expected);
    }

    #[test]
    fn options_cannot_start_the_dispatcher_during_validation_or_override_its_child() {
        let parse = |extra: &[&str]| {
            let mut args = vec![OsString::from("paneflow-server")];
            args.extend(arguments());
            args.extend(extra.iter().map(OsString::from));
            crate::Cli::try_parse_from(args)
        };
        assert!(parse(&[]).is_ok());
        for flag in [
            "--elevated",
            "--check-options",
            "--ready-stdout",
            "--reduced-rights",
        ] {
            assert!(parse(&[flag]).is_err(), "{flag}");
        }
        assert!(parse(&["--windows-service", "another"]).is_err());
        assert!(parse(&["--windows-login", "another"]).is_err());
        assert!(parse(&["--as-service", "another"]).is_err());
    }

    #[test]
    fn a_service_cannot_consume_the_stop_pipe_as_an_enrollment_key() {
        let cli = crate::Cli::try_parse_from([
            "paneflow-server",
            "serve",
            "--as-service",
            r"C:\paneflow.exe",
            "--check-options",
            "--tailscale",
            "--tailscale-auth-key-file",
            "-",
        ])
        .unwrap();
        let crate::Command::Serve(asked) = cli.command else {
            unreachable!()
        };
        assert!(crate::unusable(&asked).unwrap().contains("standard input"));
    }

    #[test]
    fn only_a_running_service_accepts_stop() {
        for state in [SERVICE_START_PENDING, SERVICE_STOP_PENDING] {
            let pending = status(state);
            assert_eq!(pending.dwControlsAccepted, 0);
            assert_ne!(pending.dwWaitHint, 0);
        }
        assert_eq!(
            status(SERVICE_RUNNING).dwControlsAccepted,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        );
        let stopped = status(SERVICE_STOPPED);
        assert_eq!(stopped.dwControlsAccepted, 0);
        assert_eq!(stopped.dwWin32ExitCode, NO_ERROR);
    }

    #[test]
    fn the_dispatcher_exits_without_reporting_stopped_on_a_crash_or_failed_start() {
        let mut announced = Vec::new();
        let mut announce = |state| {
            announced.push(state);
            Ok(())
        };
        assert_eq!(finish(Ok(42), &mut announce), Err(42));
        assert_eq!(
            finish(Err(io::Error::other("startup failed")), &mut announce),
            Err(crate::EXIT_RUNTIME)
        );
        assert_eq!(
            finish(Ok(super::super::STOPPED_ON_REQUEST), announce),
            Ok(())
        );
        assert_eq!(announced, [SERVICE_STOPPED]);
    }
}
