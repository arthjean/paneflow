use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};

use widestring::U16CStr;
use windows_sys::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NEVER_STARTED,
    ERROR_SERVICE_NOT_ACTIVE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::*;

use super::{
    Activity, Command, Registration, Result, ServiceError, StartsAt, account, bootstrap, location,
    name, protected, wait_until_stopped,
};

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub(super) fn failure(error: io::Error) -> ServiceError {
    ServiceError::Refused(format!("Windows service: {error}"))
}

fn checked(ok: i32) -> Result<()> {
    if ok == 0 {
        Err(failure(io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> Result<Handle> {
    let handle = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT | access) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::PermissionDenied && access != 0 {
            return Err(ServiceError::Refused("Installing a Windows service requires an administrator terminal. Install at login instead or run this command as administrator. Nothing was changed".into()));
        }
        return Err(ServiceError::Unavailable(format!(
            "Windows service manager: {error}. Nothing was changed"
        )));
    }
    Ok(Handle(handle))
}

pub(super) fn available() -> Result<()> {
    manager(0).map(drop)
}

fn open(home: &Path, access: u32) -> Result<Option<Handle>> {
    let manager = manager(0)?;
    let handle = unsafe {
        OpenServiceW(
            manager.0,
            wide(&name(home)).as_ptr(),
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | access,
        )
    };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Ok(None);
        }
        if error.kind() == io::ErrorKind::PermissionDenied
            && access & (SERVICE_CHANGE_CONFIG | DELETE) != 0
        {
            return Err(ServiceError::Refused("Changing or removing a Windows service requires an administrator terminal. Nothing was changed".into()));
        }
        return Err(failure(error));
    }
    Ok(Some(Handle(handle)))
}

fn owned(home: &Path, access: u32) -> Result<Handle> {
    let service = open(home, access)?
        .ok_or_else(|| ServiceError::Refused("The Windows service is gone".into()))?;
    inspect(home, &service)?;
    Ok(service)
}

fn status(service: &Handle) -> Result<Activity> {
    let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    checked(unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&raw mut status).cast(),
            size_of_val(&status) as u32,
            &mut 0,
        )
    })?;
    let activity = match status.dwCurrentState {
        SERVICE_RUNNING => Activity::Running,
        SERVICE_START_PENDING => Activity::Starting,
        SERVICE_STOP_PENDING => Activity::Stopping,
        SERVICE_STOPPED if matches!(status.dwWin32ExitCode, 0 | ERROR_SERVICE_NEVER_STARTED) => {
            Activity::Stopped
        }
        SERVICE_STOPPED => Activity::Failed,
        _ => Activity::Unknown,
    };
    Ok(activity)
}

fn inspect(home: &Path, service: &Handle) -> Result<Registration> {
    let mut data = [0u64; 1024];
    let config = data.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    checked(unsafe { QueryServiceConfigW(service.0, config, size_of_val(&data) as u32, &mut 0) })?;
    let config = unsafe { &*config };
    let foreign = || ServiceError::Foreign(location(home, StartsAt::Boot));
    if config.dwServiceType != SERVICE_WIN32_OWN_PROCESS
        || config.lpServiceStartName.is_null()
        || config.lpBinaryPathName.is_null()
    {
        return Err(foreign());
    }
    let account = unsafe { U16CStr::from_ptr_str(config.lpServiceStartName) }.to_string_lossy();
    if !account::is_current(&account)? {
        return Err(foreign());
    }
    let line = unsafe { U16CStr::from_ptr_str(config.lpBinaryPathName) }.to_string_lossy();
    let definition = Command::read(&line, home, StartsAt::Boot)?;
    Ok(Registration {
        definition,
        enabled: config.dwStartType == SERVICE_AUTO_START,
        activity: status(service)?,
        restarts: None,
    })
}

pub(super) fn read(home: &Path) -> Result<Option<Registration>> {
    open(home, 0)?
        .map(|service| inspect(home, &service))
        .transpose()
}

fn recovery() -> [SC_ACTION; 3] {
    let [first, second] = bootstrap::WINDOWS_RETRY_DELAYS;
    [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: first,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: second,
        },
        SC_ACTION {
            Type: SC_ACTION_NONE,
            Delay: 0,
        },
    ]
}

fn control_rights(sid: &str) -> String {
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;CCLCRPWP;;;{sid})")
}

fn configure(service: &Handle) -> Result<()> {
    let mut actions = recovery();
    let recovery = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: bootstrap::WINDOWS_RETRY_RESET,
        lpRebootMsg: null_mut(),
        lpCommand: null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    checked(unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            (&raw const recovery).cast(),
        )
    })?;
    let mut descriptor = null_mut();
    let rights = wide(&control_rights(&account::sid()?));
    checked(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let result = checked(unsafe {
        SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, descriptor)
    });
    unsafe { LocalFree(descriptor) };
    result
}

fn update(service: &Handle, line: &[u16]) -> Result<()> {
    checked(unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            SERVICE_AUTO_START,
            SERVICE_NO_CHANGE,
            line.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    })
}

pub(super) fn install(home: &Path, command: &Command, existing: bool) -> Result<()> {
    let manager = manager(SC_MANAGER_CREATE_SERVICE)?;
    protected::require_trusted_program(Path::new(&command.program))?;
    let line = wide(&command.line());
    let account = account::user()?;
    let name = wide(&name(home));
    account::authorize(&account, |password| {
        if existing {
            return update(&owned(home, SERVICE_CHANGE_CONFIG)?, &line);
        }
        let handle = unsafe {
            CreateServiceW(
                manager.0,
                name.as_ptr(),
                null(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DISABLED,
                SERVICE_ERROR_NORMAL,
                line.as_ptr(),
                null(),
                null_mut(),
                null(),
                wide(&account).as_ptr(),
                password.as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(failure(io::Error::last_os_error()));
        }
        let service = Handle(handle);
        let result = configure(&service).and_then(|_| update(&service, &line));
        if result.is_err() {
            checked(unsafe { DeleteService(service.0) })?;
        }
        result
    })
}

pub(super) fn start(home: &Path) -> Result<()> {
    let service = owned(home, SERVICE_START)?;
    if unsafe { StartServiceW(service.0, 0, null()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
            return Err(failure(error));
        }
    }
    Ok(())
}

fn stop_service(service: &Handle) -> Result<()> {
    let activity = status(service)?;
    if !activity.may_have_programs() {
        return Ok(());
    }
    let mut report: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if activity != Activity::Stopping
        && unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut report) } == 0
    {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_SERVICE_NOT_ACTIVE as i32) {
            return Err(failure(error));
        }
    }
    wait_until_stopped(|| status(service))
}

pub(super) fn stop(home: &Path) -> Result<()> {
    stop_service(&owned(home, SERVICE_STOP)?)
}

pub(super) fn remove(home: &Path) -> Result<()> {
    let service = owned(home, DELETE | SERVICE_STOP)?;
    stop_service(&service)?;
    checked(unsafe { DeleteService(service.0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_retries_after_ten_and_sixty_seconds_then_waits_for_an_explicit_start() {
        let actions = recovery().map(|action| (action.Type, action.Delay));
        assert_eq!(
            actions,
            [
                (SC_ACTION_RESTART, 10_000),
                (SC_ACTION_RESTART, 60_000),
                (SC_ACTION_NONE, 0)
            ]
        );
        assert_eq!(bootstrap::WINDOWS_RETRY_RESET, 86_400);
    }

    #[test]
    fn an_ordinary_token_can_control_its_service_but_cannot_replace_the_program() {
        assert_eq!(
            control_rights("S-1-5-21-9"),
            "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;CCLCRPWP;;;S-1-5-21-9)"
        );
    }
}
