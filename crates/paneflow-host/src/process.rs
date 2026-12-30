use paneflow_peer::Lifetime;
#[cfg(unix)]
use paneflow_peer::ParentLink;
#[cfg(windows)]
pub use paneflow_peer::WindowsProcessEntry;
use serde::{Deserialize, Serialize};
use std::io;
#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;
use std::time::Instant;

const DISCOVERY_PASSES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
}

impl ProcessIdentity {
    pub fn capture(pid: u32) -> Self {
        Self {
            pid,
            started_at: process_start_time(pid),
        }
    }

    pub(crate) fn lifetime(&self) -> Lifetime {
        Lifetime::running(self.pid, self.started_at)
    }

    pub fn is_provably_live(&self) -> bool {
        matches!(self.verify(), ProcessVerdict::Live)
    }

    pub fn verify(&self) -> ProcessVerdict {
        self.judge(process_start_time, process_is_running, process_is_absent)
    }

    fn judge(
        &self,
        start_time: impl FnOnce(u32) -> Option<u64>,
        is_running: impl FnOnce(u32) -> Option<bool>,
        is_absent: impl FnOnce(u32) -> bool,
    ) -> ProcessVerdict {
        let running = match (self.started_at, start_time(self.pid)) {
            (Some(recorded), Some(observed)) if observed != recorded => Some(false),
            (Some(_), Some(_)) => is_running(self.pid),
            _ => None,
        };
        match running {
            Some(true) => ProcessVerdict::Live,
            Some(false) => ProcessVerdict::Gone,
            None if is_absent(self.pid) => ProcessVerdict::Gone,
            None => ProcessVerdict::Unverifiable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessVerdict {
    Live,
    Gone,
    Unverifiable,
}

#[cfg(windows)]
fn process_is_absent(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32)
    } else {
        unsafe {
            CloseHandle(handle);
        }
        false
    }
}

#[cfg(unix)]
fn process_is_absent(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    pid > 0
        && unsafe { libc::kill(pid, 0) } != 0
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
pub(crate) fn process_is_running(pid: u32) -> Option<bool> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        if unsafe { GetLastError() } != ERROR_ACCESS_DENIED {
            return None;
        }
        let listed = windows_process_entries_named().ok()?;
        return Some(listed.iter().any(|entry| entry.pid == pid));
    }
    let mut code = 0u32;
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe { CloseHandle(handle) };
    (ok != 0).then_some(code == STILL_ACTIVE as u32)
}

#[cfg(target_os = "linux")]
pub(crate) fn process_is_running(pid: u32) -> Option<bool> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_owned))
        })
        .map(|state| state != "Z" && state != "X")
}

#[cfg(target_os = "macos")]
pub(crate) fn process_is_running(pid: u32) -> Option<bool> {
    paneflow_peer::process_record(pid)
        .ok()
        .map(|record| !record.exited)
}

pub use paneflow_peer::process_start_time;

#[cfg(unix)]
pub fn verified_process_group(child_pid: u32) -> Option<i32> {
    let pid = i32::try_from(child_pid).ok().filter(|pid| *pid > 0)?;
    (unsafe { libc::getpgid(pid) } == pid).then_some(pid)
}

#[cfg(unix)]
fn session_of(pid: u32) -> Option<i32> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    Some(unsafe { libc::getsid(pid) }).filter(|session| *session > 0)
}

#[cfg(unix)]
fn verified_session(root_pid: u32) -> Option<i32> {
    session_of(root_pid).filter(|session| u32::try_from(*session) == Ok(root_pid))
}

#[cfg(unix)]
pub(crate) type SystemEntries = Vec<(ProcessIdentity, u32, i32)>;

#[cfg(windows)]
pub(crate) type SystemEntries = Vec<WindowsProcessEntry>;

#[cfg(unix)]
pub(crate) fn list_system_processes() -> io::Result<SystemEntries> {
    unix_process_entries()
}

#[cfg(windows)]
pub(crate) fn list_system_processes() -> io::Result<SystemEntries> {
    windows_process_entries_named()
}

#[derive(Default)]
struct Quiet {
    since: Option<Instant>,
    proven: bool,
}

impl Quiet {
    fn observe(&mut self, running: usize) {
        if running == 0 {
            self.since.get_or_insert_with(Instant::now);
        } else {
            *self = Self::default();
        }
    }

    fn listed(&mut self, taken_at: Instant, found_more: bool) {
        if found_more {
            *self = Self::default();
        } else {
            self.proven = self.since.is_some_and(|since| since <= taken_at);
        }
    }
}

#[cfg(unix)]
pub(crate) struct UnixProcessTreeOwner {
    root: ProcessIdentity,
    quiet: Quiet,
    group: Option<i32>,
    session: Option<i32>,
    descendants: Vec<ProcessIdentity>,
    snapshot_failed: bool,
    #[cfg(target_os = "macos")]
    root_reaped: bool,
}

#[cfg(target_os = "linux")]
pub fn unix_process_entries() -> io::Result<Vec<(ProcessIdentity, u32, i32)>> {
    crate::work_counters::PROCESS_LISTINGS.increment();
    let mut entries = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if vanished_while_listed(&error) => continue,
            Err(error) => return Err(error),
        };
        let Some((_, stat)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<_> = stat.split_whitespace().collect();
        if fields.len() < 20 || fields[0] == "Z" || fields[0] == "X" {
            continue;
        }
        if let (Ok(parent), Ok(group), Ok(started)) =
            (fields[1].parse(), fields[2].parse(), fields[19].parse())
        {
            entries.push((
                ProcessIdentity {
                    pid,
                    started_at: Some(started),
                },
                parent,
                group,
            ));
        }
    }
    Ok(entries)
}

#[cfg(target_os = "linux")]
fn vanished_while_listed(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "macos")]
pub fn unix_process_entries() -> io::Result<Vec<(ProcessIdentity, u32, i32)>> {
    crate::work_counters::PROCESS_LISTINGS.increment();
    let bytes = unsafe { libc::proc_listpids(1, 0, std::ptr::null_mut(), 0) };
    if bytes <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut pids = vec![0i32; bytes as usize / std::mem::size_of::<i32>() + 1024];
    let written = unsafe {
        libc::proc_listpids(
            1,
            0,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(pids.as_slice()) as i32,
        )
    };
    if written <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut entries = Vec::new();
    for pid in pids
        .into_iter()
        .take(written as usize / std::mem::size_of::<i32>())
        .filter(|pid| *pid > 0)
    {
        let Ok(record) = paneflow_peer::process_record(pid as u32) else {
            continue;
        };
        if !record.exited {
            entries.push((
                ProcessIdentity {
                    pid: record.pid,
                    started_at: Some(record.started_at),
                },
                record.parent_pid,
                record.group as i32,
            ));
        }
    }
    Ok(entries)
}

#[cfg(unix)]
impl UnixProcessTreeOwner {
    pub(crate) fn new(root: ProcessIdentity) -> Self {
        Self {
            root,
            quiet: Quiet::default(),
            group: verified_process_group(root.pid),
            session: verified_session(root.pid),
            descendants: Vec::new(),
            snapshot_failed: false,
            #[cfg(target_os = "macos")]
            root_reaped: false,
        }
    }

    pub(crate) fn root(&self) -> ProcessIdentity {
        self.root
    }

    pub(crate) fn root_is_gone(&self) -> bool {
        self.root.verify() == ProcessVerdict::Gone
    }

    fn root_is_identified(&self) -> bool {
        self.root.pid != 0 && self.root.started_at.is_some()
    }

    pub(crate) fn discover(&mut self) {
        for _ in 0..DISCOVERY_PASSES {
            self.unresolved();
            let taken_at = Instant::now();
            self.discover_from(taken_at, &unix_process_entries());
            if self.unresolved() > 0 || self.settled() {
                return;
            }
        }
    }

    pub(crate) fn discover_from(&mut self, taken_at: Instant, listing: &io::Result<SystemEntries>) {
        self.quiet.proven = false;
        if !self.root_is_identified() {
            self.snapshot_failed = true;
            return;
        }
        let entries = match listing {
            Ok(entries) => entries,
            Err(_) => {
                self.snapshot_failed = true;
                return;
            }
        };
        self.snapshot_failed = false;
        let known = self.descendants.len();
        let root_retained = self.root.started_at.is_some()
            && process_start_time(self.root.pid) == self.root.started_at;
        let is_held_by = |belongs: &dyn Fn(&ProcessIdentity) -> bool| {
            root_retained
                || self
                    .descendants
                    .iter()
                    .any(|known| known.verify() == ProcessVerdict::Live && belongs(known))
        };
        let group_retained =
            is_held_by(&|known| self.group == Some(unsafe { libc::getpgid(known.pid as i32) }));
        let session_retained = is_held_by(&|known| self.session == session_of(known.pid));
        if !group_retained {
            self.group = None;
        }
        if !session_retained {
            self.session = None;
        }
        loop {
            let before = self.descendants.len();
            for (identity, parent, group) in entries {
                if identity.pid == self.root.pid
                    || !self.root.lifetime().saw_the_start_of(identity.started_at)
                    || self.descendants.contains(identity)
                {
                    continue;
                }
                let link = ParentLink {
                    pid: identity.pid,
                    parent_pid: *parent,
                    started_at: identity.started_at,
                };
                let related = (root_retained && link.is_child_of(self.root.lifetime()))
                    || self.group == Some(*group)
                    || (self.session.is_some() && self.session == session_of(identity.pid))
                    || self.descendants.iter().any(|known| {
                        link.is_child_of(known.lifetime()) && known.verify() == ProcessVerdict::Live
                    });
                if related {
                    self.descendants.push(*identity);
                }
            }
            if self.descendants.len() == before {
                break;
            }
        }
        if self.root.verify() == ProcessVerdict::Gone
            && !entries
                .iter()
                .any(|(_, _, group)| self.group == Some(*group))
        {
            self.group = None;
        }
        self.quiet.listed(taken_at, self.descendants.len() > known);
    }

    pub(crate) fn settled(&self) -> bool {
        self.quiet.proven
    }

    pub(crate) fn unresolved(&mut self) -> usize {
        self.descendants
            .retain(|identity| identity.verify() != ProcessVerdict::Gone);
        self.quiet.observe(self.descendants.len());
        self.descendants.len() + usize::from(self.snapshot_failed)
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize {
        self.descendants.len()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn root_reaped(&mut self) {
        self.root_reaped = true;
    }

    pub(crate) fn signal(&mut self, force: bool) {
        self.discover();
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        let hangup = (!force).then_some((&self.root, libc::SIGHUP));
        for (identity, signal) in self
            .descendants
            .iter()
            .rev()
            .map(|descendant| (descendant, signal))
            .chain(hangup)
            .chain(std::iter::once((&self.root, signal)))
        {
            if identity.verify() == ProcessVerdict::Live {
                #[cfg(target_os = "linux")]
                signal_verified_unix(*identity, signal);
                #[cfg(target_os = "macos")]
                if *identity == self.root && !self.root_reaped {
                    if unsafe { libc::kill(identity.pid as i32, signal) } != 0 {
                        log::warn!(
                            "paneflow-host: retained root pid={} signal failed: {}",
                            identity.pid,
                            io::Error::last_os_error()
                        );
                    }
                } else if let Err(error) =
                    MacSignalTarget::acquire(*identity).and_then(|target| target.signal(signal))
                {
                    log::warn!(
                        "paneflow-host: descendant pid={} signal is unresolved: {error}",
                        identity.pid
                    );
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn signal_verified_unix(identity: ProcessIdentity, signal: i32) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, identity.pid, 0) };
    if fd < 0 {
        return;
    }
    let handle = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    if identity.verify() == ProcessVerdict::Live {
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                handle.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            );
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn await_exit_unreaped(pid: u32) -> bool {
    let id = libc::id_t::from(pid);
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let waited =
            unsafe { libc::waitid(libc::P_PID, id, &mut info, libc::WEXITED | libc::WNOWAIT) };
        if waited == 0 {
            return true;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacProcessUniqueInfo {
    uuid: [u8; 16],
    unique_id: u64,
    parent_unique_id: u64,
    pid_version: i32,
    reserved: [u32; 5],
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacProcessBsdUniqueInfo {
    bsd: libc::proc_bsdinfo,
    unique: MacProcessUniqueInfo,
}

#[cfg(target_os = "macos")]
struct MacSignalTarget {
    audit_token: [u32; 8],
}

#[cfg(target_os = "macos")]
impl MacSignalTarget {
    fn acquire(identity: ProcessIdentity) -> io::Result<Self> {
        const PROC_PIDT_BSDINFOWITHUNIQID: i32 = 18;
        let pid = i32::try_from(identity.pid)
            .ok()
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        let mut info: MacProcessBsdUniqueInfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<MacProcessBsdUniqueInfo>() as i32;
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                PROC_PIDT_BSDINFOWITHUNIQID,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        if written != size {
            return Err(io::Error::last_os_error());
        }
        let started_at =
            info.bsd.pbi_start_tvsec.saturating_mul(1_000_000) + info.bsd.pbi_start_tvusec;
        if info.bsd.pbi_pid != identity.pid
            || identity.started_at != Some(started_at)
            || info.bsd.pbi_status == libc::SZOMB
        {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        let mut audit_token = [0; 8];
        audit_token[5] = identity.pid;
        audit_token[7] = info.unique.pid_version as u32;
        Ok(Self { audit_token })
    }

    fn signal(&self, signal: i32) -> io::Result<()> {
        type SignalWithAuditToken = unsafe extern "C" fn(*const [u32; 8], i32) -> i32;
        static SIGNAL: std::sync::OnceLock<Option<SignalWithAuditToken>> =
            std::sync::OnceLock::new();
        let signal_with_token = SIGNAL
            .get_or_init(|| {
                let address = unsafe {
                    libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr())
                };
                (!address.is_null()).then(|| unsafe {
                    std::mem::transmute::<*mut libc::c_void, SignalWithAuditToken>(address)
                })
            })
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ENOSYS))?;
        let status = unsafe { signal_with_token(&raw const self.audit_token, signal) };
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status))
        }
    }
}

#[cfg(windows)]
pub const WINDOWS_PROCESS_TREE_TERMINATION_BUDGET: Duration = Duration::from_secs(5);

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowsProcessTreeTerminationResult {
    pub targeted: usize,
    pub terminate_requested: usize,
    pub already_exited: usize,
    pub failures: usize,
    pub timed_out: usize,
    pub deadline_exhausted: bool,
}

#[cfg(windows)]
pub fn windows_process_entries_named() -> io::Result<Vec<WindowsProcessEntry>> {
    crate::work_counters::PROCESS_LISTINGS.increment();
    paneflow_peer::windows_processes()
}

#[cfg(windows)]
fn windows_wait_timeout_ms(remaining: Duration) -> Option<u32> {
    const MAX_FINITE_WAIT_MS: u32 = u32::MAX - 1;
    let milliseconds = remaining.as_millis().min(u128::from(MAX_FINITE_WAIT_MS)) as u32;
    (milliseconds != 0).then_some(milliseconds)
}

#[cfg(windows)]
pub(crate) struct WindowsTerminationHandle {
    identity: ProcessIdentity,
    handle: std::os::windows::io::OwnedHandle,
    seen_ended_at: Option<Instant>,
}

#[cfg(windows)]
impl std::os::windows::io::AsHandle for WindowsTerminationHandle {
    fn as_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        self.handle.as_handle()
    }
}

#[cfg(windows)]
impl WindowsTerminationHandle {
    pub(crate) fn end(&self) -> io::Result<()> {
        use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
        use windows_sys::Win32::System::Threading::TerminateProcess;
        if unsafe { TerminateProcess(self.raw(), STATUS_CONTROL_C_EXIT.cast_unsigned()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn open(identity: ProcessIdentity) -> io::Result<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | 0x0010_0000,
                0,
                identity.pid,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
        let process = Self {
            identity,
            handle,
            seen_ended_at: None,
        };
        if process.started_at() != identity.started_at || identity.started_at.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "process identity changed before its termination handle was acquired",
            ));
        }
        Ok(process)
    }

    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.handle.as_raw_handle()
    }

    fn times(&self) -> Option<(u64, u64)> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        let mut creation: FILETIME = unsafe { std::mem::zeroed() };
        let mut exit: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessTimes(self.raw(), &mut creation, &mut exit, &mut kernel, &mut user)
        };
        (ok != 0).then(|| {
            (
                (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime),
                (u64::from(exit.dwHighDateTime) << 32) | u64::from(exit.dwLowDateTime),
            )
        })
    }

    fn started_at(&self) -> Option<u64> {
        self.times().map(|(creation, _)| creation)
    }

    fn exited_at(&self) -> Option<u64> {
        if !self.exited() {
            return None;
        }
        self.times().map(|(_, exit)| exit).filter(|exit| *exit != 0)
    }

    fn lifetime(&self) -> Lifetime {
        Lifetime {
            ended_at: self.exited_at(),
            ..self.identity.lifetime()
        }
    }

    pub(crate) fn exited(&self) -> bool {
        (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(self.raw(), 0) })
            == windows_sys::Win32::Foundation::WAIT_OBJECT_0
    }
}

#[cfg(windows)]
pub(crate) struct WindowsProcessTreeOwner {
    root: ProcessIdentity,
    quiet: Quiet,
    handles: Vec<WindowsTerminationHandle>,
    unresolved: Vec<ProcessIdentity>,
    snapshot_failed: bool,
    #[cfg(test)]
    pub(crate) before_termination: Option<Box<dyn FnOnce() + Send>>,
}

#[cfg(windows)]
impl WindowsProcessTreeOwner {
    pub(crate) fn new(root: ProcessIdentity) -> Self {
        let mut owner = Self {
            root,
            quiet: Quiet::default(),
            handles: Vec::new(),
            unresolved: Vec::new(),
            snapshot_failed: false,
            #[cfg(test)]
            before_termination: None,
        };
        owner.retain(root);
        owner
    }

    fn retain(&mut self, identity: ProcessIdentity) {
        if self
            .handles
            .iter()
            .any(|process| process.identity == identity)
            || self.unresolved.contains(&identity)
        {
            return;
        }
        match WindowsTerminationHandle::open(identity) {
            Ok(process) => self.handles.push(process),
            Err(_) => self.unresolved.push(identity),
        }
    }

    pub(crate) fn root(&self) -> ProcessIdentity {
        self.root
    }

    pub(crate) fn root_is_gone(&self) -> bool {
        self.root.verify() == ProcessVerdict::Gone
    }

    pub(crate) fn discover(&mut self) {
        for _ in 0..DISCOVERY_PASSES {
            self.unresolved();
            let taken_at = Instant::now();
            self.discover_from(taken_at, &list_system_processes());
            if self.unresolved() > 0 || self.settled() {
                return;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize {
        self.handles
            .iter()
            .filter(|process| process.identity != self.root)
            .count()
    }

    pub(crate) fn discover_from(&mut self, taken_at: Instant, listing: &io::Result<SystemEntries>) {
        self.quiet.proven = false;
        match listing {
            Ok(entries) => {
                let known = self.handles.len() + self.unresolved.len();
                self.snapshot_failed = false;
                self.discover_in(entries);
                let found_more = self.handles.len() + self.unresolved.len() > known;
                self.quiet.listed(taken_at, found_more);
                let root = self.root;
                self.handles.retain(|process| {
                    process.identity == root
                        || process.seen_ended_at.is_none_or(|ended| ended > taken_at)
                        || entries
                            .iter()
                            .any(|entry| entry.pid == process.identity.pid)
                });
            }
            Err(_) => self.snapshot_failed = true,
        }
    }

    pub(crate) fn settled(&self) -> bool {
        self.quiet.proven
    }

    fn discover_in(&mut self, entries: &[WindowsProcessEntry]) {
        let identity_of = |entry: &WindowsProcessEntry| ProcessIdentity {
            pid: entry.pid,
            started_at: entry.started_at,
        };
        let mut parents: Vec<Lifetime> = self
            .handles
            .iter()
            .map(WindowsTerminationHandle::lifetime)
            .collect();
        parents.extend(
            self.unresolved
                .iter()
                .filter(|known| entries.iter().any(|entry| identity_of(entry) == **known))
                .map(ProcessIdentity::lifetime),
        );
        let mut next = 0;
        while next < parents.len() {
            let parent = parents[next];
            next += 1;
            for entry in entries.iter().filter(|entry| entry.is_child_of(parent)) {
                let identity = identity_of(entry);
                if self.handles.iter().any(|known| known.identity == identity)
                    || self.unresolved.contains(&identity)
                    || identity == self.root
                {
                    continue;
                }
                parents.push(identity.lifetime());
                match WindowsTerminationHandle::open(identity) {
                    Ok(process) => self.handles.push(process),
                    Err(_) if identity.verify() == ProcessVerdict::Gone => {}
                    Err(_) => self.unresolved.push(identity),
                }
            }
        }
    }

    pub(crate) fn unresolved(&mut self) -> usize {
        self.unresolved
            .retain(|identity| identity.verify() != ProcessVerdict::Gone);
        let mut running = self.unresolved.len();
        for process in &mut self.handles {
            if process.identity == self.root || process.seen_ended_at.is_some() {
                continue;
            }
            if process.exited() {
                process.seen_ended_at = Some(Instant::now());
            } else {
                running += 1;
            }
        }
        self.quiet.observe(running);
        running + usize::from(self.snapshot_failed)
    }

    pub(crate) fn terminate(
        &mut self,
        deadline: std::time::Instant,
    ) -> WindowsProcessTreeTerminationResult {
        use windows_sys::Win32::Foundation::{STATUS_CONTROL_C_EXIT, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
        const ENDED_BY_A_STOP: u32 = STATUS_CONTROL_C_EXIT.cast_unsigned();
        self.discover();
        let retry = std::mem::take(&mut self.unresolved);
        for identity in retry {
            if identity.verify() != ProcessVerdict::Gone {
                self.retain(identity);
            }
        }
        #[cfg(test)]
        if let Some(step) = self.before_termination.take() {
            step();
        }
        let mut result = WindowsProcessTreeTerminationResult::default();
        for process in self.handles.iter().rev() {
            result.targeted += 1;
            if process.exited() {
                result.already_exited += 1;
            } else if process.started_at() != process.identity.started_at {
                result.failures += 1;
            } else if unsafe { TerminateProcess(process.raw(), ENDED_BY_A_STOP) } != 0 {
                result.terminate_requested += 1;
            } else if !process.exited() {
                result.failures += 1;
            }
        }
        for process in &self.handles {
            if process.exited() {
                continue;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let timeout = windows_wait_timeout_ms(remaining).unwrap_or(0);
            if unsafe { WaitForSingleObject(process.raw(), timeout) } != WAIT_OBJECT_0 {
                result.timed_out += 1;
            }
        }
        result.failures += self.unresolved.len() + usize::from(self.snapshot_failed);
        result.deadline_exhausted = result.timed_out > 0 && std::time::Instant::now() >= deadline;
        result
    }
}

#[cfg(windows)]
pub fn terminate_windows_process_tree(
    root_pid: u32,
    deadline: std::time::Instant,
) -> WindowsProcessTreeTerminationResult {
    WindowsProcessTreeOwner::new(ProcessIdentity::capture(root_pid)).terminate(deadline)
}

#[cfg(target_os = "linux")]
const PROGRAM_CHANGE_PATIENCE: Duration = Duration::from_millis(100);

#[cfg(target_os = "linux")]
fn command_line(pid: u32) -> Option<Vec<u8>> {
    let read = || std::fs::read(format!("/proc/{pid}/cmdline")).ok();
    let runs_a_program = || std::fs::read_link(format!("/proc/{pid}/exe")).is_ok();
    let mut bytes = read()?;
    let give_up = Instant::now() + PROGRAM_CHANGE_PATIENCE;
    while bytes.is_empty() && runs_a_program() && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(1));
        bytes = read()?;
    }
    Some(bytes)
}

#[cfg(target_os = "linux")]
pub fn process_argv(pid: u32) -> Option<Vec<String>> {
    let bytes = command_line(pid)?;
    let argv = bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect::<Vec<_>>();
    (!argv.is_empty()).then_some(argv)
}

#[cfg(target_os = "linux")]
pub fn full_command(pid: u32) -> Option<String> {
    let started_at = paneflow_peer::process_start_time(pid)?;
    let argv = process_argv(pid)?;
    (paneflow_peer::process_start_time(pid) == Some(started_at))
        .then(|| quoted_command(&argv))
        .flatten()
}

#[cfg(not(target_os = "linux"))]
pub fn full_command(_: u32) -> Option<String> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn quoted_command(argv: &[String]) -> Option<String> {
    let quoted = |argument: &String| {
        if argument.contains(|c: char| c.is_whitespace() || c == '"') {
            format!("\"{}\"", argument.replace('"', "\\\""))
        } else {
            argument.clone()
        }
    };
    let arguments: Vec<String> = argv
        .iter()
        .filter(|argument| !argument.is_empty())
        .map(quoted)
        .collect();
    (!arguments.is_empty()).then(|| arguments.join(" "))
}

#[cfg(target_os = "macos")]
pub fn process_argv(pid: u32) -> Option<Vec<String>> {
    parse_procargs2(&paneflow_peer::kernel_process_arguments(pid)?)
}

#[cfg(any(target_os = "macos", test))]
fn parse_procargs2(buffer: &[u8]) -> Option<Vec<String>> {
    if buffer.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes(buffer[..4].try_into().ok()?);
    if argc < 1 {
        return None;
    }
    let rest = &buffer[4..];
    let executable_end = rest.iter().position(|byte| *byte == 0)?;
    let mut cursor = executable_end;
    while cursor < rest.len() && rest[cursor] == 0 {
        cursor += 1;
    }
    let mut argv = Vec::with_capacity((argc as usize).min(rest.len()));
    for _ in 0..argc {
        let suffix = rest.get(cursor..)?;
        let end = suffix.iter().position(|byte| *byte == 0)?;
        if end > 0 {
            argv.push(String::from_utf8_lossy(&suffix[..end]).into_owned());
        }
        cursor = cursor.checked_add(end + 1)?;
    }
    (!argv.is_empty()).then_some(argv)
}

#[cfg(windows)]
pub fn process_argv(pid: u32) -> Option<Vec<String>> {
    let command_line = command_line(pid)?;
    let argv = command_line_to_argv(&command_line);
    (!argv.is_empty()).then_some(argv)
}

#[cfg(windows)]
fn command_line(pid: u32) -> Option<String> {
    use std::mem;
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, UNICODE_STRING};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PEB, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_VM_READ, RTL_USER_PROCESS_PARAMETERS,
    };

    const MAX_COMMAND_LINE_BYTES: usize = 64 * 1024;

    if pid == 0 {
        return None;
    }

    unsafe fn read_remote<T: Copy>(handle: HANDLE, ptr: *const T) -> Option<T> {
        let mut value: T = unsafe { mem::zeroed() };
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                ptr.cast(),
                (&mut value as *mut T).cast(),
                mem::size_of::<T>(),
                &mut read,
            )
        };
        (ok != 0 && read == mem::size_of::<T>()).then_some(value)
    }

    unsafe fn read_unicode_string(handle: HANDLE, value: UNICODE_STRING) -> Option<String> {
        let len = value.Length as usize;
        if len == 0
            || len > MAX_COMMAND_LINE_BYTES
            || !len.is_multiple_of(2)
            || value.Buffer.is_null()
        {
            return None;
        }
        let mut bytes = vec![0u16; len / 2];
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                value.Buffer.cast(),
                bytes.as_mut_ptr().cast(),
                len,
                &mut read,
            )
        };
        (ok != 0 && read == len).then(|| String::from_utf16_lossy(&bytes))
    }

    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let result = (|| {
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
        let peb: PEB = unsafe { read_remote(handle, info.PebBaseAddress.cast())? };
        if peb.ProcessParameters.is_null() {
            return None;
        }
        let parameters: RTL_USER_PROCESS_PARAMETERS =
            unsafe { read_remote(handle, peb.ProcessParameters.cast())? };
        unsafe { read_unicode_string(handle, parameters.CommandLine) }
    })();
    unsafe { CloseHandle(handle) };
    result
}

#[cfg(windows)]
pub(crate) fn command_line_to_argv(command_line: &str) -> Vec<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    let mut wide: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut argc = 0i32;
    let argv = unsafe { CommandLineToArgvW(wide.as_mut_ptr(), &mut argc) };
    if argv.is_null() || argc <= 0 {
        return command_line
            .split_whitespace()
            .map(str::to_string)
            .collect();
    }
    let mut args = Vec::with_capacity(argc as usize);
    let slice = unsafe { std::slice::from_raw_parts(argv, argc as usize) };
    for &ptr in slice {
        if ptr.is_null() {
            continue;
        }
        let mut len = 0usize;
        unsafe {
            while *ptr.add(len) != 0 {
                len += 1;
            }
            args.push(String::from_utf16_lossy(std::slice::from_raw_parts(
                ptr, len,
            )));
        }
    }
    unsafe { LocalFree(argv.cast()) };
    args
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_exited_root_keeps_its_identity_and_group_until_it_is_reaped() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 0.2; exit 0"])
            .spawn()
            .expect("shell spawns");
        let pid = child.id();
        let started = process_start_time(pid);
        assert!(started.is_some(), "the live root has a start time");
        assert!(
            await_exit_unreaped(pid),
            "the exit is observed without reaping"
        );
        assert_eq!(
            process_start_time(pid),
            started,
            "the unreaped root still reports its start time"
        );
        assert!(child.wait().expect("reap").success());
        assert_eq!(process_start_time(pid), None, "the reaped root is gone");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_signals_check_kernel_pid_versions_without_a_task_control_port() {
        use std::os::unix::process::ExitStatusExt;

        assert_eq!(std::mem::size_of::<MacProcessUniqueInfo>(), 56);
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            let mut child = std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .unwrap();
            let actual = ProcessIdentity::capture(child.id());
            let stale = ProcessIdentity {
                started_at: actual.started_at.map(|time| time.wrapping_add(1)),
                ..actual
            };
            assert!(MacSignalTarget::acquire(stale).is_err());
            let target = MacSignalTarget::acquire(actual).unwrap();
            let mut stale_token = MacSignalTarget {
                audit_token: target.audit_token,
            };
            stale_token.audit_token[7] = stale_token.audit_token[7].wrapping_add(1);
            assert_eq!(
                stale_token.signal(signal).unwrap_err().raw_os_error(),
                Some(libc::ESRCH)
            );
            assert!(actual.is_provably_live());
            target.signal(signal).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            assert_eq!(status.signal(), Some(signal));
            assert_eq!(actual.verify(), ProcessVerdict::Gone);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_mismatched_identity_never_signals_the_process_behind_the_pid() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let actual = ProcessIdentity::capture(child.id());
        let stale = ProcessIdentity {
            started_at: actual.started_at.map(|time| time.wrapping_add(1)),
            ..actual
        };
        let mut owner = WindowsProcessTreeOwner::new(stale);
        let result = owner.terminate(std::time::Instant::now() + Duration::from_millis(20));
        assert_eq!(result.terminate_requested, 0);
        assert_eq!(
            owner.unresolved(),
            0,
            "a pid now owned by a process with another start time proves the recorded one is gone"
        );
        assert!(actual.is_provably_live());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn waiting_program() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd.exe");
            command.args(["/D", "/Q", "/C", "pause"]);
            command
        } else {
            std::process::Command::new("cat")
        };
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    fn listed_under(
        process: ProcessIdentity,
        parent_pid: u32,
    ) -> <SystemEntries as IntoIterator>::Item {
        #[cfg(unix)]
        return (process, parent_pid, 0);
        #[cfg(windows)]
        WindowsProcessEntry {
            pid: process.pid,
            parent_pid,
            started_at: process.started_at,
            session: 0,
            name: "wininit.exe".into(),
        }
    }

    #[test]
    fn a_stop_spares_a_foreign_process_that_names_a_pane_process_as_its_parent() {
        #[cfg(unix)]
        type Owner = UnixProcessTreeOwner;
        #[cfg(windows)]
        type Owner = WindowsProcessTreeOwner;
        let apart = || std::thread::sleep(std::time::Duration::from_millis(50));
        let mut older_than_the_shell = waiting_program();
        apart();
        let mut shell = waiting_program();
        apart();
        let mut older_than_the_program = waiting_program();
        let mut of_unknown_age = waiting_program();
        apart();
        let mut program = waiting_program();
        let identity = |child: &std::process::Child| ProcessIdentity::capture(child.id());
        let spared = [
            identity(&older_than_the_shell),
            identity(&older_than_the_program),
            identity(&of_unknown_age),
        ];
        let started = identity(&program);
        let ageless = ProcessIdentity {
            started_at: None,
            ..spared[2]
        };

        let mut owner = Owner::new(identity(&shell));
        owner.discover_from(
            Instant::now(),
            &Ok(vec![
                listed_under(started, shell.id()),
                listed_under(spared[0], shell.id()),
                listed_under(spared[1], program.id()),
                listed_under(ageless, shell.id()),
            ]),
        );
        let (tracked, unresolved) = (owner.tracked(), owner.unresolved());
        #[cfg(unix)]
        owner.signal(true);
        #[cfg(windows)]
        owner.terminate(Instant::now() + WINDOWS_PROCESS_TREE_TERMINATION_BUDGET);
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        let stopped = loop {
            let ended = program.try_wait().unwrap();
            if ended.is_some() || Instant::now() >= deadline {
                break ended.is_some_and(|status| !status.success());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let ended_by_themselves = [
            &mut older_than_the_shell,
            &mut older_than_the_program,
            &mut of_unknown_age,
        ]
        .map(|child| {
            drop(child.stdin.take());
            child.wait().unwrap().success()
        });
        for child in [&mut shell, &mut program] {
            let _ = child.kill();
            child.wait().unwrap();
        }

        assert_eq!(
            (tracked, unresolved),
            (1, 1),
            "only the shell's program counts"
        );
        assert_eq!(
            ended_by_themselves, [true; 3],
            "the stop never reaches a foreign process"
        );
        assert!(stopped, "the stop reaches the shell's program");
    }

    #[cfg(windows)]
    pub(crate) fn deny_every_access_to(process: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Security::{
            ACL, ACL_REVISION, DACL_SECURITY_INFORMATION, InitializeAcl,
            InitializeSecurityDescriptor, SECURITY_DESCRIPTOR, SetKernelObjectSecurity,
            SetSecurityDescriptorDacl,
        };
        let mut nobody: ACL = unsafe { std::mem::zeroed() };
        let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let denied = unsafe {
            InitializeAcl(&mut nobody, std::mem::size_of::<ACL>() as u32, ACL_REVISION) != 0
                && InitializeSecurityDescriptor((&raw mut descriptor).cast(), 1) != 0
                && SetSecurityDescriptorDacl((&raw mut descriptor).cast(), 1, &nobody, 0) != 0
                && SetKernelObjectSecurity(
                    process.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    (&raw mut descriptor).cast(),
                ) != 0
        };
        assert!(denied, "{}", io::Error::last_os_error());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_this_account_cannot_open_and_what_it_started_still_count_in_the_pane() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_program_this_account_cannot_open_and_what_it_started_still_count_in_the_pane,
        )
        .unwrap()
        {
            return;
        }
        use std::io::Write;
        use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        let mut program = std::process::Command::new("cmd.exe")
            .args([
                "/D",
                "/Q",
                "/C",
                "set /p go= & ping.exe -n 60 127.0.0.1 >NUL",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ends_with_the_test =
            paneflow_peer::PaneJob::contain_until_this_process_ends(program.id()).unwrap();
        let identity = ProcessIdentity::capture(program.id());
        program.stdin.take().unwrap().write_all(b"\r\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let grandchild = loop {
            let listed = windows_process_entries_named().unwrap();
            let found = listed.iter().find(|entry| {
                entry.is_child_of(identity.lifetime())
                    && entry.name.eq_ignore_ascii_case("ping.exe")
            });
            if let Some(entry) = found {
                break ProcessIdentity::capture(entry.pid);
            }
            assert!(Instant::now() < deadline, "the program never started ping");
            std::thread::sleep(Duration::from_millis(10));
        };
        deny_every_access_to(&program);
        let refused = WindowsTerminationHandle::open(identity)
            .err()
            .and_then(|error| error.raw_os_error());
        assert_eq!(refused, Some(ERROR_ACCESS_DENIED as i32));

        assert_eq!(identity.verify(), ProcessVerdict::Live);
        let mut owner = WindowsProcessTreeOwner::new(ProcessIdentity::capture(std::process::id()));
        owner.discover();
        assert!(owner.unresolved() > 0);
        assert!(owner.unresolved.contains(&identity), "the program counts");
        assert!(
            owner
                .handles
                .iter()
                .any(|process| process.identity == grandchild),
            "what the program started counts"
        );

        drop(ends_with_the_test);
        program.wait().unwrap();
        drop(program);
        let deadline = Instant::now() + Duration::from_secs(30);
        while owner.unresolved() > 0 {
            assert!(Instant::now() < deadline, "an ended program still counts");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_listing_gives_the_age_of_a_process_of_another_account() {
        let entries = unix_process_entries().unwrap();
        let first = entries.iter().find(|(process, _, _)| process.pid == 1);
        let (first, parent, _) = first.expect("the first process of the system is listed");
        assert_eq!(*parent, 0);
        assert!(first.started_at.is_some());
        assert_eq!(first.verify(), ProcessVerdict::Live);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_started_in_the_same_clock_tick_as_its_parent_is_found() {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        let mut shared_a_tick = false;
        while !shared_a_tick {
            assert!(Instant::now() < deadline, "no child shared a tick");
            let mut shell = std::process::Command::new("sh")
                .args(["-c", "sleep 60 & echo $!; wait"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut said = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(shell.stdout.take().unwrap()),
                &mut said,
            )
            .unwrap();
            let child = ProcessIdentity::capture(said.trim().parse().unwrap());
            let parent = ProcessIdentity::capture(shell.id());
            let children = crate::runtime_observer::process_children(shell.id());
            let mut owner = UnixProcessTreeOwner::new(parent);
            owner.discover();
            let tracked = owner.tracked();
            owner.signal(true);
            shell.wait().unwrap();
            assert_eq!(children, [child.pid]);
            assert_eq!(tracked, 1);
            shared_a_tick = child.started_at == parent.started_at;
        }
    }

    #[cfg(windows)]
    #[test]
    fn retained_descendant_handles_settle_after_the_root_has_exited() {
        let mut root = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut owner = WindowsProcessTreeOwner::new(ProcessIdentity::capture(root.id()));
        let descendant = ProcessIdentity::capture(child.id());
        owner.retain(descendant);
        root.kill().unwrap();
        root.wait().unwrap();
        assert_eq!(owner.unresolved(), 1);
        assert!(descendant.is_provably_live());
        owner.terminate(std::time::Instant::now() + Duration::from_secs(2));
        assert_eq!(owner.unresolved(), 0);
        assert!(!descendant.is_provably_live());
        child.wait().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_departed_descendant_whose_pid_is_recycled_is_resolved_without_signaling_the_newcomer() {
        let mut root = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut newcomer = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let newcomer_identity = ProcessIdentity::capture(newcomer.id());
        let departed = ProcessIdentity {
            pid: newcomer_identity.pid,
            started_at: newcomer_identity.started_at.map(|time| time - 1),
        };
        let mut owner = WindowsProcessTreeOwner::new(ProcessIdentity::capture(root.id()));
        owner.retain(departed);
        root.kill().unwrap();
        root.wait().unwrap();
        let result = owner.terminate(std::time::Instant::now() + Duration::from_secs(2));
        let unresolved = owner.unresolved();
        let newcomer_survived = newcomer_identity.is_provably_live();
        newcomer.kill().unwrap();
        newcomer.wait().unwrap();
        assert!(
            newcomer_survived,
            "the newcomer behind the recycled pid is never signaled"
        );
        assert_eq!(
            result.failures, 0,
            "a recycled identity is not a termination failure"
        );
        assert_eq!(
            unresolved, 0,
            "a pid now owned by a process with another start time proves the descendant is gone"
        );
    }

    #[test]
    fn a_listing_taken_before_the_last_known_program_ended_does_not_prove_the_session_empty() {
        #[cfg(unix)]
        type Owner = UnixProcessTreeOwner;
        #[cfg(windows)]
        type Owner = WindowsProcessTreeOwner;
        let mut owner = Owner::new(ProcessIdentity::capture(std::process::id()));
        let earlier = Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(owner.unresolved(), 0);
        owner.discover_from(earlier, &Ok(SystemEntries::new()));
        assert!(
            !owner.settled(),
            "a program could have started after this listing"
        );
        owner.discover_from(Instant::now(), &Ok(SystemEntries::new()));
        assert!(owner.settled());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_whose_parent_pid_was_reused_after_the_launcher_ended_is_not_counted() {
        let root = ProcessIdentity::capture(std::process::id());
        let mut launcher = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit"])
            .spawn()
            .unwrap();
        let mut owner = WindowsProcessTreeOwner::new(root);
        owner.retain(ProcessIdentity::capture(launcher.id()));
        launcher.wait().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let mut foreign = waiting_program();
        owner.unresolved();
        owner.discover_from(
            Instant::now(),
            &Ok(vec![WindowsProcessEntry {
                pid: foreign.id(),
                parent_pid: launcher.id(),
                started_at: process_start_time(foreign.id()),
                session: 1,
                name: "cmd.exe".into(),
            }]),
        );
        let counted = owner.unresolved();
        foreign.kill().unwrap();
        foreign.wait().unwrap();
        assert_eq!(counted, 0);
        assert!(owner.settled());
        assert_eq!(owner.tracked(), 0, "an ended launcher is not kept forever");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_shared_listing_marks_the_snapshot_failed_until_a_good_one_arrives() {
        let mut owner = UnixProcessTreeOwner::new(ProcessIdentity::capture(std::process::id()));
        owner.discover_from(
            Instant::now(),
            &Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "/proc is unreadable",
            )),
        );
        assert_eq!(owner.unresolved(), 1, "a failed listing stays unresolved");
        owner.discover_from(Instant::now(), &list_system_processes());
        let unresolved = owner.unresolved();
        assert_eq!(
            unresolved,
            owner.tracked(),
            "a good listing clears the failure"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_that_exits_while_its_stat_is_read_is_skipped_not_a_failed_listing() {
        assert!(vanished_while_listed(&io::Error::from_raw_os_error(
            libc::ESRCH
        )));
        assert!(vanished_while_listed(&io::Error::from(
            io::ErrorKind::NotFound
        )));
        assert!(!vanished_while_listed(&io::Error::from_raw_os_error(
            libc::EACCES
        )));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_departed_descendant_whose_pid_is_recycled_is_resolved_without_signaling_the_newcomer() {
        let mut root = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let root_identity = ProcessIdentity::capture(root.id());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut newcomer = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let newcomer_identity = ProcessIdentity::capture(newcomer.id());
        let departed = ProcessIdentity {
            pid: newcomer_identity.pid,
            started_at: newcomer_identity.started_at.map(|time| time - 1),
        };
        let mut owner = UnixProcessTreeOwner::new(root_identity);
        owner.discover_from(Instant::now(), &Ok(vec![(departed, root.id(), 0)]));
        assert_eq!(
            owner.tracked(),
            1,
            "the descendant is tracked while it lives"
        );
        root.kill().unwrap();
        root.wait().unwrap();
        owner.signal(true);
        let unresolved = owner.unresolved();
        let newcomer_survived = newcomer_identity.is_provably_live();
        newcomer.kill().unwrap();
        newcomer.wait().unwrap();
        assert!(
            newcomer_survived,
            "the newcomer behind the recycled pid is never signaled"
        );
        assert_eq!(
            unresolved, 0,
            "a pid now owned by a process with another start time proves the descendant is gone"
        );
    }

    #[test]
    fn the_current_process_proves_its_own_identity() {
        let identity = ProcessIdentity::capture(std::process::id());
        assert!(
            identity.started_at.is_some(),
            "the host needs kernel start-time identity on every shipping target"
        );
        assert!(identity.is_provably_live());
        let unknown = ProcessIdentity {
            pid: std::process::id(),
            started_at: None,
        };
        assert!(
            !unknown.is_provably_live(),
            "a pid without a start time never proves ownership"
        );
        let stale = ProcessIdentity {
            pid: std::process::id(),
            started_at: identity.started_at.map(|t| t.wrapping_add(1)),
        };
        assert_eq!(
            stale.verify(),
            ProcessVerdict::Gone,
            "another process behind the recorded pid proves the recorded one is gone"
        );
    }

    #[test]
    fn a_process_that_ended_is_gone_before_its_parent_collects_it() {
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ended = ProcessIdentity::capture(child.id());
        assert_eq!(ended.verify(), ProcessVerdict::Live);
        child.kill().unwrap();
        let give_up = Instant::now() + std::time::Duration::from_secs(60);
        while ended.verify() != ProcessVerdict::Gone && Instant::now() < give_up {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let verdict = ended.verify();
        child.wait().unwrap();
        assert_eq!(verdict, ProcessVerdict::Gone);
    }

    #[test]
    fn a_process_that_ends_between_two_reads_of_its_state_is_gone() {
        let ending = ProcessIdentity {
            pid: 4_242,
            started_at: Some(7),
        };
        assert_eq!(
            ending.judge(|_| Some(7), |_| None, |_| true),
            ProcessVerdict::Gone
        );
        assert_eq!(
            ending.judge(|_| Some(7), |_| None, |_| false),
            ProcessVerdict::Unverifiable,
            "a process that is still there but cannot be read proves nothing"
        );
    }

    #[test]
    fn a_command_keeps_its_arguments_apart() {
        let command = |argv: &[&str]| {
            let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
            quoted_command(&argv)
        };
        assert_eq!(
            command(&["/opt/my tools/node", "", "server.js"]).as_deref(),
            Some("\"/opt/my tools/node\" server.js")
        );
        assert_eq!(command(&[]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_full_command_of_a_running_program_has_its_arguments() {
        let mut program = std::process::Command::new("sleep")
            .arg("600")
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let command = loop {
            let command = full_command(program.id());
            let runs = command.as_deref().is_some_and(|c| c.ends_with("sleep 600"));
            if runs || std::time::Instant::now() >= deadline {
                break command;
            }
            std::thread::yield_now();
        };
        program.kill().unwrap();
        program.wait().unwrap();
        assert!(
            command.as_deref().is_some_and(|c| c.ends_with("sleep 600")),
            "{command:?}"
        );
    }

    #[test]
    fn parse_procargs2_extracts_argv_after_exec_path() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&2i32.to_ne_bytes());
        buf.extend_from_slice(b"/usr/local/bin/node\0\0\0\0");
        buf.extend_from_slice(b"node\0/repo/node_modules/.bin/vite\0");
        buf.extend_from_slice(b"PATH=/usr/bin\0");
        assert_eq!(
            parse_procargs2(&buf),
            Some(vec![
                "node".to_string(),
                "/repo/node_modules/.bin/vite".to_string()
            ])
        );
        let mut titled = 3i32.to_ne_bytes().to_vec();
        titled.extend_from_slice(b"/usr/local/bin/node\0npm run agent\0\0\0\0\0PATH=/usr/bin\0");
        assert_eq!(
            parse_procargs2(&titled),
            Some(vec!["npm run agent".to_string()])
        );
        assert_eq!(parse_procargs2(&[]), None);
        assert_eq!(parse_procargs2(&[1, 0, 0]), None);
        assert_eq!(parse_procargs2(&0i32.to_ne_bytes()), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_just_replaced_another_already_gives_its_arguments() {
        const ARGUMENTS: usize = 100_000;
        for _ in 0..200 {
            let mut program = std::process::Command::new("/bin/sh")
                .args(["-c", "read go", "sh"])
                .args(std::iter::repeat_n("a", ARGUMENTS))
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let started = loop {
                match process_argv(program.id()) {
                    Some(argv) if argv[0] != "/bin/sh" => {}
                    argv => break argv,
                }
            };
            drop(program.stdin.take());
            program.wait().unwrap();
            let argv = started.expect("a running program has arguments");
            assert_eq!(argv.len(), ARGUMENTS + 4);
        }
    }

    #[test]
    fn the_current_process_exposes_its_argv() {
        let argv = process_argv(std::process::id());
        if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            assert!(argv.is_some_and(|argv| !argv.is_empty()));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_command_line_argv_splits_quoted_node_frontend() {
        let args = command_line_to_argv(
            r#""C:\Program Files\nodejs\node.exe" "C:\repo\node_modules\.bin\vite" --host"#,
        );
        assert_eq!(
            args,
            vec![
                r"C:\Program Files\nodejs\node.exe".to_string(),
                r"C:\repo\node_modules\.bin\vite".to_string(),
                "--host".to_string(),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_wait_timeout_never_rounds_past_global_budget() {
        assert_eq!(windows_wait_timeout_ms(Duration::ZERO), None);
        assert_eq!(windows_wait_timeout_ms(Duration::from_micros(999)), None);
        assert_eq!(windows_wait_timeout_ms(Duration::from_millis(1)), Some(1));
        assert_eq!(
            windows_wait_timeout_ms(Duration::from_micros(1_999)),
            Some(1)
        );
        assert_eq!(
            windows_wait_timeout_ms(Duration::from_millis(u64::from(u32::MAX) + 1)),
            Some(u32::MAX - 1)
        );
    }
}
