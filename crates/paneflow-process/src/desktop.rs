use std::ffi::OsString;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Security::{EqualSid, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, GetCurrentProcess, OpenProcess, CREATE_NEW_CONSOLE,
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    STARTUPINFOEXW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

use crate::rights::{kept_by_this_process, ordinary_token};
use crate::without_shares::{environment_block, information, token_of, wide, Attributes};

#[derive(Debug)]
pub struct Started {
    pub process: OwnedHandle,
    pub pid: u32,
    pub rights: RightsOf,
    pub refused_by_the_desktop: Option<io::Error>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightsOf {
    ThisProgram,
    TheDesktop,
    AnOrdinaryProgram,
}

enum Starter {
    ThisProgram,
    TheDesktop(OwnedHandle),
    AnOrdinaryProgram(OwnedHandle),
}

impl Starter {
    fn rights(&self) -> RightsOf {
        match self {
            Self::ThisProgram => RightsOf::ThisProgram,
            Self::TheDesktop(_) => RightsOf::TheDesktop,
            Self::AnOrdinaryProgram(_) => RightsOf::AnOrdinaryProgram,
        }
    }
}

pub fn start_as_the_user_would(
    program: &Path,
    folder: &Path,
    environment: Vec<(OsString, OsString)>,
) -> io::Result<Started> {
    let environment = environment_block(environment)?;
    let start_by = |starter: Starter| start(&starter, program, folder, &environment);
    if matches!(kept_by_this_process(), Ok(None)) {
        return start_by(Starter::ThisProgram);
    }
    let refused =
        match desktop_of_this_user().and_then(|desktop| start_by(Starter::TheDesktop(desktop))) {
            Ok(started) => return Ok(started),
            Err(error) => error,
        };
    match ordinary_token().and_then(|token| start_by(Starter::AnOrdinaryProgram(token))) {
        Ok(started) => Ok(Started {
            refused_by_the_desktop: Some(refused),
            ..started
        }),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("{error}; the desktop could not start it either: {refused}"),
        )),
    }
}

fn desktop_of_this_user() -> io::Result<OwnedHandle> {
    let mut pid = 0;
    let window = unsafe { GetShellWindow() };
    if window.is_null() || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 {
        return Err(io::Error::other("no desktop is running"));
    }
    let desktop = unsafe {
        OpenProcess(
            PROCESS_CREATE_PROCESS | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if desktop.is_null() {
        return Err(io::Error::last_os_error());
    }
    let desktop = unsafe { OwnedHandle::from_raw_handle(desktop) };
    let user_of = |process| information(&token_of(process, TOKEN_QUERY)?, TokenUser);
    let its_user = user_of(desktop.as_raw_handle())?;
    let own_user = user_of(unsafe { GetCurrentProcess() })?;
    let is_the_same = unsafe {
        EqualSid(
            (*its_user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            (*own_user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        )
    } != 0;
    if is_the_same {
        Ok(desktop)
    } else {
        Err(io::Error::other("the desktop belongs to another user"))
    }
}

fn start(
    starter: &Starter,
    program: &Path,
    folder: &Path,
    environment: &[u16],
) -> io::Result<Started> {
    let name = wide(program.as_os_str())?;
    let mut quoted = OsString::from("\"");
    quoted.push(program);
    quoted.push("\"");
    let mut line = wide(&quoted)?;
    let folder = wide(folder.as_os_str())?;
    let parent = match starter {
        Starter::TheDesktop(desktop) => Some([desktop.as_raw_handle()]),
        Starter::ThisProgram | Starter::AnOrdinaryProgram(_) => None,
    };
    let mut attributes = parent
        .as_ref()
        .map(|parent| Attributes::holding(&[(PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, parent)]))
        .transpose()?;
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attributes
        .as_mut()
        .map_or(null_mut(), Attributes::as_mut_ptr);
    let flags = CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let is_started = unsafe {
        match starter {
            Starter::AnOrdinaryProgram(token) => CreateProcessAsUserW(
                token.as_raw_handle(),
                name.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                environment.as_ptr().cast(),
                folder.as_ptr(),
                &raw const startup.StartupInfo,
                &mut started,
            ),
            Starter::ThisProgram | Starter::TheDesktop(_) => CreateProcessW(
                name.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                environment.as_ptr().cast(),
                folder.as_ptr(),
                &raw const startup.StartupInfo,
                &mut started,
            ),
        }
    } != 0;
    if !is_started {
        return Err(io::Error::last_os_error());
    }
    drop(unsafe { OwnedHandle::from_raw_handle(started.hThread) });
    Ok(Started {
        process: unsafe { OwnedHandle::from_raw_handle(started.hProcess) },
        pid: started.dwProcessId,
        rights: starter.rights(),
        refused_by_the_desktop: None,
    })
}

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod tests;
