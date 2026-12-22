use paneflow_program_resume::rules::{
    Fact, OwnerFacts, ParentKind, ParentProgram, PathStyle, is_shell,
};

const PANEFLOW_PROGRAMS: [&str; 3] = ["paneflow", "paneflow-resume", "paneflow-shim"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchPaths {
    pub path: Option<String>,
    pub pathext: Option<String>,
}

pub fn environment_variables(pid: u32) -> Option<Vec<String>> {
    os::environment_variables(pid)
}

pub fn read(pid: u32, parents: Fact<Vec<ParentKind>>) -> OwnerFacts {
    let facts = read_loaded_image(pid).unwrap_or_default();
    OwnerFacts { parents, ..facts }
}

fn read_image(pid: u32) -> OwnerFacts {
    let environment = os::environment_variables(pid)
        .map(|variables| search_paths(variables.iter().map(String::as_str), PathStyle::host()));
    OwnerFacts {
        executable: os::executable(pid).into(),
        argv: crate::process::process_argv(pid).into(),
        path: environment.as_ref().map(|paths| paths.path.clone()).into(),
        pathext: environment.and_then(|paths| paths.pathext),
        cwd: os::cwd(pid).into(),
        ..OwnerFacts::default()
    }
}

#[cfg(target_os = "linux")]
fn read_loaded_image(pid: u32) -> Option<OwnerFacts> {
    const LOAD_CHECKS: u32 = 10;
    const FIRST_LOAD_PAUSE: std::time::Duration = std::time::Duration::from_micros(50);
    let stat_path = format!("/proc/{pid}/stat");
    let image = || std::fs::read(&stat_path).map_or(ImageState::Gone, |stat| image_state(&stat));
    for check in 0..LOAD_CHECKS {
        if check > 0 {
            std::thread::sleep(FIRST_LOAD_PAUSE * 2u32.pow(check - 1));
        }
        match image() {
            ImageState::Gone => return None,
            ImageState::Loading => {}
            before @ ImageState::InPlace { .. } => {
                let value = read_image(pid);
                if image() == before {
                    return Some(value);
                }
            }
        }
    }
    log::debug!(
        "paneflow-host: process {pid} was still loading a program when its facts were read"
    );
    None
}

#[cfg(not(target_os = "linux"))]
fn read_loaded_image(pid: u32) -> Option<OwnerFacts> {
    Some(read_image(pid))
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageState {
    InPlace {
        start_code: u64,
        end_code: u64,
        start_stack: u64,
    },
    Loading,
    Gone,
}

#[cfg(any(target_os = "linux", test))]
fn image_state(stat: &[u8]) -> ImageState {
    const STATE_FIELD: usize = 3;
    const START_CODE_FIELD: usize = 26;
    let Some(command_end) = stat.iter().rposition(|byte| *byte == b')') else {
        return ImageState::Gone;
    };
    let Ok(after_command) = std::str::from_utf8(&stat[command_end + 1..]) else {
        return ImageState::Gone;
    };
    let mut fields = after_command.split_ascii_whitespace();
    if fields
        .next()
        .is_none_or(|state| state.len() != 1 || matches!(state, "Z" | "X"))
    {
        return ImageState::Gone;
    }
    let mut addresses = fields.skip(START_CODE_FIELD - STATE_FIELD - 1);
    let mut address = || addresses.next()?.parse::<u64>().ok();
    let (start_code, end_code, start_stack) = (address(), address(), address());
    match (start_code, end_code, start_stack) {
        (Some(start_code), Some(end_code), Some(start_stack))
            if (end_code == 0 || start_stack == 0)
                && (start_code, end_code, start_stack) != (1, 1, 0) =>
        {
            ImageState::Loading
        }
        (Some(start_code), Some(end_code), Some(start_stack)) => ImageState::InPlace {
            start_code,
            end_code,
            start_stack,
        },
        _ => ImageState::Gone,
    }
}

pub fn cwd(pid: u32) -> Option<String> {
    os::cwd(pid)
}

pub fn user(pid: u32) -> Fact<String> {
    live_user(pid).unwrap_or(Fact::Unreadable)
}

pub(crate) fn live_user(pid: u32) -> Option<Fact<String>> {
    #[cfg(windows)]
    return os::live_user(pid);
    #[cfg(not(windows))]
    Some(os::user(pid).into())
}

pub fn search_paths<'a>(
    variables: impl IntoIterator<Item = &'a str>,
    style: PathStyle,
) -> SearchPaths {
    let mut paths = SearchPaths::default();
    for variable in variables {
        let Some((key, value)) = variable.split_once('=').filter(|(key, _)| !key.is_empty()) else {
            continue;
        };
        let named = |wanted: &str| match style {
            PathStyle::Unix => key == wanted,
            PathStyle::Windows => key.eq_ignore_ascii_case(wanted),
        };
        if named("PATH") {
            paths.path = Some(value.to_owned());
        } else if style == PathStyle::Windows && named("PATHEXT") {
            paths.pathext = Some(value.to_owned());
        }
    }
    paths
}

pub fn parent_kind(
    executable: Option<&str>,
    name: Option<&str>,
    helper_dir: Option<&str>,
    style: PathStyle,
) -> ParentKind {
    let Some(program) = executable.or(name).filter(|program| !program.is_empty()) else {
        return ParentKind::Other;
    };
    let in_helper_dir = executable.zip(helper_dir).is_some_and(|(executable, dir)| {
        let parent = &executable[..executable.len() - style.file_name(executable).len()];
        style.is_absolute(executable) && style.is_absolute(dir) && style.same_path(dir, parent)
    });
    let stem = style.program_name(style.file_name(program), None);
    let paneflow_program = PANEFLOW_PROGRAMS
        .iter()
        .any(|known| style.same_name(stem, known));
    if in_helper_dir || paneflow_program {
        ParentKind::Paneflow
    } else if is_shell(program, style) {
        ParentKind::Shell
    } else {
        ParentKind::Other
    }
}

pub fn running_program_kind(
    executable: Option<&str>,
    name: Option<&str>,
    helper_dir: Option<&str>,
) -> ParentKind {
    let style = PathStyle::host();
    let kind = parent_kind(executable, name, helper_dir, style);
    let in_the_real_helper_dir = || {
        executable.zip(helper_dir).is_some_and(|(executable, dir)| {
            style.is_absolute(executable)
                && style.is_absolute(dir)
                && crate::resume_rules::is_directly_in(
                    std::path::Path::new(executable),
                    std::path::Path::new(dir),
                )
        })
    };
    if kind != ParentKind::Paneflow && in_the_real_helper_dir() {
        ParentKind::Paneflow
    } else {
        kind
    }
}

pub fn parents_of(chain: &[paneflow_peer::Ancestor], helper_dir: Option<&str>) -> Vec<ParentKind> {
    chain
        .iter()
        .map(|ancestor| {
            let executable = ancestor
                .executable
                .as_deref()
                .and_then(std::path::Path::to_str);
            running_program_kind(executable, ancestor.name.as_deref(), helper_dir)
        })
        .collect()
}

pub fn parent_programs_of(chain: &[paneflow_peer::Ancestor]) -> Vec<Fact<ParentProgram>> {
    chain.iter().map(parent_program).collect()
}

fn parent_program(ancestor: &paneflow_peer::Ancestor) -> Fact<ParentProgram> {
    let Some(executable) = ancestor
        .executable
        .as_deref()
        .and_then(std::path::Path::to_str)
        .filter(|executable| PathStyle::host().is_absolute(executable))
    else {
        return Fact::Unreadable;
    };
    let Some(argv) = crate::process::process_argv(ancestor.pid) else {
        return Fact::Unreadable;
    };
    if paneflow_peer::process_start_time(ancestor.pid) != Some(ancestor.started_at) {
        return Fact::Unreadable;
    }
    Fact::Known(ParentProgram::from_argv(executable.to_owned(), &argv))
}

#[cfg(any(target_os = "macos", test))]
fn procargs2_environment(buffer: &[u8]) -> Option<Vec<String>> {
    let argc = usize::try_from(i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?)).ok()?;
    let rest = &buffer[4..];
    let mut cursor = rest.iter().position(|byte| *byte == 0)?;
    while rest.get(cursor) == Some(&0) {
        cursor += 1;
    }
    for _ in 0..argc {
        let end = rest.get(cursor..)?.iter().position(|byte| *byte == 0)?;
        cursor = cursor.checked_add(end + 1)?;
    }
    let mut variables = Vec::new();
    while let Some(suffix) = rest.get(cursor..) {
        let end = suffix
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(suffix.len());
        if end == 0 {
            break;
        }
        variables.push(String::from_utf8_lossy(&suffix[..end]).into_owned());
        cursor = cursor.checked_add(end + 1)?;
    }
    Some(variables)
}

#[cfg(target_os = "linux")]
mod os {
    const DELETED_SUFFIX: &str = " (deleted)";

    pub fn executable(pid: u32) -> Option<String> {
        let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let path = path.to_str()?;
        (path.starts_with('/') && !path.ends_with(DELETED_SUFFIX)).then(|| path.to_owned())
    }

    pub fn environment_variables(pid: u32) -> Option<Vec<String>> {
        let bytes = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let variables: Vec<String> = bytes
            .split(|byte| *byte == 0)
            .filter(|variable| !variable.is_empty())
            .map(|variable| String::from_utf8_lossy(variable).into_owned())
            .collect();
        Some(variables)
    }

    pub fn cwd(pid: u32) -> Option<String> {
        let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        let path = path.to_str()?;
        (path.starts_with('/') && !path.ends_with(DELETED_SUFFIX)).then(|| path.to_owned())
    }

    pub fn user(pid: u32) -> Option<String> {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::metadata(format!("/proc/{pid}"))
            .ok()
            .map(|metadata| metadata.uid().to_string())
    }
}

#[cfg(target_os = "macos")]
mod os {
    const PATH_BUFFER_BYTES: usize = 4 * 1024;

    pub fn executable(pid: u32) -> Option<String> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut buffer = vec![0u8; PATH_BUFFER_BYTES];
        let written = unsafe {
            libc::proc_pidpath(
                pid,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len() as u32,
            )
        };
        let written = usize::try_from(written)
            .ok()
            .filter(|written| *written > 0)?;
        buffer.truncate(written);
        let path = String::from_utf8(buffer).ok()?;
        path.starts_with('/').then_some(path)
    }

    pub fn environment_variables(pid: u32) -> Option<Vec<String>> {
        let buffer = crate::process::kernel_process_arguments(pid)?;
        super::procargs2_environment(&buffer)
    }

    pub fn cwd(pid: u32) -> Option<String> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                info.as_mut_ptr().cast::<libc::c_void>(),
                size,
            )
        };
        if written != size {
            return None;
        }
        let info = unsafe { info.assume_init() };
        let bytes: Vec<u8> = info
            .pvi_cdir
            .vip_path
            .iter()
            .flatten()
            .map(|byte| *byte as u8)
            .take_while(|byte| *byte != 0)
            .collect();
        let path = String::from_utf8(bytes).ok()?;
        path.starts_with('/').then_some(path)
    }

    pub fn user(pid: u32) -> Option<String> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast::<libc::c_void>(),
                size,
            )
        };
        (written == size).then(|| unsafe { info.assume_init() }.pbi_uid.to_string())
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::mem;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

    use paneflow_program_resume::rules::PathStyle;
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::{HANDLE, LocalFree, UNICODE_STRING, WAIT_TIMEOUT};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PEB, PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
        QueryFullProcessImageNameW, WaitForSingleObject,
    };

    const MAX_ENVIRONMENT_BYTES: usize = 1024 * 1024;
    const MAX_DIRECTORY_BYTES: usize = 64 * 1024;
    #[cfg(target_pointer_width = "64")]
    const ENVIRONMENT_SIZE_OFFSET: usize = 0x3F0;
    #[cfg(target_pointer_width = "32")]
    const ENVIRONMENT_SIZE_OFFSET: usize = 0x290;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ParametersHead {
        maximum_length: u32,
        length: u32,
        flags: u32,
        debug_flags: u32,
        console_handle: *mut c_void,
        console_flags: u32,
        standard_input: *mut c_void,
        standard_output: *mut c_void,
        standard_error: *mut c_void,
        current_directory: UNICODE_STRING,
        current_directory_handle: *mut c_void,
        dll_path: UNICODE_STRING,
        image_path_name: UNICODE_STRING,
        command_line: UNICODE_STRING,
        environment: *mut c_void,
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = {
        assert!(mem::offset_of!(ParametersHead, current_directory) == 0x38);
        assert!(mem::offset_of!(ParametersHead, command_line) == 0x70);
        assert!(mem::offset_of!(ParametersHead, environment) == 0x80);
    };

    fn open(pid: u32, access: u32) -> Option<OwnedHandle> {
        if pid == 0 {
            return None;
        }
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub fn executable(pid: u32) -> Option<String> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut buffer = vec![0u16; 32 * 1024];
        let mut length = buffer.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process.as_raw_handle(),
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut length,
            )
        };
        (ok != 0).then(|| String::from_utf16_lossy(&buffer[..length as usize]))
    }

    fn read_remote<T: Copy>(handle: HANDLE, address: usize) -> Option<T> {
        let mut value: T = unsafe { mem::zeroed() };
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                address as *const c_void,
                (&mut value as *mut T).cast(),
                mem::size_of::<T>(),
                &mut read,
            )
        };
        (ok != 0 && read == mem::size_of::<T>()).then_some(value)
    }

    fn read_wide(handle: HANDLE, address: usize, bytes: usize) -> Option<Vec<u16>> {
        if address == 0 || bytes == 0 || !bytes.is_multiple_of(2) {
            return None;
        }
        let mut units = vec![0u16; bytes / 2];
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                address as *const c_void,
                units.as_mut_ptr().cast(),
                bytes,
                &mut read,
            )
        };
        (ok != 0 && read == bytes).then_some(units)
    }

    fn with_parameters<T>(
        pid: u32,
        read: impl FnOnce(HANDLE, usize, &ParametersHead) -> Option<T>,
    ) -> Option<T> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)?;
        let handle = process.as_raw_handle();
        let mut info: PROCESS_BASIC_INFORMATION = unsafe { mem::zeroed() };
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                ProcessBasicInformation,
                (&mut info as *mut PROCESS_BASIC_INFORMATION).cast(),
                mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status < 0 || info.PebBaseAddress.is_null() {
            return None;
        }
        let peb: PEB = read_remote(handle, info.PebBaseAddress as usize)?;
        let address = peb.ProcessParameters as usize;
        if address == 0 {
            return None;
        }
        let head: ParametersHead = read_remote(handle, address)?;
        read(handle, address, &head)
    }

    pub fn environment_variables(pid: u32) -> Option<Vec<String>> {
        with_parameters(pid, |handle, address, head| {
            if (head.length as usize) < ENVIRONMENT_SIZE_OFFSET + mem::size_of::<usize>() {
                return None;
            }
            let size: usize = read_remote(handle, address + ENVIRONMENT_SIZE_OFFSET)?;
            let size = size.min(MAX_ENVIRONMENT_BYTES) & !1;
            let block = read_wide(handle, head.environment as usize, size)?;
            let variables: Vec<String> = block
                .split(|unit| *unit == 0)
                .take_while(|variable| !variable.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            Some(variables)
        })
    }

    pub fn cwd(pid: u32) -> Option<String> {
        with_parameters(pid, |handle, _, head| {
            let directory = head.current_directory;
            let bytes = usize::from(directory.Length);
            if bytes > MAX_DIRECTORY_BYTES {
                return None;
            }
            let units = read_wide(handle, directory.Buffer as usize, bytes)?;
            let path = trim_directory(String::from_utf16_lossy(&units));
            PathStyle::Windows.is_absolute(&path).then_some(path)
        })
    }

    pub(super) fn trim_directory(mut path: String) -> String {
        while path.len() > 3 && path.ends_with(['\\', '/']) {
            path.pop();
        }
        path
    }

    pub fn live_user(pid: u32) -> Option<super::Fact<String>> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)?;
        let user = token_user(&process);
        (unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT)
            .then(|| user.into())
    }

    fn token_user(process: &OwnedHandle) -> Option<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if needed == 0 {
            return None;
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut text: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
            return None;
        }
        let length = (0..)
            .take_while(|&offset| unsafe { *text.add(offset) } != 0)
            .count();
        let rendered =
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        unsafe { LocalFree(text.cast()) };
        Some(rendered)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod os {
    pub fn executable(_pid: u32) -> Option<String> {
        None
    }

    pub fn environment_variables(_pid: u32) -> Option<Vec<String>> {
        None
    }

    pub fn cwd(_pid: u32) -> Option<String> {
        None
    }

    pub fn user(_pid: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_path_and_pathext_are_kept_from_an_environment() {
        let unix = search_paths(
            [
                "HOME=/home/user",
                "PATH=/usr/bin:/bin",
                "Path=/x",
                "PATHEXT=.EXE",
            ],
            PathStyle::Unix,
        );
        assert_eq!(
            unix,
            SearchPaths {
                path: Some("/usr/bin:/bin".into()),
                pathext: None,
            }
        );
        let windows = search_paths(
            [
                "=C:=C:\\work",
                "Path=C:\\Windows;C:\\bin",
                "PATHEXT=.COM;.EXE",
                "SECRET=x",
            ],
            PathStyle::Windows,
        );
        assert_eq!(
            windows,
            SearchPaths {
                path: Some("C:\\Windows;C:\\bin".into()),
                pathext: Some(".COM;.EXE".into()),
            }
        );
        assert_eq!(
            search_paths(["HOME=/root"], PathStyle::Unix),
            SearchPaths::default()
        );
    }

    #[test]
    fn a_parent_is_a_shell_a_paneflow_component_or_other() {
        let windows = PathStyle::Windows;
        let bin = r"C:\Users\me\.paneflow\bin";
        let kind = |executable: &str| parent_kind(Some(executable), None, Some(bin), windows);
        assert_eq!(
            kind(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            ParentKind::Shell
        );
        assert_eq!(
            kind(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\PowerShell.EXE"),
            ParentKind::Shell
        );
        assert_eq!(kind(r"C:\Windows\System32\cmd.exe"), ParentKind::Shell);
        assert_eq!(
            kind(r"c:\users\ME\.paneflow\BIN\claude.exe"),
            ParentKind::Paneflow
        );
        assert_eq!(
            kind(r"C:\Program Files\Paneflow\paneflow-resume.exe"),
            ParentKind::Paneflow
        );
        assert_eq!(kind(r"C:\Program Files\nodejs\node.exe"), ParentKind::Other);
        assert_eq!(
            kind(r"C:\Users\me\.paneflow\bin\sub\x.exe"),
            ParentKind::Other
        );
        let unix = PathStyle::Unix;
        let kind = |executable: &str| {
            parent_kind(Some(executable), None, Some("/home/me/.paneflow/bin"), unix)
        };
        for shell in [
            "/bin/sh",
            "/usr/bin/bash",
            "/bin/zsh",
            "/usr/bin/fish",
            "/bin/dash",
            "/bin/ksh",
            "/bin/mksh",
            "/bin/tcsh",
            "/bin/csh",
            "/usr/bin/nu",
            "/usr/bin/xonsh",
            "/usr/bin/elvish",
            "/usr/bin/pwsh",
        ] {
            assert_eq!(kind(shell), ParentKind::Shell, "{shell}");
        }
        for other in [
            "/usr/bin/sudo",
            "/usr/bin/env",
            "/usr/bin/tmux",
            "/usr/bin/ssh",
            "/usr/bin/Bash",
        ] {
            assert_eq!(kind(other), ParentKind::Other, "{other}");
        }
        assert_eq!(kind("/home/me/.paneflow/bin/claude"), ParentKind::Paneflow);
        assert_eq!(
            parent_kind(None, Some("bash"), None, unix),
            ParentKind::Shell
        );
        assert_eq!(parent_kind(None, None, None, unix), ParentKind::Other);
    }

    #[test]
    fn the_environment_follows_the_arguments_of_a_procargs2_buffer() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer
            .extend_from_slice(b"/usr/bin/nvim\0\0\0nvim\0-S\0PATH=/usr/bin\0HOME=/Users/me\0\0\0");
        assert_eq!(
            procargs2_environment(&buffer),
            Some(vec!["PATH=/usr/bin".into(), "HOME=/Users/me".into()])
        );
        let mut short = 3i32.to_ne_bytes().to_vec();
        short.extend_from_slice(b"/bin/sh\0sh\0");
        assert_eq!(procargs2_environment(&short), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_directory_loses_its_trailing_separator_except_at_a_root() {
        assert_eq!(os::trim_directory(r"C:\work\".into()), r"C:\work");
        assert_eq!(os::trim_directory(r"C:\".into()), r"C:\");
        assert_eq!(
            os::trim_directory(r"\\server\share\".into()),
            r"\\server\share"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn the_facts_of_this_process_are_read() {
        let pid = std::process::id();
        let facts = read(pid, Fact::Known(Vec::new()));
        let executable = std::env::current_exe().unwrap();
        let read_executable = facts.executable.known().unwrap();
        assert!(
            PathStyle::host().same_path(read_executable, executable.to_str().unwrap())
                || std::fs::canonicalize(read_executable).ok()
                    == std::fs::canonicalize(&executable).ok(),
            "{read_executable} is not {}",
            executable.display()
        );
        assert_eq!(
            facts.path.known().cloned().flatten(),
            std::env::var("PATH").ok()
        );
        #[cfg(windows)]
        assert_eq!(facts.pathext, std::env::var("PATHEXT").ok());
        let cwd = facts.cwd.known().unwrap();
        assert_eq!(
            std::fs::canonicalize(cwd).unwrap(),
            std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap()
        );
        assert!(facts.argv.known().is_some_and(|argv| !argv.is_empty()));
        let user = user(pid);
        #[cfg(unix)]
        assert_eq!(user, Fact::Known(unsafe { libc::getuid() }.to_string()));
        #[cfg(windows)]
        assert_eq!(
            user,
            Fact::Known(crate::sandbox::current_user_sid().unwrap())
        );
    }

    fn stat_line(command: &[u8], state: &str, addresses: &str) -> Vec<u8> {
        let mut stat = b"4242 (".to_vec();
        stat.extend_from_slice(command);
        stat.extend_from_slice(
            format!(
                ") {state} 1 4242 4242 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 12345 2445312 133 18446744073709551615 {addresses}"
            )
            .as_bytes(),
        );
        stat
    }

    #[test]
    fn a_process_has_its_program_in_place_after_its_elf_tables_are_ready() {
        let addresses = "94558430380032 94558430397377 140724724510784";
        let in_place = ImageState::InPlace {
            start_code: 94558430380032,
            end_code: 94558430397377,
            start_stack: 140724724510784,
        };
        assert_eq!(image_state(&stat_line(b"sleep", "S", addresses)), in_place);
        assert_eq!(
            image_state(&stat_line(b"a) R 1 (b\xff", "R", addresses)),
            in_place
        );
        assert_eq!(
            image_state(&stat_line(b"sleep", "R", "94558430380032 94558430397377 0")),
            ImageState::Loading
        );
        assert_eq!(
            image_state(&stat_line(b"sleep", "S", "1 1 0")),
            ImageState::InPlace {
                start_code: 1,
                end_code: 1,
                start_stack: 0,
            }
        );
        assert_eq!(
            image_state(&stat_line(b"sleep", "Z", addresses)),
            ImageState::Gone
        );
        assert_eq!(
            image_state(&stat_line(b"sleep", "X", "0 0 0")),
            ImageState::Gone
        );
        assert_eq!(image_state(b"4242 (sleep) S 1 4242"), ImageState::Gone);
        assert_eq!(image_state(b"4242 sleep"), ImageState::Gone);
    }

    #[test]
    fn a_published_stack_does_not_make_an_unfinished_image_readable() {
        assert_eq!(
            image_state(&stat_line(b"sleep", "R", "0 0 140724724510784")),
            ImageState::Loading
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_has_its_program_in_place() {
        let stat = std::fs::read("/proc/self/stat").unwrap();
        assert!(
            matches!(image_state(&stat), ImageState::InPlace { .. }),
            "{}",
            String::from_utf8_lossy(&stat)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_loaded_process_without_an_environment_has_a_known_absent_path() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "printf 'ready\\n'; read -r line"])
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.as_mut().unwrap()),
            &mut ready,
        )
        .unwrap();
        let facts = read(child.id(), Fact::Unreadable);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(ready, "ready\n");
        assert_eq!(facts.path, Fact::Known(None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_environment_of_another_users_process_is_unreadable() {
        if unsafe { libc::geteuid() } == 0 {
            println!("skipped: root reads every process environment");
            return;
        }
        let facts = read(1, Fact::Unreadable);
        assert_eq!(facts.path, Fact::Unreadable);
        assert_eq!(facts.pathext, None);
        assert_eq!(user(1), Fact::Known("0".to_owned()));
    }

    fn ancestor(pid: u32, executable: &str) -> paneflow_peer::Ancestor {
        paneflow_peer::Ancestor {
            pid,
            started_at: paneflow_peer::process_start_time(pid).unwrap_or(1),
            name: None,
            executable: Some(std::path::PathBuf::from(executable)),
        }
    }

    #[test]
    fn a_live_parent_records_its_executable_and_its_first_plain_argument() {
        let pid = std::process::id();
        let executable = std::env::current_exe().unwrap().display().to_string();
        let programs = parent_programs_of(&[ancestor(pid, &executable)]);
        let argv = crate::process::process_argv(pid).unwrap();
        assert_eq!(
            programs,
            vec![Fact::Known(ParentProgram::from_argv(
                executable.clone(),
                &argv
            ))]
        );
    }

    #[test]
    fn a_parent_whose_command_line_cannot_be_read_has_its_program_unknown_and_keeps_its_kind() {
        #[cfg(windows)]
        let (mut child, shell) = (
            std::process::Command::new("cmd")
                .args(["/D", "/C", "ping -n 30 127.0.0.1 >NUL"])
                .spawn()
                .unwrap(),
            r"C:\Windows\System32\cmd.exe",
        );
        #[cfg(unix)]
        let (mut child, shell) = (
            std::process::Command::new("sh")
                .args(["-c", "sleep 30; true"])
                .spawn()
                .unwrap(),
            "/bin/sh",
        );
        let pid = child.id();
        let exited = ancestor(pid, shell);
        child.kill().unwrap();
        child.wait().unwrap();
        drop(child);
        assert_eq!(
            parent_programs_of(std::slice::from_ref(&exited)),
            vec![Fact::Unreadable]
        );
        assert_eq!(parents_of(&[exited], None), vec![ParentKind::Shell]);
        let unnamed = paneflow_peer::Ancestor {
            executable: None,
            ..ancestor(std::process::id(), "")
        };
        assert_eq!(parent_programs_of(&[unnamed]), vec![Fact::Unreadable]);
    }

    fn link_directory(target: &std::path::Path, link: &std::path::Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let junction = std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(junction.status.success(), "{junction:?}");
        }
    }

    #[test]
    fn a_shim_is_a_paneflow_parent_when_its_helper_directory_is_named_through_a_link() {
        let scratch = tempfile::tempdir().unwrap();
        let real = scratch.path().join("real");
        let linked = scratch.path().join("linked");
        let elsewhere = scratch.path().join("elsewhere");
        std::fs::create_dir(&real).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        link_directory(&real, &linked);
        let kind = |directory: &std::path::Path, helper_dir: &std::path::Path| {
            let program = directory.join(crate::helpers::file_name("grok"));
            std::fs::write(&program, b"program").unwrap();
            parents_of(
                &[ancestor(1, program.to_str().unwrap())],
                helper_dir.to_str(),
            )
        };
        assert_eq!(kind(&real, &real), [ParentKind::Paneflow]);
        assert_eq!(kind(&real, &linked), [ParentKind::Paneflow]);
        assert_eq!(kind(&linked, &real), [ParentKind::Paneflow]);
        assert_eq!(kind(&elsewhere, &linked), [ParentKind::Other]);
        assert_eq!(kind(&real, std::path::Path::new(".")), [ParentKind::Other]);
    }

    #[test]
    fn an_exited_process_has_every_fact_unreadable() {
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .unwrap();
        #[cfg(unix)]
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let facts = read(pid, Fact::Unreadable);
        assert_eq!(facts, OwnerFacts::default());
        assert_eq!(user(pid), Fact::Unreadable);
    }
}
