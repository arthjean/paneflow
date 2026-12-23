use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

const MOST_LISTINGS: usize = 20;

#[derive(Debug)]
pub struct LeftBehind {
    pub folder: PathBuf,
    pub program: Program,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub pid: u32,
    pub name: String,
    pub hidden: bool,
}

impl fmt::Display for LeftBehind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let folder = self.folder.display();
        let Program { pid, name, hidden } = &self.program;
        if *hidden {
            write!(
                f,
                "Paneflow cannot tell whether a program that hides from it belongs to a sandboxed pane that is no longer open in {folder}: {name} (process {pid})"
            )?;
        } else {
            write!(
                f,
                "a program of a sandboxed pane that is no longer open still runs in {folder}: {name} (process {pid})"
            )?;
        }
        f.write_str(". End that program or restart the computer, then try again")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trace {
    pub(crate) session: String,
    pub(crate) folder_sid: Option<String>,
}

struct Listing {
    programs: Vec<Option<Program>>,
    ended: Vec<u32>,
}

pub(crate) fn programs_left_by(home: &Path, traces: &[&Trace]) -> io::Result<Vec<Option<Program>>> {
    if traces.is_empty() {
        return Ok(Vec::new());
    }
    settled(|| system::look_for_programs(home, traces))
}

fn settled(mut look: impl FnMut() -> io::Result<Listing>) -> io::Result<Vec<Option<Program>>> {
    let mut ended_before = Vec::new();
    for _ in 0..MOST_LISTINGS {
        let Listing { programs, ended } = look()?;
        if programs.iter().all(Option::is_some)
            || ended.iter().all(|pid| ended_before.contains(pid))
        {
            return Ok(programs);
        }
        ended_before = ended;
    }
    Err(io::Error::new(
        io::ErrorKind::ResourceBusy,
        "programs start and end too fast on this computer to check them",
    ))
}

pub(crate) use system::this_boot;

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::{Listing, Trace};
    use std::io;
    use std::path::Path;

    pub(super) fn look_for_programs(_home: &Path, traces: &[&Trace]) -> io::Result<Listing> {
        Ok(Listing {
            programs: vec![None; traces.len()],
            ended: Vec::new(),
        })
    }

    pub(crate) fn this_boot() -> Option<String> {
        None
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Listing, Program, Trace};
    use std::ffi::{CString, c_char, c_int};
    use std::io;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    const PROCESSES_OF_A_USER: u32 = 4;
    const NO_FILTER: c_int = 0;
    const FILTER_BY_PATH: c_int = 1;
    const SPARE_PIDS: usize = 256;

    unsafe extern "C" {
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, filter: c_int, ...) -> c_int;
    }

    fn answer(status: c_int) -> io::Result<c_int> {
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(status)
        }
    }

    fn is_sandboxed(pid: libc::pid_t) -> io::Result<bool> {
        Ok(answer(unsafe { sandbox_check(pid, std::ptr::null(), NO_FILTER) })? != 0)
    }

    fn may_write(pid: libc::pid_t, path: &CString) -> io::Result<bool> {
        let operation = c"file-write-data".as_ptr();
        let status = unsafe { sandbox_check(pid, operation, FILTER_BY_PATH, path.as_ptr()) };
        Ok(answer(status)? == 0)
    }

    fn waits_to_be_reaped(pid: libc::pid_t) -> bool {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as c_int;
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 1, (&raw mut info).cast(), size)
        };
        written == size && info.pbi_status == libc::SZOMB
    }

    fn pids_of_this_user() -> io::Result<Vec<libc::pid_t>> {
        let user = unsafe { libc::geteuid() };
        let list = |pids: *mut libc::pid_t, bytes: usize| {
            let written = unsafe {
                libc::proc_listpids(PROCESSES_OF_A_USER, user, pids.cast(), bytes as c_int)
            };
            usize::try_from(written)
                .ok()
                .filter(|written| *written > 0)
                .map(|written| written / size_of::<libc::pid_t>())
                .ok_or_else(io::Error::last_os_error)
        };
        let mut room = list(std::ptr::null_mut(), 0)? + SPARE_PIDS;
        loop {
            let mut pids = vec![0; room];
            let found = list(pids.as_mut_ptr(), room * size_of::<libc::pid_t>())?;
            if found < room {
                pids.truncate(found);
                pids.retain(|pid| *pid > 0);
                return Ok(pids);
            }
            room *= 2;
        }
    }

    fn name_of(pid: libc::pid_t) -> String {
        let mut name = [0_u8; 256];
        let length = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        let length = usize::try_from(length).unwrap_or(0).min(name.len());
        String::from_utf8_lossy(&name[..length]).into_owned()
    }

    pub(super) fn look_for_programs(home: &Path, traces: &[&Trace]) -> io::Result<Listing> {
        let home = std::fs::canonicalize(home)?;
        let only_that_pane_writes = traces
            .iter()
            .map(|trace| {
                let dir = crate::pane_dir_in(&home, &trace.session);
                CString::new(dir.as_os_str().as_bytes()).map_err(io::Error::from)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut programs = vec![None; traces.len()];
        let mut ended = Vec::new();
        for pid in pids_of_this_user()? {
            let checked = is_sandboxed(pid).and_then(|sandboxed| {
                if !sandboxed {
                    return Ok(());
                }
                for (program, path) in programs.iter_mut().zip(&only_that_pane_writes) {
                    if program.is_none() && may_write(pid, path)? {
                        *program = Some(Program {
                            pid: pid as u32,
                            name: name_of(pid),
                            hidden: false,
                        });
                    }
                }
                Ok(())
            });
            match checked {
                Ok(()) => {}
                Err(error)
                    if error.raw_os_error() == Some(libc::ESRCH) || waits_to_be_reaped(pid) =>
                {
                    ended.push(pid as u32);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Listing { programs, ended })
    }

    pub(crate) fn this_boot() -> Option<String> {
        let mut text = [0_u8; 64];
        let mut length = text.len();
        let read = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                text.as_mut_ptr().cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        let text = text.get(..length).filter(|_| read == 0)?;
        let text = text.split(|byte| *byte == 0).next()?;
        String::from_utf8(text.to_vec())
            .ok()
            .filter(|boot| !boot.is_empty())
    }
}

#[cfg(windows)]
mod system {
    use super::{Listing, Program, Trace};
    use std::io;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, PSID, SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_QUERY,
        TokenRestrictedSids,
    };
    use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    };

    const BOOT_COUNT: *const u32 = std::ptr::with_exposed_provenance(0x7FFE_02C4);

    struct Sid(PSID);

    impl Sid {
        fn parse(text: &str) -> io::Result<Self> {
            let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let mut sid: PSID = std::ptr::null_mut();
            if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(sid))
        }

        fn all_of(trace: &Trace) -> io::Result<Vec<Self>> {
            std::iter::once(crate::pane_sandbox_sid(&trace.session).as_str())
                .chain(trace.folder_sid.as_deref())
                .map(Self::parse)
                .collect()
        }
    }

    impl Drop for Sid {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    struct RestrictingSids(Vec<u64>);

    impl RestrictingSids {
        fn of(token: &OwnedHandle) -> Option<Self> {
            let mut needed = 0_u32;
            let read = |buffer: *mut core::ffi::c_void, size: u32, needed: &mut u32| unsafe {
                GetTokenInformation(
                    token.as_raw_handle(),
                    TokenRestrictedSids,
                    buffer,
                    size,
                    needed,
                )
            };
            read(std::ptr::null_mut(), 0, &mut needed);
            let mut buffer = vec![0_u64; (needed as usize).div_ceil(8).max(1)];
            let size = (buffer.len() * 8) as u32;
            (read(buffer.as_mut_ptr().cast(), size, &mut needed) != 0).then_some(Self(buffer))
        }

        fn include(&self, sid: &Sid) -> bool {
            let groups = self.0.as_ptr().cast::<TOKEN_GROUPS>();
            let count = unsafe { (*groups).GroupCount } as usize;
            let first = unsafe { (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>() };
            (0..count).any(|at| unsafe { EqualSid((*first.add(at)).Sid, sid.0) } != 0)
        }
    }

    enum Process {
        Restricted(RestrictingSids),
        Hidden,
        OfSomeoneElse,
        Ended,
    }

    fn open_process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
        let process = unsafe { OpenProcess(access, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(process) })
    }

    fn open_token(process: &OwnedHandle, access: u32) -> Option<OwnedHandle> {
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = unsafe { OpenProcessToken(process.as_raw_handle(), access, &mut token) };
        (opened != 0).then(|| unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn examine(pid: u32) -> Process {
        let ended = |error: &io::Error| {
            pid != 0 && error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
        };
        let process =
            match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
                Ok(process) => process,
                Err(error) if ended(&error) => return Process::Ended,
                Err(_) => {
                    return match open_process(pid, READ_CONTROL) {
                        Ok(_) => Process::Hidden,
                        Err(error) if ended(&error) => Process::Ended,
                        Err(_) => Process::OfSomeoneElse,
                    };
                }
            };
        let restricted = match open_token(&process, TOKEN_QUERY) {
            Some(token) => RestrictingSids::of(&token).map(Process::Restricted),
            None if open_token(&process, READ_CONTROL).is_none() => Some(Process::OfSomeoneElse),
            None => None,
        };
        if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
            return Process::Ended;
        }
        restricted.unwrap_or(Process::Hidden)
    }

    pub(super) fn look_for_programs(_home: &Path, traces: &[&Trace]) -> io::Result<Listing> {
        let sought = traces
            .iter()
            .map(|trace| Sid::all_of(trace))
            .collect::<io::Result<Vec<_>>>()?;
        let listed = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if listed == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let listed = unsafe { OwnedHandle::from_raw_handle(listed) };
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut programs: Vec<Option<Program>> = vec![None; traces.len()];
        let mut ended = Vec::new();
        let mut more = unsafe { Process32FirstW(listed.as_raw_handle(), &mut entry) };
        while more != 0 {
            let pid = entry.th32ProcessID;
            let process = examine(pid);
            if matches!(process, Process::Ended) {
                ended.push(pid);
            }
            for (program, sids) in programs.iter_mut().zip(&sought) {
                let hidden = match &process {
                    Process::Restricted(by) if sids.iter().any(|sid| by.include(sid)) => false,
                    Process::Hidden => true,
                    _ => continue,
                };
                if program.as_ref().is_none_or(|found| found.hidden && !hidden) {
                    let name = entry.szExeFile.split(|unit| *unit == 0).next();
                    *program = Some(Program {
                        pid,
                        name: String::from_utf16_lossy(name.unwrap_or_default()),
                        hidden,
                    });
                }
            }
            more = unsafe { Process32NextW(listed.as_raw_handle(), &mut entry) };
        }
        let stopped = io::Error::last_os_error();
        if stopped.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
            return Err(stopped);
        }
        Ok(Listing { programs, ended })
    }

    pub(crate) fn this_boot() -> Option<String> {
        let count = unsafe { BOOT_COUNT.read_volatile() };
        (count != 0).then(|| count.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(programs: &[Option<u32>], ended: &[u32]) -> Listing {
        let program = |pid| Program {
            pid,
            name: "tool".into(),
            hidden: false,
        };
        Listing {
            programs: programs.iter().map(|pid| pid.map(program)).collect(),
            ended: ended.to_vec(),
        }
    }

    #[test]
    fn a_process_that_stays_listed_after_its_end_never_keeps_a_folder_closed() {
        let mut looks = 0;
        let left = settled(|| {
            looks += 1;
            Ok(listing(&[None], &[7]))
        });
        assert_eq!(left.unwrap(), [None]);
        assert_eq!(looks, 2);
    }

    #[test]
    fn a_program_that_a_process_started_just_before_its_end_is_found() {
        let mut looks = vec![listing(&[Some(9)], &[7]), listing(&[None], &[7])];
        let left = settled(|| Ok(looks.pop().unwrap())).unwrap();
        assert_eq!(left[0].as_ref().map(|program| program.pid), Some(9));
    }

    #[test]
    fn processes_that_never_stop_ending_leave_the_answer_unknown() {
        let mut pid = 0;
        let left = settled(|| {
            pid += 1;
            Ok(listing(&[None], &[pid]))
        });
        assert_eq!(left.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
    }

    #[cfg(target_os = "macos")]
    fn trace(session: &str) -> Trace {
        Trace {
            session: session.into(),
            folder_sid: None,
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_is_known_by_the_sandbox_of_its_pane_until_it_ends() {
        use std::time::{Duration, Instant};

        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().canonicalize().unwrap();
        let profile = format!(
            "(version 1)(allow default)(deny file-write* (subpath {home:?}))(allow file-write* (subpath {:?}))",
            crate::pane_dir_in(&home, "s-1")
        );
        let mut program = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sleep", "120"])
            .spawn()
            .unwrap();
        let (own, other) = (trace("s-1"), trace("s-2"));
        let left = || programs_left_by(scratch.path(), &[&own, &other]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let found = loop {
            let found = left();
            if found[0].is_some() {
                break found;
            }
            assert!(Instant::now() < deadline, "the program is never found");
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(found[0].as_ref().map(|found| found.pid), Some(program.id()));
        assert_eq!(found[1], None);

        program.kill().unwrap();
        while left()[0].is_some() {
            assert!(Instant::now() < deadline, "the program never ends");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(left(), [None, None], "with the program not reaped yet");
        program.wait().unwrap();
        assert_eq!(left(), [None, None]);
        assert!(this_boot().is_some());
    }
}
