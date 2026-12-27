#[cfg(any(target_os = "macos", test))]
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use std::rc::Rc;

#[cfg(any(windows, target_os = "macos", test))]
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
                "Paneflow cannot tell whether a running program belongs to a sandboxed pane that is no longer open in {folder}: {name} (process {pid})"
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
    pub(crate) earlier: EarlierPrograms,
    pub(crate) closed_panes: Option<PathBuf>,
}

const MOST_EARLIER_PROGRAMS: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EarlierPrograms {
    programs: Vec<Lifetime>,
    windows_sessions: Vec<u32>,
}

const WINDOWS_SESSION_MARK: char = '@';

#[cfg(windows)]
const WINDOWS_SESSION_OF_SERVICES: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Lifetime {
    pid: u32,
    started_at: u64,
}

impl EarlierPrograms {
    pub fn all_running_now() -> Self {
        let mut running = system::running_programs();
        running.truncate(MOST_EARLIER_PROGRAMS);
        Self {
            programs: running,
            windows_sessions: system::own_windows_session().into_iter().collect(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let lifetime = |entry: &str| {
            let (pid, started_at) = entry.split_once(':')?;
            Some(Lifetime {
                pid: u32::from_str_radix(pid, 16).ok()?,
                started_at: u64::from_str_radix(started_at, 16).ok()?,
            })
        };
        let windows_session = |entry: &str| {
            let session = entry.strip_prefix(WINDOWS_SESSION_MARK)?;
            u32::from_str_radix(session, 16).ok()
        };
        Self {
            programs: text.split(',').filter_map(lifetime).collect(),
            windows_sessions: text.split(',').filter_map(windows_session).collect(),
        }
    }

    #[cfg(windows)]
    pub fn add_own_windows_session(&mut self) -> bool {
        let new = system::own_windows_session()
            .filter(|own| !self.is_unknown() && !self.windows_sessions.contains(own));
        self.windows_sessions.extend(new);
        new.is_some()
    }

    #[cfg(windows)]
    pub fn ran_before_the_computer_restarted(&self) -> bool {
        let running = system::running_programs();
        !self.is_unknown()
            && !running.is_empty()
            && !running.into_iter().any(|program| self.include(program))
    }

    #[cfg(windows)]
    fn is_unknown(&self) -> bool {
        self.programs.is_empty()
    }

    #[cfg(windows)]
    fn include(&self, program: Lifetime) -> bool {
        self.programs.contains(&program)
    }

    #[cfg(windows)]
    fn may_be_followed_by(&self, program: Lifetime, windows_session: u32) -> bool {
        let is_one_of_a_pane = match self.windows_sessions.as_slice() {
            [] => system::own_windows_session() == Some(windows_session),
            recorded => recorded.contains(&windows_session),
        };
        is_one_of_a_pane
            && windows_session != WINDOWS_SESSION_OF_SERVICES
            && !self.is_unknown()
            && !self.include(program)
    }
}

impl fmt::Display for EarlierPrograms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let programs = self.programs.iter();
        let programs =
            programs.map(|Lifetime { pid, started_at }| format!("{pid:x}:{started_at:x}"));
        let sessions = self.windows_sessions.iter();
        let sessions = sessions.map(|session| format!("{WINDOWS_SESSION_MARK}{session:x}"));
        f.write_str(&programs.chain(sessions).collect::<Vec<_>>().join(","))
    }
}

#[cfg(any(target_os = "macos", test))]
struct Listing {
    programs: Vec<Option<Program>>,
    ended: Vec<u32>,
}

pub(crate) fn real_panes_in(home: &Path) -> PathBuf {
    crate::links::real_path_even_if_missing(&crate::panes_dir_in(home))
}

pub(crate) fn programs_left_by(home: &Path, traces: &[&Trace]) -> io::Result<Vec<Option<Program>>> {
    if traces.is_empty() {
        return Ok(Vec::new());
    }
    system::programs_left_by(home, traces)
}

pub fn program_of_a_sandboxed_folder(
    home: &Path,
    folder_sid: &str,
    earlier: &EarlierPrograms,
) -> io::Result<Option<Program>> {
    let trace = Trace {
        session: String::new(),
        folder_sid: Some(folder_sid.into()),
        earlier: earlier.clone(),
        closed_panes: None,
    };
    Ok(programs_left_by(home, &[&trace])?.pop().flatten())
}

#[cfg(any(target_os = "macos", test))]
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
    Err(too_busy())
}

#[cfg(any(target_os = "macos", test))]
trait Sandboxes {
    fn is_sandboxed(&self, pid: u32) -> io::Result<bool>;

    fn may_write(&self, pid: u32, folder: &Path) -> io::Result<bool>;

    fn has_ended(&self, pid: u32) -> bool;

    fn name_of(&self, pid: u32) -> String;
}

#[cfg(any(target_os = "macos", test))]
struct PaneFolder {
    path: PathBuf,
    closed_panes: Option<PathBuf>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, PartialEq)]
enum Belongs {
    No,
    Perhaps,
    Yes,
}

#[cfg(any(target_os = "macos", test))]
struct PaneFolders<'a> {
    panes: &'a Path,
    of_each_trace: &'a [PaneFolder],
}

#[cfg(any(target_os = "macos", test))]
impl PaneFolders<'_> {
    fn refuse_unless_answered(&self, system: &impl Sandboxes) -> io::Result<()> {
        let folders = self.of_each_trace.iter().map(|folder| &*folder.path);
        for folder in folders.chain([self.panes]) {
            if !system.may_write(std::process::id(), folder)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "macOS does not tell Paneflow which programs may write in {}",
                        folder.display()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn ties_of(&self, system: &impl Sandboxes, pid: u32) -> io::Result<Vec<Belongs>> {
        if !system.is_sandboxed(pid)? {
            return Ok(vec![Belongs::No; self.of_each_trace.len()]);
        }
        let writes_in_every_pane = system.may_write(pid, self.panes)?;
        let tie = |folder: &PaneFolder| {
            Ok(if !system.may_write(pid, &folder.path)? {
                Belongs::No
            } else if !writes_in_every_pane {
                Belongs::Yes
            } else if folder.closed_panes.as_deref() == Some(self.panes) {
                Belongs::No
            } else {
                Belongs::Perhaps
            })
        };
        self.of_each_trace.iter().map(tie).collect()
    }

    fn look_among(
        &self,
        system: &impl Sandboxes,
        pids: Vec<u32>,
        unrelated: &mut HashSet<u32>,
    ) -> io::Result<Listing> {
        self.refuse_unless_answered(system)?;
        let mut programs: Vec<Option<Program>> = vec![None; self.of_each_trace.len()];
        let mut ended = Vec::new();
        for pid in pids {
            if unrelated.contains(&pid) {
                continue;
            }
            let ties = match self.ties_of(system, pid) {
                Ok(ties) => ties,
                Err(_) if system.has_ended(pid) => {
                    ended.push(pid);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if ties.iter().any(|tie| *tie != Belongs::No) {
                for (program, tie) in programs.iter_mut().zip(ties) {
                    let is_better = match tie {
                        Belongs::No => false,
                        Belongs::Perhaps => program.is_none(),
                        Belongs::Yes => program.as_ref().is_none_or(|known| known.hidden),
                    };
                    if is_better {
                        *program = Some(Program {
                            pid,
                            name: system.name_of(pid),
                            hidden: tie == Belongs::Perhaps,
                        });
                    }
                }
            } else if system.has_ended(pid) {
                ended.push(pid);
            } else {
                unrelated.insert(pid);
            }
        }
        Ok(Listing { programs, ended })
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn too_busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::ResourceBusy,
        "programs start and end too fast on this computer to check them",
    )
}

#[cfg(any(windows, test))]
const MOST_STEPS: usize = 1 << 17;

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
enum Rights {
    Owner,
    Examine,
}

#[cfg(any(windows, test))]
trait Processes {
    type Process;

    fn next_after(
        &mut self,
        process: Option<&Self::Process>,
        rights: Rights,
    ) -> io::Result<Option<Self::Process>>;

    fn open_to_examine(&mut self, process: &Self::Process) -> Option<Self::Process>;

    fn examine(&mut self, process: &Self::Process);
}

#[cfg(any(windows, test))]
fn examine_every_process<P: Processes>(processes: &mut P) -> io::Result<Vec<Rc<P::Process>>> {
    let mut unreadable = Vec::new();
    let mut walks = [(Rights::Owner, None), (Rights::Examine, None)];
    let mut walks_without_news = 0;
    for _ in 0..MOST_STEPS {
        let (rights, reached) = &mut walks[0];
        let Some(process) = processes.next_after(reached.as_deref(), *rights)? else {
            walks_without_news += 1;
            if walks_without_news > walks.len() {
                return Ok(unreadable);
            }
            walks.reverse();
            continue;
        };
        walks_without_news = 0;
        let process = Rc::new(process);
        match rights {
            Rights::Examine => processes.examine(&process),
            Rights::Owner => match processes.open_to_examine(&process) {
                Some(process) => processes.examine(&process),
                None => unreadable.push(Rc::clone(&process)),
            },
        }
        *reached = Some(process);
    }
    Err(too_busy())
}

pub use system::this_boot;

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::{Lifetime, Program, Trace};
    use std::io;
    use std::path::Path;

    pub(super) fn running_programs() -> Vec<Lifetime> {
        Vec::new()
    }

    pub(super) fn own_windows_session() -> Option<u32> {
        None
    }

    pub(super) fn programs_left_by(
        _home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        Ok(vec![None; traces.len()])
    }

    pub fn this_boot() -> Option<String> {
        None
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{
        Lifetime, Listing, MOST_LISTINGS, PaneFolder, PaneFolders, Program, Sandboxes, Trace,
        real_panes_in, settled,
    };
    use std::collections::HashSet;
    use std::ffi::{CString, c_char, c_int};
    use std::io;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
    use std::path::{Path, PathBuf};

    const PROCESSES_OF_A_USER: u32 = 4;
    const NO_FILTER: c_int = 0;
    const FILTER_BY_PATH: c_int = 1;
    const SPARE_PIDS: usize = 256;
    const LEAVES_THROUGH_EXIT: u32 = 4;

    unsafe extern "C" {
        static SANDBOX_CHECK_NO_REPORT: c_int;

        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, filter: c_int, ...) -> c_int;
    }

    fn answer(status: c_int) -> io::Result<c_int> {
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(status)
        }
    }

    struct Seatbelt;

    impl Sandboxes for Seatbelt {
        fn is_sandboxed(&self, pid: u32) -> io::Result<bool> {
            let status = unsafe { sandbox_check(pid as libc::pid_t, std::ptr::null(), NO_FILTER) };
            Ok(answer(status)? != 0)
        }

        fn may_write(&self, pid: u32, folder: &Path) -> io::Result<bool> {
            let folder = CString::new(folder.as_os_str().as_bytes())?;
            let status = unsafe {
                sandbox_check(
                    pid as libc::pid_t,
                    c"file-write-data".as_ptr(),
                    FILTER_BY_PATH | SANDBOX_CHECK_NO_REPORT,
                    folder.as_ptr(),
                )
            };
            Ok(answer(status)? == 0)
        }

        fn has_ended(&self, pid: u32) -> bool {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = size_of::<libc::proc_bsdinfo>() as c_int;
            let written = unsafe {
                libc::proc_pidinfo(
                    pid as c_int,
                    libc::PROC_PIDTBSDINFO,
                    1,
                    (&raw mut info).cast(),
                    size,
                )
            };
            if written == size {
                info.pbi_status == libc::SZOMB || info.pbi_flags & LEAVES_THROUGH_EXIT != 0
            } else {
                io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            }
        }

        fn name_of(&self, pid: u32) -> String {
            let mut name = [0_u8; 256];
            let length = unsafe {
                libc::proc_name(pid as c_int, name.as_mut_ptr().cast(), name.len() as u32)
            };
            let length = usize::try_from(length).unwrap_or(0).min(name.len());
            String::from_utf8_lossy(&name[..length]).into_owned()
        }
    }

    fn pids_of_this_user() -> io::Result<Vec<u32>> {
        let user = unsafe { libc::geteuid() };
        let list = |pids: *mut u32, bytes: usize| {
            let written = unsafe {
                libc::proc_listpids(PROCESSES_OF_A_USER, user, pids.cast(), bytes as c_int)
            };
            usize::try_from(written)
                .ok()
                .filter(|written| *written > 0)
                .map(|written| written / size_of::<u32>())
                .ok_or_else(io::Error::last_os_error)
        };
        let mut room = list(std::ptr::null_mut(), 0)? + SPARE_PIDS;
        loop {
            let mut pids = vec![0; room];
            let found = list(pids.as_mut_ptr(), room * size_of::<u32>())?;
            if found < room {
                pids.truncate(found);
                pids.retain(|pid| *pid > 0);
                return Ok(pids);
            }
            room *= 2;
        }
    }

    #[derive(PartialEq, Eq)]
    struct Identity {
        device: u64,
        inode: u64,
    }

    impl Identity {
        fn of(folder: &Path) -> io::Result<Option<Self>> {
            match std::fs::symlink_metadata(folder) {
                Ok(found) if found.is_dir() => Ok(Some(Self {
                    device: found.dev(),
                    inode: found.ino(),
                })),
                Ok(_) => Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("{} is not a folder, so delete it", folder.display()),
                )),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }
    }

    struct Present {
        folder: PathBuf,
        identity: Option<Identity>,
        made_here: bool,
    }

    impl Present {
        fn make(folder: PathBuf) -> io::Result<Self> {
            let made_here = match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
                Ok(()) => true,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
                Err(error) => return Err(error),
            };
            Ok(Self {
                identity: Identity::of(&folder)?,
                folder,
                made_here,
            })
        }

        fn stayed(&self) -> io::Result<bool> {
            Ok(self.identity.is_some() && Identity::of(&self.folder)? == self.identity)
        }
    }

    impl Drop for Present {
        fn drop(&mut self) {
            if self.made_here && self.stayed().unwrap_or(false) {
                let _ = std::fs::remove_dir(&self.folder);
            }
        }
    }

    pub(super) fn running_programs() -> Vec<Lifetime> {
        Vec::new()
    }

    pub(super) fn own_windows_session() -> Option<u32> {
        None
    }

    pub(super) fn programs_left_by(
        home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        let home = std::fs::canonicalize(home)?;
        crate::create_private_dir_all(&crate::panes_dir_in(&home))?;
        let panes = real_panes_in(&home);
        let of_each_trace: Vec<_> = traces
            .iter()
            .map(|trace| {
                let named = crate::pane_dir_in(&home, &trace.session);
                PaneFolder {
                    path: panes.join(named.file_name().unwrap_or_default()),
                    closed_panes: trace.closed_panes.clone(),
                }
            })
            .collect();
        let folders = PaneFolders {
            panes: &panes,
            of_each_trace: &of_each_trace,
        };
        let mut unrelated = HashSet::new();
        settled(|| look_while_every_folder_stays(&folders, &mut unrelated))
    }

    fn look_while_every_folder_stays(
        folders: &PaneFolders<'_>,
        unrelated: &mut HashSet<u32>,
    ) -> io::Result<Listing> {
        for _ in 0..MOST_LISTINGS {
            let present = folders
                .of_each_trace
                .iter()
                .map(|folder| Present::make(folder.path.clone()))
                .collect::<io::Result<Vec<_>>>()?;
            let mut newly_unrelated = unrelated.clone();
            let looked = folders.look_among(&Seatbelt, pids_of_this_user()?, &mut newly_unrelated);
            let mut stayed = true;
            for folder in &present {
                stayed &= folder.stayed()?;
            }
            if stayed {
                *unrelated = newly_unrelated;
                return looked;
            }
        }
        Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!(
                "the folders in {} are replaced while Paneflow checks them",
                folders.panes.display()
            ),
        ))
    }

    pub fn this_boot() -> Option<String> {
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
    use super::{
        EarlierPrograms, Lifetime, MOST_LISTINGS, Processes, Program, Rights, Trace,
        examine_every_process, too_busy,
    };
    use std::collections::HashSet;
    use std::io;
    use std::ops::RangeInclusive;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::path::Path;
    use std::rc::Rc;

    use crate::process_list::{WindowsProcessEntry, windows_processes};
    use windows_sys::Win32::Foundation::{
        CompareObjectHandles, DuplicateHandle, ERROR_ACCESS_DENIED, FILETIME, HANDLE, LocalFree,
        NTSTATUS, RtlNtStatusToDosError, STATUS_NO_MORE_ENTRIES, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        ACL, EqualSid, GetAce, GetKernelObjectSecurity, GetSecurityDescriptorSacl,
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
        LABEL_SECURITY_INFORMATION, PSID, SID_AND_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE,
        TOKEN_GROUPS, TOKEN_QUERY, TokenRestrictedSids,
    };
    use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::SystemServices::{
        SECURITY_LOCAL_SYSTEM_RID, SECURITY_MANDATORY_SYSTEM_RID, SECURITY_MAX_BASE_RID,
        SECURITY_MIN_BASE_RID, SECURITY_NETWORK_SERVICE_RID, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetProcessId, GetProcessTimes, OpenProcess,
        OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        QueryFullProcessImageNameW, WaitForSingleObject,
    };

    const EXAMINED: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    const LONGEST_PATH: usize = 1 << 15;
    const PROCESS_TELEMETRY_ID: i32 = 64;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtGetNextProcess(
            process: HANDLE,
            access: u32,
            attributes: u32,
            flags: u32,
            next: *mut HANDLE,
        ) -> NTSTATUS;
        fn NtQueryInformationProcess(
            process: HANDLE,
            class: i32,
            told: *mut core::ffi::c_void,
            size: u32,
            needed: *mut u32,
        ) -> NTSTATUS;
    }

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
        Hidden { level: Option<u32> },
        HiddenEvenFromItsOwner,
        OfSomeoneElse,
        Ended,
    }

    fn started_after(
        process: Option<&OwnedHandle>,
        access: u32,
    ) -> io::Result<Option<OwnedHandle>> {
        let process = process.map_or(std::ptr::null_mut(), |process| process.as_raw_handle());
        let mut next: HANDLE = std::ptr::null_mut();
        match unsafe { NtGetNextProcess(process, access, 0, 0, &mut next) } {
            0 => Ok(Some(unsafe { OwnedHandle::from_raw_handle(next) })),
            STATUS_NO_MORE_ENTRIES => Ok(None),
            status => Err(io::Error::from_raw_os_error(
                unsafe { RtlNtStatusToDosError(status) } as i32,
            )),
        }
    }

    fn open_token(process: &OwnedHandle, access: u32) -> Option<OwnedHandle> {
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = unsafe { OpenProcessToken(process.as_raw_handle(), access, &mut token) };
        (opened != 0).then(|| unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn integrity_level_of(object: HANDLE) -> Option<u32> {
        let mut needed = 0_u32;
        let read = |buffer: *mut core::ffi::c_void, size: u32, needed: &mut u32| unsafe {
            GetKernelObjectSecurity(object, LABEL_SECURITY_INFORMATION, buffer, size, needed)
        };
        read(std::ptr::null_mut(), 0, &mut needed);
        let mut descriptor = vec![0_u64; (needed as usize).div_ceil(8).max(1)];
        let size = (descriptor.len() * 8) as u32;
        if read(descriptor.as_mut_ptr().cast(), size, &mut needed) == 0 {
            return None;
        }
        let (mut present, mut defaulted) = (0, 0);
        let mut labels: *mut ACL = std::ptr::null_mut();
        let has_labels = unsafe {
            GetSecurityDescriptorSacl(
                descriptor.as_mut_ptr().cast(),
                &mut present,
                &mut labels,
                &mut defaulted,
            )
        } != 0;
        if !has_labels || present == 0 || labels.is_null() {
            return None;
        }
        let mut entry = std::ptr::null_mut();
        if unsafe { GetAce(labels, 0, &mut entry) } == 0 {
            return None;
        }
        let label = entry.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
        unsafe {
            if u32::from((*label).Header.AceType) != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
                return None;
            }
            let sid: PSID = (&raw mut (*label).SidStart).cast();
            let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
            Some(*GetSidSubAuthority(sid, u32::from(last)))
        }
    }

    fn lowest_level_above_every_pane() -> u32 {
        const SYSTEM: u32 = SECURITY_MANDATORY_SYSTEM_RID as u32;
        match integrity_level_of(unsafe { GetCurrentProcess() }) {
            Some(own) if own < SYSTEM => SYSTEM,
            _ => u32::MAX,
        }
    }

    fn account_of(process: HANDLE) -> Option<Vec<u8>> {
        const ACCOUNT_OFFSET_AT: usize = 72;
        const SUB_AUTHORITIES_AT: usize = 8;
        let mut told = vec![0_u8; 4096];
        loop {
            let mut needed = 0_u32;
            let status = unsafe {
                NtQueryInformationProcess(
                    process,
                    PROCESS_TELEMETRY_ID,
                    told.as_mut_ptr().cast(),
                    told.len() as u32,
                    &mut needed,
                )
            };
            if status == 0 {
                break;
            }
            if needed as usize <= told.len() {
                return None;
            }
            told.resize(needed as usize, 0);
        }
        let offset = told.get(ACCOUNT_OFFSET_AT..ACCOUNT_OFFSET_AT + 4)?;
        let sid = told.get(u32::from_ne_bytes(offset.try_into().ok()?) as usize..)?;
        let length = SUB_AUTHORITIES_AT + 4 * usize::from(*sid.get(1)?);
        (*sid.first()? == 1)
            .then(|| sid.get(..length))?
            .map(<[u8]>::to_vec)
    }

    fn is_kept_for_windows(account: &[u8]) -> bool {
        const NT_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 5];
        const NOT_A_PERSON: [RangeInclusive<u32>; 2] = [
            SECURITY_LOCAL_SYSTEM_RID as u32..=SECURITY_NETWORK_SERVICE_RID as u32,
            SECURITY_MIN_BASE_RID as u32..=SECURITY_MAX_BASE_RID as u32,
        ];
        let kind = account
            .get(8..12)
            .and_then(|first| first.try_into().ok())
            .map(u32::from_le_bytes);
        account.get(2..8) == Some(&NT_AUTHORITY)
            && kind.is_some_and(|kind| NOT_A_PERSON.iter().any(|kinds| kinds.contains(&kind)))
    }

    pub(super) fn can_be_of_a_pane(account: Option<&[u8]>, own: Option<&[u8]>) -> bool {
        match (account, own) {
            (Some(account), Some(own)) => account == own || !is_kept_for_windows(account),
            _ => true,
        }
    }

    fn examine(process: &OwnedHandle) -> Process {
        let examined = match open_token(process, TOKEN_QUERY) {
            Some(token) => RestrictingSids::of(&token)
                .map_or(Process::Hidden { level: None }, Process::Restricted),
            None => match open_token(process, READ_CONTROL) {
                Some(token) => Process::Hidden {
                    level: integrity_level_of(token.as_raw_handle()),
                },
                None => match account_of(process.as_raw_handle())
                    .zip(account_of(unsafe { GetCurrentProcess() }))
                {
                    Some((account, own)) if account != own => Process::OfSomeoneElse,
                    _ => Process::HiddenEvenFromItsOwner,
                },
            },
        };
        if has_ended(process) {
            return Process::Ended;
        }
        examined
    }

    fn account_of_listed(pid: u32) -> Option<Vec<u8>> {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        account_of(process.as_raw_handle())
    }

    fn has_ended(process: &OwnedHandle) -> bool {
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    fn name_of(process: &OwnedHandle) -> String {
        let mut path = vec![0_u16; LONGEST_PATH];
        let mut length = path.len() as u32;
        let read = unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut length)
        };
        let path = String::from_utf16_lossy(&path[..if read == 0 { 0 } else { length as usize }]);
        path.rsplit('\\').next().unwrap_or_default().to_owned()
    }

    fn start_of(process: &OwnedHandle) -> Option<u64> {
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let [started, ended, in_kernel, in_user] = &mut times;
        let read =
            unsafe { GetProcessTimes(process.as_raw_handle(), started, ended, in_kernel, in_user) };
        let started_at = u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime);
        (read != 0 && started_at != 0).then_some(started_at)
    }

    pub(super) fn running_programs() -> Vec<Lifetime> {
        windows_processes()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|listed| lifetime_of(&listed))
            .collect()
    }

    pub(super) fn own_windows_session() -> Option<u32> {
        let mut session = 0;
        let read = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
        (read != 0).then_some(session)
    }

    struct Sought<'a> {
        sids: Vec<Sid>,
        earlier: &'a EarlierPrograms,
    }

    fn lifetime_of(listed: &WindowsProcessEntry) -> Option<Lifetime> {
        Some(Lifetime {
            pid: listed.pid,
            started_at: listed.started_at?,
        })
    }

    struct Search<'a> {
        sought: Vec<Sought<'a>>,
        programs: Vec<Option<Program>>,
        above_every_pane: u32,
        own_account: Option<Vec<u8>>,
    }

    struct Hidden {
        program: Program,
        account: Option<Vec<u8>>,
        started_at: Option<u64>,
        level: Option<u32>,
        shows_its_owner: bool,
    }

    impl Hidden {
        fn may_belong_to(&self, sought: &Sought) -> bool {
            if !self.shows_its_owner && sought.earlier.is_unknown() {
                return false;
            }
            self.started_at.is_none_or(|started_at| {
                !sought.earlier.include(Lifetime {
                    pid: self.program.pid,
                    started_at,
                })
            })
        }
    }

    impl Search<'_> {
        fn notice_hidden(&mut self, hidden: &Hidden) {
            if hidden
                .level
                .is_some_and(|level| level >= self.above_every_pane)
            {
                return;
            }
            if !can_be_of_a_pane(hidden.account.as_deref(), self.own_account.as_deref()) {
                return;
            }
            for (program, sought) in self.programs.iter_mut().zip(&self.sought) {
                if program.is_none() && hidden.may_belong_to(sought) {
                    *program = Some(hidden.program.clone());
                }
            }
        }
    }

    enum Named {
        Opened(OwnedHandle),
        ShowsItsOwner(OwnedHandle),
        Closed,
        Ended,
    }

    fn open_listed(listed: &WindowsProcessEntry) -> Named {
        let open = |access| {
            let process = unsafe { OpenProcess(access, 0, listed.pid) };
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(unsafe { OwnedHandle::from_raw_handle(process) })
        };
        if let Ok(process) = open(EXAMINED) {
            return if start_of(&process) == listed.started_at {
                Named::Opened(process)
            } else {
                Named::Ended
            };
        }
        match open(READ_CONTROL) {
            Ok(process) => Named::ShowsItsOwner(process),
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => Named::Closed,
            Err(_) => Named::Ended,
        }
    }

    impl Search<'_> {
        fn examine_every_listed_process(&mut self) -> io::Result<()> {
            let mut examined = HashSet::new();
            let mut closed_before = HashSet::new();
            for _ in 0..MOST_LISTINGS {
                let mut closed = HashSet::new();
                let mut must_look_again = false;
                for listed in windows_processes()?.into_iter().rev() {
                    let Some(lifetime) = lifetime_of(&listed) else {
                        continue;
                    };
                    let session = listed.session;
                    if examined.contains(&lifetime) || !self.may_be_left(lifetime, session) {
                        continue;
                    }
                    match open_listed(&listed) {
                        Named::Opened(process) => {
                            self.examine(&process);
                            examined.insert(lifetime);
                            must_look_again |= has_ended(&process);
                        }
                        Named::ShowsItsOwner(process) => {
                            self.notice_hidden(&hidden_but_for_its_owner(listed, &process));
                            examined.insert(lifetime);
                        }
                        Named::Closed if closed_before.contains(&lifetime) => {
                            self.notice_closed(lifetime, listed);
                        }
                        Named::Closed => {
                            closed.insert(lifetime);
                            must_look_again = true;
                        }
                        Named::Ended => must_look_again = true,
                    }
                }
                if !must_look_again {
                    return Ok(());
                }
                closed_before = closed;
            }
            Err(too_busy())
        }

        fn may_be_left(&self, lifetime: Lifetime, session: u32) -> bool {
            self.programs
                .iter()
                .zip(&self.sought)
                .any(|(program, sought)| {
                    program.is_none() && sought.earlier.may_be_followed_by(lifetime, session)
                })
        }

        fn notice_closed(&mut self, lifetime: Lifetime, listed: WindowsProcessEntry) {
            for (program, sought) in self.programs.iter_mut().zip(&self.sought) {
                if program.is_none() && sought.earlier.may_be_followed_by(lifetime, listed.session)
                {
                    *program = Some(Program {
                        pid: listed.pid,
                        name: listed.name.clone(),
                        hidden: true,
                    });
                }
            }
        }
    }

    impl Processes for Search<'_> {
        type Process = OwnedHandle;

        fn next_after(
            &mut self,
            process: Option<&OwnedHandle>,
            rights: Rights,
        ) -> io::Result<Option<OwnedHandle>> {
            let access = match rights {
                Rights::Owner => READ_CONTROL,
                Rights::Examine => EXAMINED,
            };
            started_after(process, access)
        }

        fn open_to_examine(&mut self, process: &OwnedHandle) -> Option<OwnedHandle> {
            let mut opened: HANDLE = std::ptr::null_mut();
            let duplicated = unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    process.as_raw_handle(),
                    GetCurrentProcess(),
                    &mut opened,
                    EXAMINED,
                    0,
                    0,
                )
            };
            (duplicated != 0).then(|| unsafe { OwnedHandle::from_raw_handle(opened) })
        }

        fn examine(&mut self, process: &OwnedHandle) {
            let program = |hidden| Program {
                pid: unsafe { GetProcessId(process.as_raw_handle()) },
                name: name_of(process),
                hidden,
            };
            match examine(process) {
                Process::Restricted(by) => {
                    for (found, sought) in self.programs.iter_mut().zip(&self.sought) {
                        if found.as_ref().is_none_or(|found| found.hidden)
                            && sought.sids.iter().any(|sid| by.include(sid))
                        {
                            *found = Some(program(false));
                        }
                    }
                }
                Process::Hidden { level } => self.notice_hidden(&Hidden {
                    program: program(true),
                    account: account_of(process.as_raw_handle()),
                    started_at: start_of(process),
                    level,
                    shows_its_owner: true,
                }),
                Process::HiddenEvenFromItsOwner => self.notice_hidden(&Hidden {
                    program: program(true),
                    account: None,
                    started_at: start_of(process),
                    level: None,
                    shows_its_owner: false,
                }),
                Process::OfSomeoneElse | Process::Ended => {}
            }
        }
    }

    fn is_one_of(processes: &[Rc<OwnedHandle>], process: &OwnedHandle) -> bool {
        processes.iter().any(|one| unsafe {
            CompareObjectHandles(one.as_raw_handle(), process.as_raw_handle()) != 0
        })
    }

    fn hidden_but_for_its_owner(listed: WindowsProcessEntry, process: &OwnedHandle) -> Hidden {
        Hidden {
            program: Program {
                pid: listed.pid,
                name: listed.name,
                hidden: true,
            },
            account: account_of_listed(listed.pid),
            started_at: listed.started_at,
            level: integrity_level_of(process.as_raw_handle()),
            shows_its_owner: true,
        }
    }

    fn those_running_of(processes: &[Rc<OwnedHandle>]) -> io::Result<Vec<Hidden>> {
        if processes.is_empty() {
            return Ok(Vec::new());
        }
        let mut running = Vec::new();
        for listed in windows_processes()? {
            let opened = unsafe { OpenProcess(READ_CONTROL, 0, listed.pid) };
            if opened.is_null() {
                continue;
            }
            let opened = unsafe { OwnedHandle::from_raw_handle(opened) };
            if is_one_of(processes, &opened) {
                running.push(hidden_but_for_its_owner(listed, &opened));
            }
        }
        Ok(running)
    }

    pub(super) fn programs_left_by(
        _home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        programs_below(lowest_level_above_every_pane(), traces)
    }

    pub(super) fn programs_below(
        above_every_pane: u32,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        let sought = traces
            .iter()
            .map(|trace| {
                Ok(Sought {
                    sids: Sid::all_of(trace)?,
                    earlier: &trace.earlier,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut search = Search {
            sought,
            programs: vec![None; traces.len()],
            above_every_pane,
            own_account: account_of(unsafe { GetCurrentProcess() }),
        };
        let mut known = Vec::new();
        for _ in 0..MOST_LISTINGS {
            let mut unreadable = examine_every_process(&mut search)?;
            unreadable.retain(|process| !is_one_of(&known, process));
            let running = those_running_of(&unreadable)?;
            for hidden in &running {
                search.notice_hidden(hidden);
            }
            let has_ended_ones = running.len() < unreadable.len();
            if !has_ended_ones || search.programs.iter().all(Option::is_some) {
                search.examine_every_listed_process()?;
                return Ok(search.programs);
            }
            known.append(&mut unreadable);
        }
        Err(too_busy())
    }

    pub fn this_boot() -> Option<String> {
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

    const PANES: &str = "/home/panes";
    const PANE: &str = "/home/panes/of-the-pane";
    const OTHER_PANE: &str = "/home/panes/of-another-pane";

    struct SimulatedMac {
        existing: Vec<&'static str>,
        sandboxed: Vec<(u32, Vec<&'static str>)>,
        unsandboxed: Vec<u32>,
    }

    impl SimulatedMac {
        fn with(sandboxed: Vec<(u32, Vec<&'static str>)>) -> Self {
            Self {
                existing: vec![PANES, PANE, OTHER_PANE],
                sandboxed,
                unsandboxed: vec![std::process::id(), 2],
            }
        }

        fn look(&self, unrelated: &mut HashSet<u32>) -> io::Result<Listing> {
            self.look_for_panes(Some(PANES), unrelated)
        }

        fn look_for_panes(
            &self,
            closed_panes: Option<&str>,
            unrelated: &mut HashSet<u32>,
        ) -> io::Result<Listing> {
            let folders = PaneFolders {
                panes: Path::new(PANES),
                of_each_trace: &[PANE, OTHER_PANE].map(|path| PaneFolder {
                    path: path.into(),
                    closed_panes: closed_panes.map(PathBuf::from),
                }),
            };
            folders.look_among(self, vec![2, 3, 4], unrelated)
        }
    }

    impl Sandboxes for SimulatedMac {
        fn is_sandboxed(&self, pid: u32) -> io::Result<bool> {
            Ok(!self.unsandboxed.contains(&pid))
        }

        fn may_write(&self, pid: u32, folder: &Path) -> io::Result<bool> {
            let exists = self.existing.iter().any(|known| Path::new(known) == folder);
            let allowed = self.unsandboxed.contains(&pid)
                || self.sandboxed.iter().any(|(sandboxed, writable)| {
                    *sandboxed == pid && writable.iter().any(|known| Path::new(known) == folder)
                });
            Ok(exists && allowed)
        }

        fn has_ended(&self, pid: u32) -> bool {
            !self.unsandboxed.contains(&pid)
                && !self
                    .sandboxed
                    .iter()
                    .any(|(sandboxed, _)| *sandboxed == pid)
        }

        fn name_of(&self, _: u32) -> String {
            "tool".into()
        }
    }

    #[test]
    fn only_a_sandbox_that_opens_no_folder_but_the_one_of_the_pane_belongs_to_it() {
        let mac = SimulatedMac::with(vec![(3, vec![PANES, PANE, OTHER_PANE]), (4, vec![PANE])]);
        let mut unrelated = HashSet::new();
        let Listing { programs, ended } = mac.look(&mut unrelated).unwrap();
        assert_eq!(programs, listing(&[Some(4), None], &[]).programs);
        assert!(ended.is_empty());
        assert_eq!(unrelated, HashSet::from([2, 3]));
    }

    #[test]
    fn a_sandbox_open_to_every_pane_is_ruled_out_only_by_a_pane_that_closed_these_very_ones() {
        let everywhere = vec![PANES, PANE, OTHER_PANE];
        let mac = SimulatedMac::with(vec![(3, everywhere), (4, vec![PANE])]);
        for closed_panes in [None, Some("/home-before-its-move/panes")] {
            let mut unrelated = HashSet::new();
            let looked = mac.look_for_panes(closed_panes, &mut unrelated);
            let Listing { programs, .. } = looked.unwrap();
            let found: Vec<_> = programs
                .iter()
                .flatten()
                .map(|program| (program.pid, program.hidden))
                .collect();
            assert_eq!(found, [(4, false), (3, true)], "{closed_panes:?}");
            assert_eq!(unrelated, HashSet::from([2]));
            let message = LeftBehind {
                folder: "/repo".into(),
                program: programs[1].clone().unwrap(),
            }
            .to_string();
            assert!(message.contains("cannot tell whether"), "{message}");
            assert!(message.contains("tool (process 3)"), "{message}");
            assert!(message.contains("restart the computer"), "{message}");
        }
    }

    #[test]
    fn a_claim_taken_before_the_panes_folder_exists_names_the_one_made_later() {
        let scratch = tempfile::tempdir().unwrap();
        let real = scratch.path().join("disk").join("home");
        std::fs::create_dir_all(&real).unwrap();
        let linked = scratch.path().join("linked");
        crate::links::link_directory(&real, &linked).unwrap();
        let elsewhere = scratch.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let suspects = |claimed: &Path| {
            let panes = &*real_panes_in(&linked).to_str().unwrap().to_owned().leak();
            let pane = &*format!("{panes}/of-the-pane").leak();
            let mac = SimulatedMac {
                existing: vec![panes, pane],
                sandboxed: vec![(3, vec![panes, pane])],
                unsandboxed: vec![std::process::id()],
            };
            let folders = PaneFolders {
                panes: Path::new(panes),
                of_each_trace: &[PaneFolder {
                    path: pane.into(),
                    closed_panes: Some(claimed.into()),
                }],
            };
            let looked = folders.look_among(&mac, vec![3], &mut HashSet::new());
            looked.unwrap().programs[0].is_some()
        };

        let claimed = real_panes_in(&linked);
        let panes = crate::panes_dir_in(&real);
        std::fs::create_dir(&panes).unwrap();
        assert_eq!(claimed, panes.canonicalize().unwrap());
        assert!(!suspects(&claimed), "{claimed:?}");

        std::fs::remove_dir(&panes).unwrap();
        crate::links::link_directory(&elsewhere, &panes).unwrap();
        assert!(suspects(&claimed), "{claimed:?}");
    }

    #[test]
    fn a_missing_folder_that_reads_as_closed_to_every_program_leaves_the_answer_unknown() {
        for missing in [PANES, PANE, OTHER_PANE] {
            let mut mac = SimulatedMac::with(vec![(3, vec![]), (4, vec![PANE])]);
            mac.existing.retain(|existing| *existing != missing);
            let looked = mac.look(&mut HashSet::new());
            assert!(looked.is_err(), "{missing}");
        }
    }

    #[test]
    fn a_process_that_ended_before_its_turn_is_never_taken_for_an_unrelated_one() {
        let mac = SimulatedMac::with(vec![(4, vec![])]);
        let mut unrelated = HashSet::new();
        let Listing { programs, ended } = mac.look(&mut unrelated).unwrap();
        assert_eq!(programs, [None, None]);
        assert_eq!(ended, [3]);
        assert_eq!(unrelated, HashSet::from([2, 4]));
        assert!(
            mac.look(&mut HashSet::from([2, 3, 4]))
                .unwrap()
                .ended
                .is_empty()
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Shows {
        Everything,
        OnlyItsOwner,
        OnlyItsToken,
    }

    impl Shows {
        const ALL: [Self; 3] = [Self::Everything, Self::OnlyItsOwner, Self::OnlyItsToken];

        fn to(self, rights: Rights) -> bool {
            match rights {
                Rights::Owner => self != Self::OnlyItsToken,
                Rights::Examine => self != Self::OnlyItsOwner,
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct Simulated {
        of_pane: bool,
        starts: usize,
        ends: usize,
        shows: Shows,
        then: (usize, Shows),
    }

    impl Simulated {
        fn unrelated(shows: Shows) -> Self {
            Self {
                of_pane: false,
                starts: 0,
                ends: usize::MAX,
                shows,
                then: (usize::MAX, shows),
            }
        }

        fn of_pane(shows: Shows) -> Self {
            Self {
                of_pane: true,
                ..Self::unrelated(shows)
            }
        }
    }

    struct SimulatedList {
        processes: Vec<Simulated>,
        step: usize,
        saw_the_pane: bool,
    }

    impl SimulatedList {
        fn runs(&self, at: usize) -> bool {
            (self.processes[at].starts..self.processes[at].ends).contains(&self.step)
        }

        fn shows(&self, at: usize, rights: Rights) -> bool {
            let process = &self.processes[at];
            let (from, then) = process.then;
            let shows = if self.step < from {
                process.shows
            } else {
                then
            };
            shows.to(rights)
        }
    }

    impl Processes for SimulatedList {
        type Process = usize;

        fn next_after(
            &mut self,
            process: Option<&usize>,
            rights: Rights,
        ) -> io::Result<Option<usize>> {
            self.step += 1;
            let first = process.map_or(0, |at| at + 1);
            Ok((first..self.processes.len()).find(|&at| self.runs(at) && self.shows(at, rights)))
        }

        fn open_to_examine(&mut self, process: &usize) -> Option<usize> {
            self.step += 1;
            self.shows(*process, Rights::Examine).then_some(*process)
        }

        fn examine(&mut self, process: &usize) {
            self.step += 1;
            self.saw_the_pane |= self.processes[*process].of_pane && self.runs(*process);
        }
    }

    fn assert_the_pane_is_noticed_among(processes: &[Simulated]) {
        let mut list = SimulatedList {
            processes: processes.to_vec(),
            step: 0,
            saw_the_pane: false,
        };
        let unreadable = examine_every_process(&mut list).unwrap();
        let recorded = unreadable.iter().any(|at| processes[**at].of_pane);
        assert!(list.saw_the_pane || recorded, "{processes:?}");
    }

    const STEPS_OF_A_SHORT_WALK: usize = 60;

    #[test]
    fn a_process_that_changes_its_rights_at_any_step_hides_no_other() {
        for before in Shows::ALL {
            for after in Shows::ALL {
                for of_pane in Shows::ALL {
                    for last in Shows::ALL {
                        for step in 0..STEPS_OF_A_SHORT_WALK {
                            let changing = Simulated {
                                then: (step, after),
                                ..Simulated::unrelated(before)
                            };
                            assert_the_pane_is_noticed_among(&[
                                Simulated::unrelated(Shows::Everything),
                                changing,
                                Simulated::of_pane(of_pane),
                                Simulated::unrelated(last),
                            ]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_program_its_owner_can_name_is_noticed_whenever_it_hides_or_shows_its_token() {
        let owner_reads = [Shows::Everything, Shows::OnlyItsOwner];
        for (before, after) in [(0, 1), (1, 0)] {
            for step in 0..STEPS_OF_A_SHORT_WALK {
                assert_the_pane_is_noticed_among(&[
                    Simulated::unrelated(Shows::OnlyItsToken),
                    Simulated {
                        then: (step, owner_reads[after]),
                        ..Simulated::of_pane(owner_reads[before])
                    },
                    Simulated::unrelated(Shows::Everything),
                ]);
            }
        }
    }

    #[test]
    fn a_program_that_ends_at_any_step_after_it_started_another_hides_nothing() {
        for first in Shows::ALL {
            for next in Shows::ALL {
                for step in 0..STEPS_OF_A_SHORT_WALK {
                    assert_the_pane_is_noticed_among(&[
                        Simulated::unrelated(Shows::Everything),
                        Simulated {
                            ends: step + 1,
                            ..Simulated::of_pane(first)
                        },
                        Simulated::unrelated(Shows::OnlyItsToken),
                        Simulated {
                            starts: step,
                            ..Simulated::of_pane(next)
                        },
                    ]);
                }
            }
        }
    }

    #[test]
    fn processes_that_start_without_end_leave_the_answer_unknown() {
        struct Endless;

        impl Processes for Endless {
            type Process = ();

            fn next_after(&mut self, _: Option<&()>, _: Rights) -> io::Result<Option<()>> {
                Ok(Some(()))
            }

            fn open_to_examine(&mut self, (): &()) -> Option<()> {
                Some(())
            }

            fn examine(&mut self, (): &()) {}
        }

        let unknown = examine_every_process(&mut Endless).unwrap_err();
        assert_eq!(unknown.kind(), io::ErrorKind::ResourceBusy);
    }

    #[cfg(target_os = "macos")]
    fn trace(home: &Path, session: &str) -> Trace {
        Trace {
            session: session.into(),
            folder_sid: None,
            earlier: EarlierPrograms::default(),
            closed_panes: Some(crate::panes_dir_in(&home.canonicalize().unwrap())),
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
        let (own, other) = (trace(&home, "s-1"), trace(&home, "s-2"));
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

    #[cfg(target_os = "macos")]
    struct Confined(std::process::Child);

    #[cfg(target_os = "macos")]
    impl Confined {
        fn run(folder: &Path, rules: &str) -> Self {
            let ready = folder.join("ready");
            let child = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &format!("(version 1)(allow default){rules}")])
                .args(["/bin/sh", "-c", ": > \"$0\"; exec /bin/sleep 120"])
                .arg(&ready)
                .spawn()
                .unwrap();
            let confined = Self(child);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !ready.exists() {
                assert!(std::time::Instant::now() < deadline, "it never starts");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            confined
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Confined {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_sandbox_of_another_origin_never_counts_and_the_search_leaves_no_folder() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let _unrelated = Confined::run(
            elsewhere.path(),
            "(deny file-write* (literal \"/nonexistent\"))",
        );
        let left = programs_left_by(home.path(), &[&trace(home.path(), "s-1")]).unwrap();
        assert_eq!(left, [None]);
        assert!(!crate::pane_dir_in(home.path(), "s-1").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_link_in_the_place_of_the_folder_of_a_pane_leaves_the_answer_unknown() {
        let home = tempfile::tempdir().unwrap();
        let folder = crate::pane_dir_in(home.path(), "s-1");
        std::fs::create_dir_all(crate::panes_dir_in(home.path())).unwrap();
        std::os::unix::fs::symlink(home.path(), &folder).unwrap();
        let refused = programs_left_by(home.path(), &[&trace(home.path(), "s-1")]).unwrap_err();
        assert!(refused.to_string().contains("delete it"), "{refused}");
        assert!(folder.is_symlink());
    }

    #[cfg(windows)]
    const RELAY: [&str; 4] = [
        "--exact",
        "left_behind::tests::start_the_next_program_and_end",
        "--ignored",
        "--nocapture",
    ];

    #[cfg(windows)]
    const RELAY_GOES_ON: &str = "relay-goes-on";

    #[cfg(windows)]
    #[test]
    #[ignore = "runs only as a program of a pane that another test starts"]
    fn start_the_next_program_and_end() {
        use std::os::windows::process::CommandExt as _;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let goes_on = std::fs::metadata(RELAY_GOES_ON)
            .and_then(|file| file.modified())
            .is_ok_and(|since| {
                since
                    .elapsed()
                    .is_ok_and(|age| age < std::time::Duration::from_secs(120))
            });
        if goes_on {
            let next = Command::new(std::env::current_exe().unwrap())
                .args(RELAY)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            drop(next.unwrap());
        }
    }

    #[cfg(windows)]
    fn start_relay_in(folder: &Path, session: &str) {
        use std::os::windows::ffi::OsStrExt as _;
        use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
        use windows_sys::Win32::Foundation::{GENERIC_ALL, HANDLE, LocalFree};
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::{
            ACL, ACL_REVISION, AddAccessAllowedAce, CreateRestrictedToken, CreateWellKnownSid,
            GetTokenInformation, InitializeAcl, PSID, SID_AND_ATTRIBUTES, SetTokenInformation,
            TOKEN_ALL_ACCESS, TOKEN_DEFAULT_DACL, TOKEN_GROUPS, TOKEN_USER, TokenDefaultDacl,
            TokenLogonSid, TokenUser, WRITE_RESTRICTED, WinLocalSystemSid,
        };
        use windows_sys::Win32::System::Threading::{
            CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken,
            PROCESS_INFORMATION, STARTUPINFOW,
        };

        let wide = |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain([0]).collect() };
        let mut own: HANDLE = std::ptr::null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) };
        assert_ne!(opened, 0, "{}", io::Error::last_os_error());
        let own = unsafe { OwnedHandle::from_raw_handle(own) };
        let of_own_token = |class| {
            let mut read = vec![0_u64; 32];
            let mut size = size_of_val(read.as_slice()) as u32;
            let done = unsafe {
                GetTokenInformation(
                    own.as_raw_handle(),
                    class,
                    read.as_mut_ptr().cast(),
                    size,
                    &mut size,
                )
            };
            assert_ne!(done, 0, "{}", io::Error::last_os_error());
            read
        };
        let user_information = of_own_token(TokenUser);
        let user = unsafe { (*user_information.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let logon_information = of_own_token(TokenLogonSid);
        let logon = unsafe { (*logon_information.as_ptr().cast::<TOKEN_GROUPS>()).Groups[0].Sid };
        let sids = ["S-1-1-0", &crate::pane_sandbox_sid(session)].map(|text| {
            let mut sid: PSID = std::ptr::null_mut();
            let text = wide(text.as_ref());
            assert_ne!(
                unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) },
                0
            );
            SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: 0,
            }
        });
        let restricting = [sids[0].Sid, sids[1].Sid, user, logon].map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        });
        let mut restricted: HANDLE = std::ptr::null_mut();
        let created = unsafe {
            CreateRestrictedToken(
                own.as_raw_handle(),
                WRITE_RESTRICTED,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                restricting.len() as u32,
                restricting.as_ptr(),
                &mut restricted,
            )
        };
        assert_ne!(created, 0, "{}", io::Error::last_os_error());
        let restricted = unsafe { OwnedHandle::from_raw_handle(restricted) };
        let mut system = [0_u64; 16];
        let mut size = size_of_val(&system) as u32;
        let known = unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                std::ptr::null_mut(),
                system.as_mut_ptr().cast(),
                &mut size,
            )
        };
        assert_ne!(known, 0, "{}", io::Error::last_os_error());
        let mut access = [0_u64; 64];
        let default = TOKEN_DEFAULT_DACL {
            DefaultDacl: access.as_mut_ptr().cast::<ACL>(),
        };
        let opened_to_itself = unsafe {
            InitializeAcl(
                default.DefaultDacl,
                size_of_val(&access) as u32,
                ACL_REVISION,
            ) != 0
                && [user, system.as_mut_ptr().cast(), sids[1].Sid]
                    .into_iter()
                    .all(|sid| {
                        AddAccessAllowedAce(default.DefaultDacl, ACL_REVISION, GENERIC_ALL, sid)
                            != 0
                    })
                && SetTokenInformation(
                    restricted.as_raw_handle(),
                    TokenDefaultDacl,
                    (&raw const default).cast(),
                    size_of_val(&default) as u32,
                ) != 0
        };
        assert!(opened_to_itself, "{}", io::Error::last_os_error());
        for sid in sids {
            unsafe { LocalFree(sid.Sid) };
        }

        let program = std::env::current_exe().unwrap();
        let mut command = wide(format!("\"{}\" {}", program.display(), RELAY.join(" ")).as_ref());
        let folder = wide(folder.as_os_str());
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessAsUserW(
                restricted.as_raw_handle(),
                std::ptr::null(),
                command.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_NO_WINDOW,
                std::ptr::null(),
                folder.as_ptr(),
                &startup,
                &mut started,
            )
        };
        assert_ne!(created, 0, "{}", io::Error::last_os_error());
        for handle in [started.hProcess, started.hThread] {
            drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        }
    }

    #[cfg(windows)]
    fn hide_the_token_of(program: &std::process::Child) {
        use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
        use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
        use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, WRITE_DAC};
        use windows_sys::Win32::System::Threading::OpenProcessToken;

        let readable_rights_only: Vec<u16> = "D:P(A;;RC;;;WD)".encode_utf16().chain([0]).collect();
        let mut token: HANDLE = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let hidden = unsafe {
            OpenProcessToken(
                program.as_raw_handle(),
                READ_CONTROL | WRITE_DAC,
                &mut token,
            ) != 0
                && ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    readable_rights_only.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                ) != 0
                && SetKernelObjectSecurity(token, DACL_SECURITY_INFORMATION, descriptor) != 0
        };
        assert!(hidden, "{}", io::Error::last_os_error());
        drop(unsafe { OwnedHandle::from_raw_handle(token) });
        unsafe { LocalFree(descriptor) };
    }

    #[cfg(windows)]
    fn account(numbers: &[u32]) -> Vec<u8> {
        [1, numbers.len() as u8, 0, 0, 0, 0, 0, 5]
            .into_iter()
            .chain(numbers.iter().flat_map(|number| number.to_le_bytes()))
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_program_of_an_account_kept_for_windows_never_counts() {
        let own = account(&[21, 1, 2, 3, 1001]);
        let font_driver = account(&[96, 0, 1]);
        let local_service = account(&[19]);
        let counts =
            |account: Option<&[u8]>, own: Option<&[u8]>| system::can_be_of_a_pane(account, own);

        assert!(!counts(Some(&font_driver), Some(&own)));
        assert!(!counts(Some(&account(&[90, 0, 1])), Some(&own)));
        assert!(!counts(Some(&local_service), Some(&own)));

        assert!(counts(Some(&own), Some(&own)));
        assert!(counts(None, Some(&own)));
        assert!(counts(Some(&font_driver), None));
        assert!(counts(Some(&account(&[21, 1, 2, 3, 1002])), Some(&own)));
        assert!(counts(Some(&account(&[12, 1, 2, 3, 4])), Some(&own)));
        assert!(counts(Some(&local_service), Some(&local_service)));
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_program_counts_unless_it_runs_above_every_pane() {
        const LOW: u32 = 0x1000;
        const ABOVE_EVERY_LEVEL: u32 = u32::MAX;
        let mut trace = Trace {
            session: "s-hidden".into(),
            folder_sid: None,
            earlier: EarlierPrograms::all_running_now(),
            closed_panes: None,
        };
        let mut program = std::process::Command::new("ping.exe")
            .args(["-n", "120", "127.0.0.1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut first_answers = [0; 64];
        std::io::Read::read_exact(program.stdout.as_mut().unwrap(), &mut first_answers).unwrap();
        hide_the_token_of(&program);
        let found_below = |level: Option<u32>, trace: &Trace| {
            let mut left = match level {
                Some(level) => system::programs_below(level, &[trace]),
                None => programs_left_by(Path::new("unused"), &[trace]),
            }
            .unwrap();
            left.pop().unwrap()
        };
        let as_the_server_looks = found_below(None, &trace);
        let below_every_level = found_below(Some(ABOVE_EVERY_LEVEL), &trace);
        let above_the_panes = found_below(Some(LOW), &trace);
        trace.earlier = EarlierPrograms::all_running_now();
        let as_an_earlier_one = found_below(None, &trace);
        let ended_early = program.try_wait().unwrap();
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(ended_early, None, "the hidden program ended by itself");

        let hidden = Some(Program {
            pid: program.id(),
            name: "PING.EXE".into(),
            hidden: true,
        });
        assert_eq!(as_the_server_looks, hidden);
        assert_eq!(below_every_level, hidden);
        assert_eq!(above_the_panes, None);
        assert_eq!(as_an_earlier_one, None);
    }

    #[cfg(windows)]
    fn close_to_its_owner(program: &std::process::Child) {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

        let nothing_for_the_owner: Vec<u16> =
            "D:P(A;;0x0;;;OW)".encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        let closed = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                nothing_for_the_owner.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            ) != 0
                && SetKernelObjectSecurity(
                    program.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    descriptor,
                ) != 0
        };
        assert!(closed, "{}", io::Error::last_os_error());
        unsafe { LocalFree(descriptor) };
    }

    #[cfg(windows)]
    #[test]
    fn a_program_closed_to_its_owner_counts_until_it_ends_unless_no_pane_can_have_started_it() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_program_closed_to_its_owner_counts_until_it_ends_unless_no_pane_can_have_started_it,
        )
        .unwrap()
        {
            return;
        }
        let before = EarlierPrograms::all_running_now();
        let mut program = std::process::Command::new("ping.exe")
            .args(["-n", "120", "127.0.0.1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut first_answers = [0; 64];
        std::io::Read::read_exact(program.stdout.as_mut().unwrap(), &mut first_answers).unwrap();
        close_to_its_owner(&program);
        let pid = program.id();
        let is_found_after = |earlier: &EarlierPrograms| {
            let trace = Trace {
                session: "s-closed".into(),
                folder_sid: None,
                earlier: earlier.clone(),
                closed_panes: None,
            };
            let left = programs_left_by(Path::new("unused"), &[&trace]).unwrap();
            left[0]
                .as_ref()
                .is_some_and(|left| left.pid == pid && left.hidden)
        };
        let own_session = system::own_windows_session().unwrap();
        let in_another_session = EarlierPrograms {
            windows_sessions: vec![own_session + 1],
            ..before.clone()
        };
        let in_an_earlier_record = EarlierPrograms {
            windows_sessions: Vec::new(),
            ..before.clone()
        };
        let found = [
            is_found_after(&before),
            is_found_after(&EarlierPrograms::parse(&before.to_string())),
            is_found_after(&in_an_earlier_record),
            is_found_after(&in_another_session),
            is_found_after(&EarlierPrograms::all_running_now()),
            is_found_after(&EarlierPrograms::default()),
        ];
        let ended_early = program.try_wait().unwrap();
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(ended_early, None, "the closed program ended by itself");
        assert_eq!(found, [true, true, true, false, false, false]);
        assert!(!is_found_after(&before), "with a handle to it still held");
    }

    #[cfg(windows)]
    #[test]
    fn a_closed_program_of_the_session_of_services_never_counts() {
        let program = |pid| Lifetime { pid, started_at: 7 };
        let earlier = EarlierPrograms {
            programs: vec![program(1)],
            windows_sessions: vec![WINDOWS_SESSION_OF_SERVICES, 3],
        };
        assert!(earlier.may_be_followed_by(program(2), 3));
        assert!(!earlier.may_be_followed_by(program(1), 3));
        assert!(!earlier.may_be_followed_by(program(2), 4));
        assert!(!earlier.may_be_followed_by(program(2), WINDOWS_SESSION_OF_SERVICES));
    }

    #[cfg(windows)]
    #[test]
    fn a_record_gains_the_session_of_each_server_that_opens_a_pane_there() {
        let mut elsewhere = EarlierPrograms::parse("a:7,@ffff");
        assert_eq!(elsewhere.windows_sessions, [0xffff]);
        assert!(elsewhere.add_own_windows_session());
        assert!(!elsewhere.add_own_windows_session());
        let own = system::own_windows_session().unwrap();
        assert_eq!(elsewhere.to_string(), format!("a:7,@ffff,@{own:x}"));
        assert!(!EarlierPrograms::default().add_own_windows_session());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_that_ends_as_soon_as_it_started_the_next_one_never_hides_it() {
        use std::time::{Duration, Instant};

        let folder = tempfile::tempdir().unwrap();
        let goes_on = folder.path().join(RELAY_GOES_ON);
        std::fs::write(&goes_on, "").unwrap();
        let own = Trace {
            session: "s-relay".into(),
            folder_sid: None,
            earlier: EarlierPrograms::default(),
            closed_panes: None,
        };
        let other = Trace {
            session: "s-other".into(),
            folder_sid: None,
            earlier: EarlierPrograms::default(),
            closed_panes: None,
        };
        let left = || programs_left_by(folder.path(), &[&own, &other]);
        start_relay_in(folder.path(), &own.session);

        let deadline = Instant::now() + Duration::from_secs(60);
        let mut checks = Vec::new();
        let mut programs = std::collections::BTreeSet::new();
        while checks.len() < 100 || programs.len() < 2 {
            assert!(
                Instant::now() < deadline,
                "the relay never passed on: {programs:?} in {} checks, the last {:?}",
                checks.len(),
                checks.last()
            );
            let check = left();
            if let Ok([Some(program), _]) = check.as_deref()
                && !program.hidden
            {
                programs.insert(program.pid);
            }
            checks.push(check);
        }

        std::fs::remove_file(&goes_on).unwrap();
        loop {
            let still_there = left();
            if matches!(still_there.as_deref(), Ok([None, None])) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the relay never ends: {still_there:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        for (at, check) in checks.into_iter().enumerate() {
            let [of_pane, of_other] = check.unwrap().try_into().unwrap();
            let program = of_pane.filter(|program| !program.hidden);
            assert!(program.is_some(), "check {at}");
            assert!(of_other.is_none_or(|program| program.hidden), "check {at}");
        }
    }
}
