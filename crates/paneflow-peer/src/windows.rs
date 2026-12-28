use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;

use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, FILETIME, HANDLE,
    LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, LookupAccountSidW, RevertToSelf, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_SUBSYSTEM_WINDOWS_CUI, ReadProcessMemory,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, OpenJobObjectW, QueryInformationJobObject,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, ImpersonateNamedPipeClient};
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_QUERY;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, OpenProcess, OpenProcessToken,
    OpenThreadToken, PEB, PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    PROCESS_VM_READ, QueryFullProcessImageNameW, WaitForSingleObject,
};

use crate::job_changes::JobChanges;
use crate::process_list::{WindowsProcessEntry, windows_processes};
use crate::{Account, Lifetime, Membership, PaneLeader, PeerIdentity, PeerRead, PeerSource};

const MAX_ANCESTORS: usize = 1024;

pub(crate) fn creation_time(process: HANDLE) -> Option<u64> {
    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    (ok != 0)
        .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

pub(crate) fn still_running(process: HANDLE) -> bool {
    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    ok != 0 && exit.dwHighDateTime == 0 && exit.dwLowDateTime == 0
}

fn image_path(process: HANDLE) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32 * 1024];
    let mut length = buffer.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
}

fn open_process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn token_user(token: HANDLE) -> Result<Vec<u64>, String> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(format!(
            "GetTokenInformation(TokenUser) failed: {}",
            io::Error::last_os_error()
        ));
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(format!(
            "GetTokenInformation(TokenUser) failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(buffer)
}

fn user_sid(token_user: &[u64]) -> *mut core::ffi::c_void {
    unsafe { (*token_user.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}

fn client_token_user(pipe: HANDLE) -> Result<Vec<u64>, String> {
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(format!(
            "ImpersonateNamedPipeClient failed: {}",
            io::Error::last_os_error()
        ));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    let open_error = io::Error::last_os_error();
    if unsafe { RevertToSelf() } == 0 {
        if !token.is_null() {
            unsafe { CloseHandle(token) };
        }
        return Err(format!(
            "RevertToSelf failed after impersonating the client: {}",
            io::Error::last_os_error()
        ));
    }
    if opened == 0 {
        return Err(format!("OpenThreadToken failed: {open_error}"));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    token_user(token.as_raw_handle())
}

fn server_token_user() -> Result<Vec<u64>, String> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(format!(
            "OpenProcessToken failed: {}",
            io::Error::last_os_error()
        ));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    token_user(token.as_raw_handle())
}

fn same_user(client: &[u64], server: &[u64]) -> Result<(), String> {
    if unsafe { EqualSid(user_sid(client), user_sid(server)) } == 0 {
        return Err("the client's token belongs to another user than the server".into());
    }
    Ok(())
}

fn same_user_as_server(pipe: HANDLE) -> Result<Account, String> {
    let client = client_token_user(pipe)?;
    same_user(&client, &server_token_user()?)?;
    Ok(account_of(&client))
}

fn account_of(token_user: &[u64]) -> Account {
    let mut text: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user_sid(token_user), &mut text) } == 0 {
        return Account::default();
    }
    let sid = unsafe {
        let length = (0..).take_while(|at| *text.add(*at) != 0).count();
        let sid = String::from_utf16(std::slice::from_raw_parts(text, length)).ok();
        LocalFree(text.cast());
        sid
    };
    Account {
        sid,
        ..Account::default()
    }
}

pub(crate) fn own_account_name() -> Option<String> {
    let own = server_token_user().ok()?;
    let mut name = [0u16; 257];
    let mut domain = [0u16; 257];
    let (mut name_length, mut domain_length) = (name.len() as u32, domain.len() as u32);
    let mut usage = 0;
    let found = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            user_sid(&own),
            name.as_mut_ptr(),
            &mut name_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut usage,
        )
    };
    if found == 0 {
        return account_of(&own).sid;
    }
    let name = String::from_utf16_lossy(&name[..name_length as usize]);
    let domain = String::from_utf16_lossy(&domain[..domain_length as usize]);
    Some(if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    })
}

fn process_token_user(pid: u32) -> Result<Vec<u64>, String> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        .map_err(|error| format!("OpenProcess failed: {error}"))?;
    if !still_running(process.as_raw_handle()) {
        return Err(format!("process {pid} has exited"));
    }
    opened_process_token_user(process.as_handle())
}

fn opened_process_token_user(process: BorrowedHandle<'_>) -> Result<Vec<u64>, String> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(format!(
            "OpenProcessToken failed: {}",
            io::Error::last_os_error()
        ));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    token_user(token.as_raw_handle())
}

pub fn process_runs_as_this_user(pid: u32) -> bool {
    match (process_token_user(pid), server_token_user()) {
        (Ok(process), Ok(own)) => same_user(&process, &own).is_ok(),
        _ => false,
    }
}

pub(crate) fn read(pipe: BorrowedHandle<'_>) -> PeerRead {
    let raw = pipe.as_raw_handle();
    let mut pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(raw, &mut pid) } == 0 {
        return PeerRead::unverified(format!(
            "GetNamedPipeClientProcessId failed: {}",
            io::Error::last_os_error()
        ));
    }
    identify(raw, pid)
}

fn identify(pipe: HANDLE, pid: u32) -> PeerRead {
    let process = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Ok(process) => process,
        Err(error) => return PeerRead::unverified(format!("OpenProcess({pid}) failed: {error}")),
    };
    let Some(started) = creation_time(process.as_raw_handle()) else {
        return PeerRead::unverified(format!(
            "GetProcessTimes({pid}) failed: {}",
            io::Error::last_os_error()
        ));
    };
    let account = match same_user_as_server(pipe) {
        Ok(account) => account,
        Err(reason) => return PeerRead::unverified(reason),
    };
    PeerRead::Identified(PeerIdentity {
        pid,
        started_at: started,
        executable: image_path(process.as_raw_handle()),
        source: PeerSource::PipeClient,
        account,
        _anchor: Some(process),
    })
}

pub(crate) fn identify_socket_owner(pid: u32, socket_created_at: u64) -> PeerRead {
    let process = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Ok(process) => process,
        Err(error) => return PeerRead::unverified(format!("OpenProcess({pid}) failed: {error}")),
    };
    let Some(started) = creation_time(process.as_raw_handle()) else {
        return PeerRead::unverified(format!(
            "GetProcessTimes({pid}) failed: {}",
            io::Error::last_os_error()
        ));
    };
    if started > socket_created_at || !still_running(process.as_raw_handle()) {
        return PeerRead::unverified(format!(
            "the process {pid} that opened the TCP socket has exited"
        ));
    }
    let same_user = opened_process_token_user(process.as_handle()).and_then(|client| {
        same_user(&client, &server_token_user()?)?;
        Ok(account_of(&client))
    });
    let account = match same_user {
        Ok(account) => account,
        Err(reason) => return PeerRead::unverified(reason),
    };
    PeerRead::Identified(PeerIdentity {
        pid,
        started_at: started,
        executable: image_path(process.as_raw_handle()),
        source: PeerSource::TcpSocket,
        account,
        _anchor: Some(process),
    })
}

pub fn pane_job_name(session: &str, generation: u64) -> String {
    format!("Local\\paneflow-pane-{session}-{generation}")
}

pub fn server_job_name(pid: u32, started_at: u64) -> String {
    format!("Local\\paneflow-server-{pid}-{started_at}")
}

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn limit(job: &OwnedHandle, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = flags;
    let limited = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if limited == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn wait_until_started(pid: u32) -> io::Result<()> {
    const CHECK_EVERY: std::time::Duration = std::time::Duration::from_millis(1);
    let process = open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ | PROCESS_SYNCHRONIZE,
    )?;
    let environment = environment_block(&process)?;
    while !is_initialized(&process, environment)? {
        if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
            break;
        }
        std::thread::sleep(CHECK_EVERY);
    }
    Ok(())
}

pub fn has_started(pid: u32) -> io::Result<bool> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)?;
    is_initialized(&process, environment_block(&process)?)
}

pub fn console_host(process: BorrowedHandle<'_>) -> io::Result<Option<u32>> {
    const PROCESS_CONSOLE_HOST_PROCESS: i32 = 49;
    const NAMES_A_HOST: usize = 0b1;
    const FLAGS: usize = 0b11;
    let mut host = 0_usize;
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            PROCESS_CONSOLE_HOST_PROCESS,
            (&raw mut host).cast(),
            std::mem::size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!(
            "NtQueryInformationProcess failed: {status:#x}"
        )));
    }
    if host & NAMES_A_HOST == 0 {
        return Ok(None);
    }
    Ok(u32::try_from(host & !FLAGS).ok().filter(|host| *host != 0))
}

pub fn uses_a_console(pid: u32) -> io::Result<bool> {
    const SUBSYSTEM_AT: usize = 0x128;
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)?;
    let subsystem: u32 = read_remote(
        &process,
        environment_block(&process)?
            .cast::<u8>()
            .wrapping_add(SUBSYSTEM_AT),
    )?;
    Ok(subsystem == u32::from(IMAGE_SUBSYSTEM_WINDOWS_CUI))
}

fn environment_block(process: &OwnedHandle) -> io::Result<*const PEB> {
    let mut info: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessBasicInformation,
            (&raw mut info).cast(),
            std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 || info.PebBaseAddress.is_null() {
        return Err(io::Error::other(format!(
            "NtQueryInformationProcess failed: {status:#x}"
        )));
    }
    Ok(info.PebBaseAddress)
}

fn is_initialized(process: &OwnedHandle, environment: *const PEB) -> io::Result<bool> {
    const CROSS_PROCESS_FLAGS_AT: usize = 0x50;
    const PROCESS_INITIALIZING: u32 = 2;
    let loader: usize = read_remote(
        process,
        environment
            .cast::<u8>()
            .wrapping_add(std::mem::offset_of!(PEB, Ldr)),
    )?;
    let flags: u32 = read_remote(
        process,
        environment
            .cast::<u8>()
            .wrapping_add(CROSS_PROCESS_FLAGS_AT),
    )?;
    Ok(loader != 0 && flags & PROCESS_INITIALIZING == 0)
}

fn read_remote<T: Copy + Default>(process: &OwnedHandle, address: *const u8) -> io::Result<T> {
    let mut value = T::default();
    let mut read = 0;
    let size = std::mem::size_of::<T>();
    let done = unsafe {
        ReadProcessMemory(
            process.as_raw_handle(),
            address.cast(),
            (&raw mut value).cast(),
            size,
            &mut read,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    if read != size {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(value)
}

#[derive(Debug)]
pub struct PaneJob {
    job: OwnedHandle,
    changes: Result<JobChanges, String>,
}

impl PaneJob {
    pub fn contain(pid: u32, name: Option<&str>) -> io::Result<Self> {
        let job = Self::empty(name, 0)?;
        job.adopt(pid)?;
        Ok(job)
    }

    pub fn contain_until_this_process_ends(pid: u32) -> io::Result<Self> {
        let job = Self::that_ends_its_programs(None)?;
        job.adopt(pid)?;
        Ok(job)
    }

    pub fn that_follows_its_programs(name: &str) -> io::Result<Self> {
        Self::empty(Some(name), 0)
    }

    fn inherited(job: OwnedHandle) -> Self {
        Self {
            job,
            changes: Err("only the handle that created the job counts its changes".into()),
        }
    }

    pub fn that_ends_its_programs(name: Option<&str>) -> io::Result<Self> {
        Self::empty(name, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    pub fn adopt(&self, pid: u32) -> io::Result<()> {
        let process = open_process(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
        if unsafe { AssignProcessToJobObject(self.job.as_raw_handle(), process.as_raw_handle()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn ends_its_programs(&self) -> io::Result<bool> {
        Ok(self.limits()? & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0)
    }

    fn limits(&self) -> io::Result<JOB_OBJECT_LIMIT> {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let queried = unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if queried == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(limits.BasicLimitInformation.LimitFlags)
    }

    pub fn let_programs_outlive_this_process(&self) -> io::Result<()> {
        limit(&self.job, 0)
    }

    fn empty(name: Option<&str>, limits: JOB_OBJECT_LIMIT) -> io::Result<Self> {
        let name = name.map(wide_nul);
        let name_ptr = name.as_ref().map_or(std::ptr::null(), |name| name.as_ptr());
        let job = unsafe { CreateJobObjectW(std::ptr::null(), name_ptr) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        limit(&job, limits)?;
        let changes = JobChanges::of_empty_job(job.as_handle()).map_err(|error| error.to_string());
        Ok(Self { job, changes })
    }

    pub fn open(name: &str) -> io::Result<Option<Self>> {
        let name = wide_nul(name);
        let job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
        if job.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                return Ok(None);
            }
            return Err(error);
        }
        Ok(Some(Self::inherited(unsafe {
            OwnedHandle::from_raw_handle(job)
        })))
    }

    pub fn process_changes(&self) -> Result<u64, &str> {
        self.changes.as_ref().map_err(String::as_str)?.count()
    }

    pub fn process_counts(&self) -> io::Result<(u32, u32)> {
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let queried = unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if queried == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((accounting.TotalProcesses, accounting.ActiveProcesses))
    }

    pub(crate) fn process_ids(&self) -> io::Result<Vec<u32>> {
        const IDS_AT: usize = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        const WORD: usize = std::mem::size_of::<usize>();
        let mut room = 64usize;
        loop {
            let mut buffer = vec![0usize; IDS_AT.div_ceil(WORD) + room];
            let queried = unsafe {
                QueryInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * WORD) as u32,
                    std::ptr::null_mut(),
                )
            };
            let error = io::Error::last_os_error();
            if queried == 0 && error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
            let header = buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let (assigned, listed) = unsafe {
                (
                    (*header).NumberOfAssignedProcesses as usize,
                    (*header).NumberOfProcessIdsInList as usize,
                )
            };
            if queried != 0 && listed >= assigned {
                return Ok(buffer[IDS_AT / WORD..]
                    .iter()
                    .take(listed)
                    .filter_map(|pid| u32::try_from(*pid).ok())
                    .collect());
            }
            room = assigned.max(room).saturating_mul(2);
        }
    }

    pub fn has_program(&self, process: BorrowedHandle<'_>) -> io::Result<bool> {
        self.holds(process.as_raw_handle())
    }

    pub(crate) fn holds(&self, process: HANDLE) -> io::Result<bool> {
        let mut member = 0;
        if unsafe { IsProcessInJob(process, self.job.as_raw_handle(), &mut member) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(member != 0)
    }
}

impl AsHandle for PaneJob {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.job.as_handle()
    }
}

#[cfg(test)]
fn in_any_job(process: HANDLE) -> io::Result<bool> {
    let mut member = 0;
    if unsafe { IsProcessInJob(process, std::ptr::null_mut(), &mut member) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(member != 0)
}

pub(crate) fn open_for_reading(pid: u32) -> io::Result<OwnedHandle> {
    open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
}

struct Parents(HashMap<u32, WindowsProcessEntry>);

enum Parent {
    Of(u32, u64),
    Missing,
    None,
    Unreadable(u32),
    Reused(u32),
}

impl Parents {
    fn read() -> io::Result<Self> {
        Ok(Self(
            windows_processes()?
                .into_iter()
                .map(|entry| (entry.pid, entry))
                .collect(),
        ))
    }

    fn of(&self, pid: u32, started_at: u64) -> Parent {
        let Some(entry) = self
            .0
            .get(&pid)
            .filter(|entry| entry.started_at == Some(started_at))
        else {
            return Parent::Missing;
        };
        let parent = entry.parent_pid;
        if parent == 0 || parent == pid {
            return Parent::None;
        }
        let parent_started = self
            .0
            .get(&parent)
            .and_then(|parent| parent.started_at)
            .or_else(|| crate::process_start_time(parent));
        match parent_started {
            None => Parent::Unreadable(parent),
            Some(started) if entry.is_child_of(Lifetime::running(parent, parent_started)) => {
                Parent::Of(parent, started)
            }
            Some(_) => Parent::Reused(parent),
        }
    }
}

pub(crate) fn parent_process() -> Option<(u32, u64)> {
    let me = std::process::id();
    let started = crate::process_start_time(me)?;
    match Parents::read().ok()?.of(me, started) {
        Parent::Of(parent, started) => Some((parent, started)),
        _ => None,
    }
}

fn leader_at(leaders: &[PaneLeader], pid: u32, started_at: u64) -> Option<&PaneLeader> {
    leaders
        .iter()
        .find(|leader| leader.pid == pid && leader.started_at == started_at)
}

pub(crate) fn classify(pid: u32, started_at: u64, leaders: &[PaneLeader]) -> Membership {
    let process = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(process) => process,
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Membership::Stale;
        }
        Err(error) => {
            return Membership::Unverified {
                reason: format!("OpenProcess({pid}) failed: {error}"),
            };
        }
    };
    if creation_time(process.as_raw_handle()) != Some(started_at) {
        return Membership::Stale;
    }
    for leader in leaders {
        let Some(job) = leader.job.as_deref() else {
            continue;
        };
        match job.holds(process.as_raw_handle()) {
            Ok(true) => return Membership::pane(leader),
            Ok(false) => {}
            Err(error) => {
                return Membership::Unverified {
                    reason: format!("IsProcessInJob({pid}) failed: {error}"),
                };
            }
        }
    }
    if leaders.is_empty() {
        return Membership::NotInPane;
    }
    let parents = match Parents::read() {
        Ok(parents) => parents,
        Err(error) => {
            return Membership::Unverified {
                reason: format!("the process snapshot failed: {error}"),
            };
        }
    };
    let mut current = (pid, started_at);
    for _ in 0..MAX_ANCESTORS {
        if let Some(leader) = leader_at(leaders, current.0, current.1) {
            return Membership::pane(leader);
        }
        match parents.of(current.0, current.1) {
            Parent::Of(parent, started) => current = (parent, started),
            _ => return Membership::NotInPane,
        }
    }
    Membership::Unverified {
        reason: format!("the parent chain of {pid} is longer than {MAX_ANCESTORS} processes"),
    }
}

pub(crate) fn lineage(pid: u32, started_at: u64, leader: crate::LeaderStamp) -> crate::Lineage {
    use crate::{Ancestor, Lineage};
    let describe = |pid: u32| {
        let executable = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .ok()
            .and_then(|process| image_path(process.as_raw_handle()));
        let name = executable
            .as_deref()
            .and_then(std::path::Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        (name, executable)
    };
    if crate::process_start_time(pid) != Some(started_at) {
        return Lineage::broken(format!(
            "process {pid} ended and its id was reused before its parents were read"
        ));
    }
    let parents = match Parents::read() {
        Ok(parents) => parents,
        Err(error) => return Lineage::broken(format!("the process snapshot failed: {error}")),
    };
    let mut current = (pid, started_at);
    let mut chain = Vec::new();
    for _ in 0..MAX_ANCESTORS {
        let (name, executable) = describe(current.0);
        chain.push(Ancestor {
            pid: current.0,
            started_at: current.1,
            name,
            executable,
        });
        if current.0 == leader.pid {
            if current.1 == leader.started_at {
                return Lineage::ToLeader(chain);
            }
            return Lineage::broken(format!(
                "the pane's shell {} ended and its id was reused",
                leader.pid
            ));
        }
        match parents.of(current.0, current.1) {
            Parent::Of(parent, started) => current = (parent, started),
            Parent::Missing => {
                return Lineage::broken(format!(
                    "process {} is missing from the process snapshot",
                    current.0
                ));
            }
            Parent::None => {
                return Lineage::broken(format!(
                    "the parents of process {pid} end at {} without the pane's shell {}",
                    current.0, leader.pid
                ));
            }
            Parent::Reused(parent) => {
                return Lineage::broken(format!(
                    "the parent {parent} of process {} started after it, so its id was reused",
                    current.0
                ));
            }
            Parent::Unreadable(parent) => {
                return Lineage::broken(format!(
                    "cannot read the parent {parent} of process {}",
                    current.0
                ));
            }
        }
    }
    Lineage::broken(format!(
        "the parents of process {pid} are more than {MAX_ANCESTORS} processes deep"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, SECURITY_MAX_SID_SIZE, WinLocalSystemSid,
    };
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
        STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    };

    static NEXT_PIPE: AtomicU32 = AtomicU32::new(0);

    struct Pipe {
        server: std::fs::File,
        _client: std::fs::File,
    }

    fn connected_pipe() -> Pipe {
        let name = format!(
            r"\\.\pipe\paneflow-peer-test-{}-{}",
            std::process::id(),
            NEXT_PIPE.fetch_add(1, Ordering::Relaxed)
        );
        let wide: Vec<u16> = std::ffi::OsStr::new(&name)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let server = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(
            server,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        let mut server = std::fs::File::from(unsafe { OwnedHandle::from_raw_handle(server) });
        let mut client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        if unsafe { ConnectNamedPipe(server.as_raw_handle(), std::ptr::null_mut()) } == 0 {
            let error = io::Error::last_os_error();
            assert_eq!(
                error.raw_os_error(),
                Some(ERROR_PIPE_CONNECTED as i32),
                "{error}"
            );
        }
        client.write_all(b"x").unwrap();
        let mut byte = [0u8; 1];
        server.read_exact(&mut byte).unwrap();
        Pipe {
            server,
            _client: client,
        }
    }

    #[test]
    fn a_pipe_client_is_read_with_its_pid_creation_time_and_executable() {
        let pipe = connected_pipe();
        let PeerRead::Identified(identity) = read(pipe.server.as_handle()) else {
            panic!("this process is identified");
        };
        assert_eq!(identity.source(), PeerSource::PipeClient);
        assert_eq!(identity.pid(), std::process::id());
        assert_eq!(
            Some(identity.started_at()),
            crate::process_start_time(std::process::id())
        );
        assert!(identity._anchor.is_some());
        assert_eq!(
            identity.executable().unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn a_client_whose_process_cannot_be_opened_is_unverified_with_the_os_error() {
        let pipe = connected_pipe();
        let read = identify(pipe.server.as_raw_handle(), u32::MAX - 3);
        assert!(
            matches!(&read, PeerRead::Unverified { reason } if reason.starts_with("OpenProcess(")),
            "{read:?}"
        );
    }

    fn token_user_naming(sid: &mut [u8]) -> Vec<u64> {
        let mut buffer = vec![0u64; std::mem::size_of::<TOKEN_USER>().div_ceil(8)];
        unsafe {
            (*buffer.as_mut_ptr().cast::<TOKEN_USER>()).User.Sid = sid.as_mut_ptr().cast();
        }
        buffer
    }

    #[test]
    fn a_client_token_of_another_user_is_refused_and_the_same_user_accepted() {
        let server = server_token_user().unwrap();
        let mut system = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = SECURITY_MAX_SID_SIZE;
        let created = unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                std::ptr::null_mut(),
                system.as_mut_ptr().cast(),
                &mut size,
            )
        };
        assert_ne!(created, 0, "{}", io::Error::last_os_error());
        let other = token_user_naming(&mut system);
        assert!(same_user(&other, &server).is_err());
        assert_eq!(same_user(&server, &server), Ok(()));
    }

    fn pid_named(image: &str) -> Option<u32> {
        windows_processes()
            .ok()?
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(image))
            .map(|entry| entry.pid)
    }

    #[test]
    fn the_listing_gives_the_start_time_the_process_itself_reports_and_the_ones_it_hides() {
        let mut compared = 0;
        for entry in windows_processes().unwrap() {
            let Ok(process) = open_process(entry.pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
                continue;
            };
            if still_running(process.as_raw_handle())
                && let started_at @ Some(_) = creation_time(process.as_raw_handle())
                && started_at <= crate::process_start_time(std::process::id())
            {
                assert_eq!(entry.started_at, started_at, "{entry:?}");
                compared += 1;
            }
        }
        assert!(compared > 1);
        let services = pid_named("services.exe").expect("services.exe runs on every Windows");
        assert!(open_process(services, PROCESS_TERMINATE).is_err());
        assert!(crate::process_start_time(services).is_some());
        assert_eq!(crate::process_start_time(0), None);
    }

    #[test]
    fn a_process_of_this_user_runs_as_this_user() {
        assert!(process_runs_as_this_user(std::process::id()));
        let child = sleeper();
        assert!(process_runs_as_this_user(child.0.id()));
    }

    #[test]
    fn a_local_system_process_never_runs_as_this_user() {
        let winlogon = pid_named("winlogon.exe").expect("winlogon.exe runs in every session");
        assert!(!process_runs_as_this_user(winlogon));
        let services = pid_named("services.exe").expect("services.exe runs on every Windows");
        assert!(!process_runs_as_this_user(services));
    }

    #[test]
    fn a_process_whose_token_cannot_be_opened_never_runs_as_this_user() {
        let system_process = 4;
        assert!(process_token_user(system_process).is_err());
        assert!(!process_runs_as_this_user(system_process));
    }

    #[test]
    fn a_process_that_exited_while_a_handle_keeps_it_never_runs_as_this_user() {
        let mut child = sleeper();
        let pid = child.0.id();
        let kept = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        drop(child);
        assert!(!still_running(kept.as_raw_handle()));
        assert!(!process_runs_as_this_user(pid));
        drop(kept);
    }

    struct Sleeper(Child);

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn sleeper() -> Sleeper {
        Sleeper(
            Command::new("ping.exe")
                .args(["-n", "60", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    fn leader(pid: u32, started_at: u64, job: Option<Arc<PaneJob>>) -> PaneLeader {
        PaneLeader {
            session: "pane-session".into(),
            workspace: Some("workspace-7".into()),
            pid,
            started_at,
            process_session: None,
            job,
        }
    }

    fn pane() -> Membership {
        Membership::Pane {
            session: "pane-session".into(),
            workspace: Some("workspace-7".into()),
        }
    }

    #[test]
    fn a_contained_pane_process_is_in_its_job_and_the_job_forbids_breakaway() {
        let child = sleeper();
        let pid = child.0.id();
        let started = crate::process_start_time(pid).unwrap();
        let job = PaneJob::contain(pid, None).unwrap();
        assert_eq!(
            job.limits().unwrap()
                & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK),
            0
        );
        let job = Arc::new(job);
        assert_eq!(
            classify(pid, started, &[leader(0, 0, Some(Arc::clone(&job)))]),
            pane()
        );
        let me = std::process::id();
        let mine = crate::process_start_time(me).unwrap();
        assert_eq!(
            classify(me, mine, &[leader(pid, started, Some(job))]),
            Membership::NotInPane
        );
    }

    #[test]
    fn a_pane_job_counts_the_processes_it_ever_held_and_those_still_running() {
        let mut child = sleeper();
        let job = PaneJob::contain(child.0.id(), None).unwrap();
        assert_eq!(job.process_counts().unwrap(), (1, 1));

        child.0.kill().unwrap();
        child.0.wait().unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut counts = job.process_counts().unwrap();
        while counts != (1, 0) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            counts = job.process_counts().unwrap();
        }
        assert_eq!(counts, (1, 0), "the job releases its exited process");
    }

    #[test]
    fn a_program_ends_with_its_job_only_while_it_has_not_started() {
        let suspended = |program: &str| {
            Sleeper(
                Command::new(program)
                    .creation_flags(CREATE_SUSPENDED)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let mut never_ran = suspended("cmd.exe");
        let pid = never_ran.0.id();
        let process =
            open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ).unwrap();
        let environment = environment_block(&process).unwrap();
        assert!(!is_initialized(&process, environment).unwrap());
        assert!(!has_started(pid).unwrap());
        assert!(uses_a_console(pid).unwrap());
        assert_eq!(console_host(never_ran.0.as_handle()).unwrap(), None);
        drop(PaneJob::contain_until_this_process_ends(pid).unwrap());
        never_ran.0.wait().unwrap();

        let windowed = suspended("wscript.exe");
        assert!(!uses_a_console(windowed.0.id()).unwrap());
        assert_eq!(console_host(windowed.0.as_handle()).unwrap(), None);
        drop(windowed);

        let mut running = sleeper();
        let job = PaneJob::contain_until_this_process_ends(running.0.id()).unwrap();
        assert_eq!(job.limits().unwrap(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
        wait_until_started(running.0.id()).unwrap();
        assert!(has_started(running.0.id()).unwrap());
        job.let_programs_outlive_this_process().unwrap();
        assert_eq!(job.limits().unwrap(), 0);
        assert!(running.0.try_wait().unwrap().is_none());
    }

    #[test]
    fn a_job_ends_its_programs_with_its_last_handle_only_until_it_lets_them_go() {
        let mut ended = sleeper();
        drop(PaneJob::contain_until_this_process_ends(ended.0.id()).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while ended.0.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "the program goes on");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let mut freed = sleeper();
        let job = PaneJob::contain_until_this_process_ends(freed.0.id()).unwrap();
        job.let_programs_outlive_this_process().unwrap();
        drop(job);
        let mut ordinary = sleeper();
        drop(PaneJob::contain(ordinary.0.id(), None).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(500));
        for kept in [&mut freed, &mut ordinary] {
            assert!(kept.0.try_wait().unwrap().is_none());
        }
    }

    #[test]
    fn a_program_started_in_a_job_nested_in_the_pane_job_is_counted_as_a_change() {
        let mut shell = Sleeper(
            Command::new("cmd.exe")
                .args(["/D", "/C", "set /p go= & ping.exe -n 2 127.0.0.1 >NUL"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pane = PaneJob::contain(shell.0.id(), None).unwrap();
        let nested = PaneJob::contain(shell.0.id(), None).unwrap();
        let changed_from = |before: u64| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let now = pane.process_changes().expect("the pane job is watched");
                if now != before {
                    return now;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the pane job never reported a change after {before}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let contained = changed_from(0);
        assert_eq!(pane.process_counts().unwrap(), (1, 1));

        shell.0.stdin.take().unwrap().write_all(b"\r\n").unwrap();
        changed_from(contained);

        assert_eq!(nested.process_counts().unwrap().0, 2);
        shell.0.wait().unwrap();
    }

    #[test]
    fn a_process_that_cannot_be_opened_is_not_contained() {
        assert!(PaneJob::contain(u32::MAX - 3, None).is_err());
    }

    #[test]
    fn a_named_pane_job_opens_by_name_from_another_handle_and_holds_only_its_pane() {
        let child = sleeper();
        let pid = child.0.id();
        let started = crate::process_start_time(pid).unwrap();
        let name = pane_job_name(&format!("peer-test-{}-{pid}", std::process::id()), 1);
        assert!(
            PaneJob::open(&name).unwrap().is_none(),
            "no job before the pane"
        );
        let owner = PaneJob::contain(pid, Some(&name)).unwrap();
        let opened = Arc::new(PaneJob::open(&name).unwrap().expect("the named job opens"));
        assert_eq!(
            classify(pid, started, &[leader(0, 0, Some(Arc::clone(&opened)))]),
            pane()
        );
        let me = std::process::id();
        let mine = crate::process_start_time(me).unwrap();
        assert_eq!(
            classify(me, mine, &[leader(pid, started, Some(opened))]),
            Membership::NotInPane
        );
        drop(owner);
    }

    #[test]
    fn a_pane_job_created_again_under_its_name_holds_the_new_leader_too() {
        let first = sleeper();
        let second = sleeper();
        let name = pane_job_name(&format!("peer-test-again-{}", std::process::id()), 1);
        let _held = PaneJob::contain(first.0.id(), Some(&name)).unwrap();
        let again = PaneJob::contain(second.0.id(), Some(&name)).unwrap();
        let started = crate::process_start_time(second.0.id()).unwrap();
        assert_eq!(
            classify(
                second.0.id(),
                started,
                &[leader(0, 0, Some(Arc::new(again)))]
            ),
            pane()
        );
    }

    #[test]
    fn a_pane_whose_job_assignment_failed_is_found_through_the_parent_chain() {
        let child = sleeper();
        let pid = child.0.id();
        let started = crate::process_start_time(pid).unwrap();
        let me = std::process::id();
        let mine = crate::process_start_time(me).unwrap();
        assert_eq!(classify(pid, started, &[leader(me, mine, None)]), pane());
        assert_eq!(
            classify(me, mine, &[leader(pid, started, None)]),
            Membership::NotInPane
        );
    }

    struct Terminated(OwnedHandle);

    impl Drop for Terminated {
        fn drop(&mut self) {
            unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
        }
    }

    fn outside_every_job() -> (u32, Terminated) {
        let output = Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = 'ping.exe -n 60 127.0.0.1' }).ProcessId",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("WMI created no process: {output:?}"));
        let process = open_process(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION
                | PROCESS_SET_QUOTA
                | PROCESS_TERMINATE
                | PROCESS_CREATE_PROCESS,
        )
        .unwrap();
        assert!(!in_any_job(process.as_raw_handle()).unwrap());
        (pid, Terminated(process))
    }

    fn job_allowing_breakaway(process: &Terminated) -> PaneJob {
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let limited = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        assert_ne!(limited, 0, "{}", io::Error::last_os_error());
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.0.as_raw_handle()) };
        assert_ne!(assigned, 0, "{}", io::Error::last_os_error());
        PaneJob {
            job,
            changes: Err("no port".into()),
        }
    }

    fn broken_away_child_of(parent: &Terminated) -> (u32, Terminated) {
        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let mut list = vec![0u8; size];
        let attributes: LPPROC_THREAD_ATTRIBUTE_LIST = list.as_mut_ptr().cast();
        assert_ne!(
            unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) },
            0,
            "{}",
            io::Error::last_os_error()
        );
        let parent_handle = parent.0.as_raw_handle();
        let updated = unsafe {
            UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                (&raw const parent_handle).cast(),
                std::mem::size_of::<HANDLE>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert_ne!(updated, 0, "{}", io::Error::last_os_error());
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes;
        let mut command: Vec<u16> = std::ffi::OsStr::new("ping.exe -n 60 127.0.0.1")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut information: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                command.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_BREAKAWAY_FROM_JOB | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                std::ptr::null(),
                std::ptr::null(),
                &raw const startup.StartupInfo,
                &mut information,
            )
        };
        let error = io::Error::last_os_error();
        unsafe { DeleteProcThreadAttributeList(attributes) };
        assert_ne!(created, 0, "{error}");
        unsafe { CloseHandle(information.hThread) };
        let child = Terminated(unsafe { OwnedHandle::from_raw_handle(information.hProcess) });
        assert!(!in_any_job(child.0.as_raw_handle()).unwrap());
        (information.dwProcessId, child)
    }

    #[test]
    fn a_child_that_left_every_job_or_joined_its_own_is_found_through_its_parents_and_a_stranger_never_is()
     {
        let (shell, shell_process) = outside_every_job();
        let shell_started = crate::process_start_time(shell).unwrap();
        let job = Arc::new(job_allowing_breakaway(&shell_process));
        let (child, child_process) = broken_away_child_of(&shell_process);
        let child_started = crate::process_start_time(child).unwrap();
        assert!(!job.holds(child_process.0.as_raw_handle()).unwrap());
        assert_eq!(
            classify(
                child,
                child_started,
                &[leader(shell, shell_started, Some(Arc::clone(&job)))]
            ),
            pane(),
            "a child that left every job is a process of its shell's pane"
        );

        let _own_job = job_allowing_breakaway(&child_process);
        assert!(in_any_job(child_process.0.as_raw_handle()).unwrap());
        assert!(!job.holds(child_process.0.as_raw_handle()).unwrap());
        assert_eq!(
            classify(
                child,
                child_started,
                &[leader(shell, shell_started, Some(Arc::clone(&job)))]
            ),
            pane(),
            "a program that puts itself in a job of its own, as Bun does, is still a process of its shell's pane"
        );

        let stranger = {
            use std::os::windows::process::CommandExt;
            Command::new("ping.exe")
                .args(["-n", "60", "127.0.0.1"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        };
        let stranger_pid = stranger.id();
        let stranger_process = Terminated(OwnedHandle::from(stranger));
        let stranger_started = crate::process_start_time(stranger_pid).unwrap();
        let _stranger_job = job_allowing_breakaway(&stranger_process);
        assert_eq!(
            classify(
                stranger_pid,
                stranger_started,
                &[leader(shell, shell_started, Some(job))]
            ),
            Membership::NotInPane,
            "a stranger in a job of its own is never in the pane"
        );
    }
}
