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

#[cfg(any(target_os = "macos", test))]
struct Listing {
    programs: Vec<Option<Program>>,
    ended: Vec<u32>,
}

pub(crate) fn programs_left_by(home: &Path, traces: &[&Trace]) -> io::Result<Vec<Option<Program>>> {
    if traces.is_empty() {
        return Ok(Vec::new());
    }
    system::programs_left_by(home, traces)
}

pub fn program_of_a_sandboxed_folder(home: &Path, folder_sid: &str) -> io::Result<Option<Program>> {
    let trace = Trace {
        session: String::new(),
        folder_sid: Some(folder_sid.into()),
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

pub(crate) use system::this_boot;

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::{Program, Trace};
    use std::io;
    use std::path::Path;

    pub(super) fn programs_left_by(
        _home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        Ok(vec![None; traces.len()])
    }

    pub(crate) fn this_boot() -> Option<String> {
        None
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Listing, Program, Trace, settled};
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

    pub(super) fn programs_left_by(
        home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        settled(|| look_for_programs(home, traces))
    }

    fn look_for_programs(home: &Path, traces: &[&Trace]) -> io::Result<Listing> {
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
    use super::{
        MOST_LISTINGS, Processes, Program, Rights, Trace, examine_every_process, too_busy,
    };
    use std::io;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::path::Path;
    use std::rc::Rc;

    use windows_sys::Win32::Foundation::{
        CompareObjectHandles, DuplicateHandle, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE,
        LocalFree, NTSTATUS, RtlNtStatusToDosError, STATUS_NO_MORE_ENTRIES, WAIT_OBJECT_0,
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
        GetCurrentProcess, GetProcessId, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
        WaitForSingleObject,
    };

    const EXAMINED: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    const LONGEST_PATH: usize = 1 << 15;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtGetNextProcess(
            process: HANDLE,
            access: u32,
            attributes: u32,
            flags: u32,
            next: *mut HANDLE,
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
        Hidden,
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

    fn examine(process: &OwnedHandle) -> Process {
        let examined = match open_token(process, TOKEN_QUERY) {
            Some(token) => RestrictingSids::of(&token).map_or(Process::Hidden, Process::Restricted),
            None if open_token(process, READ_CONTROL).is_none() => Process::OfSomeoneElse,
            None => Process::Hidden,
        };
        if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
            return Process::Ended;
        }
        examined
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

    struct Search {
        sought: Vec<Vec<Sid>>,
        programs: Vec<Option<Program>>,
    }

    impl Processes for Search {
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
            let examined = examine(process);
            for (program, sids) in self.programs.iter_mut().zip(&self.sought) {
                let hidden = match &examined {
                    Process::Restricted(by) if sids.iter().any(|sid| by.include(sid)) => false,
                    Process::Hidden => true,
                    _ => continue,
                };
                if program.as_ref().is_none_or(|found| found.hidden && !hidden) {
                    *program = Some(Program {
                        pid: unsafe { GetProcessId(process.as_raw_handle()) },
                        name: name_of(process),
                        hidden,
                    });
                }
            }
        }
    }

    fn is_one_of(processes: &[Rc<OwnedHandle>], process: &OwnedHandle) -> bool {
        processes.iter().any(|one| unsafe {
            CompareObjectHandles(one.as_raw_handle(), process.as_raw_handle()) != 0
        })
    }

    fn first_running_of(processes: &[Rc<OwnedHandle>]) -> io::Result<Option<Program>> {
        let listed = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if listed == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let listed = unsafe { OwnedHandle::from_raw_handle(listed) };
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = unsafe { Process32FirstW(listed.as_raw_handle(), &mut entry) };
        while more != 0 {
            let pid = entry.th32ProcessID;
            let opened = unsafe { OpenProcess(READ_CONTROL, 0, pid) };
            if !opened.is_null() {
                let opened = unsafe { OwnedHandle::from_raw_handle(opened) };
                if is_one_of(processes, &opened) {
                    let name = entry.szExeFile.split(|unit| *unit == 0).next();
                    return Ok(Some(Program {
                        pid,
                        name: String::from_utf16_lossy(name.unwrap_or_default()),
                        hidden: true,
                    }));
                }
            }
            more = unsafe { Process32NextW(listed.as_raw_handle(), &mut entry) };
        }
        let stopped = io::Error::last_os_error();
        if stopped.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
            return Err(stopped);
        }
        Ok(None)
    }

    pub(super) fn programs_left_by(
        _home: &Path,
        traces: &[&Trace],
    ) -> io::Result<Vec<Option<Program>>> {
        let sought = traces
            .iter()
            .map(|trace| Sid::all_of(trace))
            .collect::<io::Result<Vec<_>>>()?;
        let mut search = Search {
            sought,
            programs: vec![None; traces.len()],
        };
        let mut ended = Vec::new();
        for _ in 0..MOST_LISTINGS {
            let mut unreadable = examine_every_process(&mut search)?;
            unreadable.retain(|process| !is_one_of(&ended, process));
            if unreadable.is_empty() || search.programs.iter().all(Option::is_some) {
                return Ok(search.programs);
            }
            if let Some(hidden) = first_running_of(&unreadable)? {
                for program in &mut search.programs {
                    program.get_or_insert_with(|| hidden.clone());
                }
                return Ok(search.programs);
            }
            ended.append(&mut unreadable);
        }
        Err(too_busy())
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
        use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::{
            CreateRestrictedToken, GetTokenInformation, PSID, SID_AND_ATTRIBUTES, TOKEN_ALL_ACCESS,
            TOKEN_GROUPS, TOKEN_USER, TokenLogonSid, TokenUser, WRITE_RESTRICTED,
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
    #[test]
    fn a_program_that_ends_as_soon_as_it_started_the_next_one_never_hides_it() {
        use std::time::{Duration, Instant};

        let folder = tempfile::tempdir().unwrap();
        let goes_on = folder.path().join(RELAY_GOES_ON);
        std::fs::write(&goes_on, "").unwrap();
        let own = Trace {
            session: "s-relay".into(),
            folder_sid: None,
        };
        let other = Trace {
            session: "s-other".into(),
            folder_sid: None,
        };
        let left = || programs_left_by(folder.path(), &[&own, &other]);
        start_relay_in(folder.path(), &own.session);

        let checks: Vec<_> = (0..100).map(|_| left()).collect();

        std::fs::remove_file(&goes_on).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !matches!(left().as_deref(), Ok([None, None])) {
            assert!(Instant::now() < deadline, "the relay never ends");
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut pids = Vec::new();
        for (at, check) in checks.into_iter().enumerate() {
            let [of_pane, of_other] = check.unwrap().try_into().unwrap();
            let program = of_pane.filter(|program| !program.hidden);
            pids.push(program.ok_or(at).unwrap().pid);
            assert!(of_other.is_none_or(|program| program.hidden), "check {at}");
        }
        pids.dedup();
        assert!(pids.len() > 1, "the relay never passed on");
    }
}
