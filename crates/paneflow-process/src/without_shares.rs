use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, PipeReader, PipeWriter};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{OnceLock, PoisonError};

use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DuplicateTokenEx, GetTokenInformation, SecurityImpersonation,
    TokenGroups, TokenImpersonation, TokenUser, SID_AND_ATTRIBUTES, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_IMPERSONATE, TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, DeleteProcThreadAttributeList, GetCurrentProcess,
    InitializeProcThreadAttributeList, OpenProcessToken, SetThreadToken, UpdateProcThreadAttribute,
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use crate::windows_job::Job;

const SE_GROUP_ENABLED: u32 = 0x4;

pub(crate) const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;

pub(crate) const SE_GROUP_INTEGRITY: u32 = 0x20;

thread_local! {
    static REFUSALS_IN_FORCE: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn are_refused_on_this_thread() -> bool {
    REFUSALS_IN_FORCE.get() > 0
}

pub(crate) fn refuse_on_this_thread() -> io::Result<()> {
    if !are_refused_on_this_thread() {
        let token = token_for_threads()?.as_raw_handle();
        if unsafe { SetThreadToken(std::ptr::null(), token) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    REFUSALS_IN_FORCE.set(REFUSALS_IN_FORCE.get() + 1);
    Ok(())
}

pub(crate) fn allow_again_on_this_thread() {
    allow_again_by(|| unsafe { SetThreadToken(std::ptr::null(), std::ptr::null_mut()) } != 0);
}

fn allow_again_by(take_the_token_off: impl FnOnce() -> bool) {
    REFUSALS_IN_FORCE.set(REFUSALS_IN_FORCE.get() - 1);
    if !are_refused_on_this_thread() && !take_the_token_off() {
        end_the_process(&io::Error::last_os_error());
    }
}

fn end_the_process(error: &io::Error) -> ! {
    log::error!(
        "a thread cannot take back its access to network shares, so Paneflow ends: {error}"
    );
    log::logger().flush();
    std::process::abort();
}

fn token_for_threads() -> io::Result<&'static OwnedHandle> {
    static TOKEN: OnceLock<OwnedHandle> = OnceLock::new();
    if let Some(token) = TOKEN.get() {
        return Ok(token);
    }
    let primary = token_refused_by_every_share()?;
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            primary.as_raw_handle(),
            TOKEN_IMPERSONATE | TOKEN_QUERY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(TOKEN.get_or_init(|| unsafe { OwnedHandle::from_raw_handle(token) }))
}

pub(crate) struct Started {
    pub process: OwnedHandle,
    pub stdin: Option<PipeWriter>,
    pub stdout: PipeReader,
    pub stderr: PipeReader,
}

struct Ends {
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
}

pub(crate) fn start_in(job: &Job, command: &Command, feeds_stdin: bool) -> io::Result<Started> {
    let token = token_refused_by_every_share()?;
    let program = program_of(command)?;
    let mut line = command_line(&program, command)?;
    let program = wide(program.as_os_str())?;
    let environment = environment_of(command)?;
    let folder = command
        .get_current_dir()
        .map(|folder| wide(without_verbatim_prefix(folder).as_os_str()))
        .transpose()?;
    let folder = folder
        .as_ref()
        .map_or(std::ptr::null(), |folder| folder.as_ptr());

    let (stdout, its_stdout) = io::pipe()?;
    let (stderr, its_stderr) = io::pipe()?;
    let (its_stdin, stdin) = if feeds_stdin {
        let (its_stdin, stdin) = io::pipe()?;
        (OwnedHandle::from(its_stdin), Some(stdin))
    } else {
        (OwnedHandle::from(std::fs::File::open("NUL")?), None)
    };
    let ends = Ends {
        stdin: its_stdin,
        stdout: its_stdout.into(),
        stderr: its_stderr.into(),
    };
    let handles = [&ends.stdin, &ends.stdout, &ends.stderr].map(AsRawHandle::as_raw_handle);
    let jobs = [job.raw_handle()];
    let mut attributes = Attributes::holding(&[
        (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles),
        (PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs),
    ])?;
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = handles;
    startup.lpAttributeList = attributes.as_mut_ptr();
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    {
        let _alone = crate::LAUNCHES
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for handle in handles {
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let is_started = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                program.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                folder,
                &raw const startup.StartupInfo,
                &mut started,
            )
        } != 0;
        let error = io::Error::last_os_error();
        drop(ends);
        if !is_started {
            return Err(error);
        }
    }
    drop(unsafe { OwnedHandle::from_raw_handle(started.hThread) });
    Ok(Started {
        process: unsafe { OwnedHandle::from_raw_handle(started.hProcess) },
        stdin,
        stdout,
        stderr,
    })
}

pub struct Attributes(Vec<usize>);

impl Attributes {
    pub fn holding(lists: &[(u32, &[HANDLE])]) -> io::Result<Self> {
        let count = lists.len() as u32;
        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size) };
        let mut buffer = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let list = buffer.as_mut_ptr().cast();
        if size == 0 || unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = Self(buffer);
        for (attribute, handles) in lists {
            if unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    *attribute as usize,
                    handles.as_ptr().cast(),
                    size_of_val(*handles),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(attributes)
    }

    pub fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn program_of(command: &Command) -> io::Result<PathBuf> {
    let named = Path::new(command.get_program());
    let program = if named.components().count() > 1 {
        let is_named_in_full = named.extension().is_some();
        let with_extension = named.with_added_extension("exe");
        if is_named_in_full || !with_extension.exists() {
            named.to_path_buf()
        } else {
            with_extension
        }
    } else {
        folders_searched_for(command)
            .into_iter()
            .map(|folder| {
                let mut program = folder.join(named);
                if named.extension().is_none() {
                    program.set_extension("exe");
                }
                program
            })
            .find(|program| program.symlink_metadata().is_ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is on no local folder of the PATH", named.display()),
                )
            })?
    };
    let is_a_script = program.extension().is_some_and(|extension| {
        ["bat", "cmd"]
            .iter()
            .any(|script| extension.eq_ignore_ascii_case(script))
    });
    if is_a_script {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a script, not a program", program.display()),
        ));
    }
    Ok(program)
}

fn folders_searched_for(command: &Command) -> Vec<PathBuf> {
    let is_the_path = |key: &OsStr| key.eq_ignore_ascii_case("PATH");
    let of_the_child = command
        .get_envs()
        .find(|(key, _)| is_the_path(key))
        .and_then(|(_, value)| value.map(OsStr::to_os_string));
    let beside_paneflow = std::env::current_exe()
        .ok()
        .and_then(|program| program.parent().map(Path::to_path_buf));
    let of_windows = [GetSystemDirectoryW, GetWindowsDirectoryW].map(|ask| {
        let mut folder = vec![0_u16; 32 * 1024];
        let length = unsafe { ask(folder.as_mut_ptr(), folder.len() as u32) };
        PathBuf::from(OsString::from_wide(&folder[..length as usize]))
    });
    let split = |paths: Option<OsString>| {
        std::env::split_paths(&paths.unwrap_or_default()).collect::<Vec<_>>()
    };
    split(of_the_child)
        .into_iter()
        .chain(beside_paneflow)
        .chain(of_windows)
        .chain(split(std::env::var_os("PATH")))
        .filter(|folder| !folder.as_os_str().is_empty())
        .collect()
}

fn command_line(program: &Path, command: &Command) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut line = vec![QUOTE];
    line.extend(program.as_os_str().encode_wide());
    line.push(QUOTE);
    for argument in command.get_args() {
        let needs_quotes = argument.is_empty()
            || argument
                .encode_wide()
                .any(|unit| (*b" \t").map(u16::from).contains(&unit));
        line.push(b' '.into());
        line.extend(needs_quotes.then_some(QUOTE));
        let mut backslashes = 0;
        for unit in argument.encode_wide() {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH {
                backslashes + 1
            } else {
                0
            };
            line.push(unit);
        }
        if needs_quotes {
            line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            line.push(QUOTE);
        }
    }
    ended(line)
}

fn environment_of(command: &Command) -> io::Result<Vec<u16>> {
    let mut environment: BTreeMap<String, (OsString, OsString)> = std::env::vars_os()
        .map(|(key, value)| (known_as(&key), (key, value)))
        .collect();
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => {
                environment.insert(known_as(key), (key.to_os_string(), value.to_os_string()))
            }
            None => environment.remove(&known_as(key)),
        };
    }
    environment_block(environment.into_values())
}

fn known_as(key: &OsStr) -> String {
    key.to_string_lossy().to_uppercase()
}

pub(crate) fn environment_block(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> io::Result<Vec<u16>> {
    let sorted: BTreeMap<String, (OsString, OsString)> = variables
        .into_iter()
        .map(|(key, value)| (known_as(&key), (key, value)))
        .collect();
    let mut block = Vec::new();
    for (key, value) in sorted.into_values() {
        let mut entry = key;
        entry.push("=");
        entry.push(value);
        block.extend(wide(&entry)?);
    }
    block.push(0);
    Ok(block)
}

fn without_verbatim_prefix(folder: &Path) -> PathBuf {
    let is_on_a_drive = |path: &str| {
        path.as_bytes()
            .first_chunk()
            .is_some_and(|[letter, colon, slash]| {
                letter.is_ascii_alphabetic() && *colon == b':' && *slash == b'\\'
            })
    };
    folder
        .to_str()
        .and_then(|folder| folder.strip_prefix(r"\\?\"))
        .filter(|path| is_on_a_drive(path))
        .map_or_else(|| folder.to_path_buf(), PathBuf::from)
}

pub(crate) fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    ended(text.encode_wide().collect())
}

fn ended(mut text: Vec<u16>) -> io::Result<Vec<u16>> {
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name given to the program holds a zero character",
        ));
    }
    text.push(0);
    Ok(text)
}

fn token_refused_by_every_share() -> io::Result<OwnedHandle> {
    let own = token_of(
        unsafe { GetCurrentProcess() },
        TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY,
    )?;
    let user = information(&own, TokenUser)?;
    let groups = information(&own, TokenGroups)?;
    let user = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let groups = unsafe {
        let groups = groups.as_ptr().cast::<TOKEN_GROUPS>();
        std::slice::from_raw_parts(
            (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*groups).GroupCount as usize,
        )
    };
    let everyone_it_is: Vec<SID_AND_ATTRIBUTES> = groups
        .iter()
        .filter(|group| {
            group.Attributes & SE_GROUP_ENABLED != 0
                && group.Attributes & (SE_GROUP_USE_FOR_DENY_ONLY | SE_GROUP_INTEGRITY) == 0
        })
        .map(|group| group.Sid)
        .chain([user])
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        })
        .collect();
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe {
        CreateRestrictedToken(
            own.as_raw_handle(),
            0,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            everyone_it_is.len() as u32,
            everyone_it_is.as_ptr(),
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

pub(crate) fn token_of(process: HANDLE, access: u32) -> io::Result<OwnedHandle> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process, access, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

pub(crate) fn information(
    token: &OwnedHandle,
    class: TOKEN_INFORMATION_CLASS,
) -> io::Result<Vec<u64>> {
    let token = token.as_raw_handle();
    let mut size = 0;
    unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut size) };
    let mut buffer = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
    if size == 0
        || unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), size, &mut size) }
            == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

#[cfg(test)]
#[path = "without_shares_tests.rs"]
mod tests;
