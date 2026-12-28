use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsHandle as _, AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use paneflow_peer::{Lifetime, PaneJob, WindowsProcessEntry, windows_processes};
use paneflow_process::StartAttributes;
use windows_sys::Win32::Foundation::{DuplicateHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_QUERY;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW, DETACHED_PROCESS,
    EVENT_MODIFY_STATE, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, INFINITE, OpenProcess,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_DUP_HANDLE, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, ResumeThread, STARTUPINFOEXW, SetEvent,
    TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETHUNGAPPTIMEOUT, SystemParametersInfoW};

use crate::process::{ProcessIdentity, WindowsTerminationHandle};

pub const CONSOLE_GUARD_SUBCOMMAND: &str = "guard-consoles";

const CONSOLE_PROGRAM: &str = "OpenConsole.exe";
const LOOK_EVERY: Duration = Duration::from_millis(100);
const SHORTEST_PATIENCE: Duration = Duration::from_secs(10);
const LONGEST_WAIT_OF_A_TERMINAL: Duration = Duration::from_secs(2);
const LONGEST_START: Duration = Duration::from_secs(10);
const LAST_ATTEMPTS: usize = 100;
const LONGEST_END: Duration = Duration::from_secs(2);
const SHORTEST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
static EVERY_PROGRAM: OnceLock<PaneJob> = OnceLock::new();
static FIRST_LAUNCH: FirstLaunch = FirstLaunch::not_asked();
static KEPT: Mutex<Kept> = Mutex::new(Kept {
    guards: Vec::new(),
    nothing_is_left_to_guard: false,
});

pub fn guard_with_this_program() {
    match std::env::current_exe() {
        Ok(program) => guard_with(program),
        Err(error) => log::warn!("paneflow-host: consoles are not guarded: {error}"),
    }
}

pub fn guard_with(program: PathBuf) {
    let _ = PROGRAM.set(program);
    let followed = this_server().and_then(|(pid, started_at)| {
        PaneJob::that_follows_its_programs(&paneflow_peer::server_job_name(pid, started_at))
    });
    match followed {
        Ok(job) => drop(EVERY_PROGRAM.set(job)),
        Err(error) => log::warn!("paneflow-host: the programs are not followed: {error}"),
    }
}

pub(crate) fn every_program() -> Option<&'static PaneJob> {
    EVERY_PROGRAM.get()
}

fn this_server() -> io::Result<(u32, u64)> {
    let this_process = ProcessIdentity::capture(std::process::id());
    let started_at = this_process
        .started_at
        .ok_or_else(|| io::Error::other("the start time of this server is unknown"))?;
    Ok((this_process.pid, started_at))
}

pub(crate) fn watch_this_server() {
    let Some(program) = PROGRAM.get() else {
        return;
    };
    FIRST_LAUNCH.wait_at_most(LONGEST_WAIT_OF_A_TERMINAL, || {
        std::thread::Builder::new()
            .name("console-guard".into())
            .spawn(|| keep_a_guard(program))
            .map(drop)
    });
}

struct Kept {
    guards: Vec<Arc<Guard>>,
    nothing_is_left_to_guard: bool,
}

fn kept() -> MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn end_an_unanswering_guard_with_nothing_left() {
    let is_asked = *FIRST_LAUNCH.stage() != Stage::NotAsked;
    if !is_asked || kept().guards.iter().any(|guard| guard.watches()) {
        return;
    }
    if !nothing_is_left_within(LONGEST_END) {
        log::warn!("paneflow-host: a program can remain, so its console guard stays");
        return;
    }
    let mut kept = kept();
    kept.nothing_is_left_to_guard = true;
    for guard in kept.guards.drain(..) {
        guard.end();
    }
}

fn nothing_is_left_within(limit: Duration) -> bool {
    let this_server = ProcessIdentity::capture(std::process::id()).lifetime();
    let mut behind = Behind::a_server(this_server, every_program());
    let deadline = Instant::now() + limit;
    loop {
        let guards: Vec<_> = kept().guards.iter().map(|guard| guard.pid).collect();
        let is_nothing_left = behind.look().is_some_and(|left| {
            left.consoles.is_empty()
                && left
                    .never_started
                    .iter()
                    .all(|program| guards.contains(&program.pid))
        });
        if is_nothing_left || Instant::now() >= deadline {
            return is_nothing_left;
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

struct FirstLaunch {
    stage: Mutex<Stage>,
    settled: Condvar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    NotAsked,
    Launching,
    Settled,
}

impl FirstLaunch {
    const fn not_asked() -> Self {
        Self {
            stage: Mutex::new(Stage::NotAsked),
            settled: Condvar::new(),
        }
    }

    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_at_most(&self, limit: Duration, launch: impl FnOnce() -> io::Result<()>) {
        let mut stage = self.stage();
        if *stage == Stage::NotAsked {
            if let Err(error) = launch() {
                log::warn!("paneflow-host: consoles are not guarded yet: {error}");
                return;
            }
            *stage = Stage::Launching;
        }
        let (mut stage, waited) = self
            .settled
            .wait_timeout_while(stage, limit, |stage| *stage == Stage::Launching)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            log::warn!("paneflow-host: terminals no longer wait for the console guard");
            *stage = Stage::Settled;
            self.settled.notify_all();
        }
    }

    fn settle(&self) {
        *self.stage() = Stage::Settled;
        self.settled.notify_all();
    }
}

fn keep_a_guard(program: &Path) {
    let mut blocked: Option<Arc<Guard>> = None;
    let mut patience = LONGEST_START;
    let mut pause = SHORTEST_PAUSE;
    loop {
        let attempted_at = Instant::now();
        let launched = Guard::launch(program);
        FIRST_LAUNCH.settle();
        match launched {
            Ok(None) => return,
            Ok(Some(guard)) => {
                if let Some(replaced) = blocked.take() {
                    replaced.end();
                    forget(&replaced);
                }
                match guard.answer_within(patience) {
                    Answer::Blocked => {
                        log::warn!("paneflow-host: the console guard is blocked, starting another");
                        blocked = Some(guard);
                        patience = (patience * 2).min(LONGEST_PAUSE);
                        continue;
                    }
                    Answer::Watches => {
                        patience = LONGEST_START;
                        guard.wait_for_its_end();
                    }
                    Answer::Ended => {}
                }
                forget(&guard);
                log::warn!("paneflow-host: the console guard ended, starting another");
            }
            Err(error) => log::warn!(
                "paneflow-host: a program that starts as this server is killed can stay behind: {error}"
            ),
        }
        if attempted_at.elapsed() > LONGEST_PAUSE {
            pause = SHORTEST_PAUSE;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

fn forget(ended: &Arc<Guard>) {
    kept().guards.retain(|guard| !Arc::ptr_eq(guard, ended));
}

struct Guard {
    pid: u32,
    process: OwnedHandle,
    ready: OwnedHandle,
}

enum Answer {
    Watches,
    Ended,
    Blocked,
}

impl Guard {
    fn launch(program: &Path) -> io::Result<Option<Arc<Self>>> {
        let job = PaneJob::that_ends_its_programs(None)?;
        let (pid, started_at) = this_server()?;
        let ready = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if ready.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ready = unsafe { OwnedHandle::from_raw_handle(ready) };
        let jobs = [job.as_handle().as_raw_handle()];
        let mut attributes = StartAttributes::holding(&[(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)])?;
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.as_mut_ptr();
        let path: Vec<u16> = program.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut line: Vec<u16> = std::iter::once(u16::from(b'"'))
            .chain(program.as_os_str().encode_wide())
            .chain(
                format!(
                    "\" {CONSOLE_GUARD_SUBCOMMAND} {pid} {started_at} {}\0",
                    ready.as_raw_handle().addr(),
                )
                .encode_utf16(),
            )
            .collect();
        let folder = system_folder()?;
        let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            CreateProcessW(
                path.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_SUSPENDED
                    | DETACHED_PROCESS
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                std::ptr::null(),
                folder.as_ptr(),
                &raw const startup.StartupInfo,
                &mut started,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let thread = unsafe { OwnedHandle::from_raw_handle(started.hThread) };
        let guard = Self {
            pid: started.dwProcessId,
            process: unsafe { OwnedHandle::from_raw_handle(started.hProcess) },
            ready,
        };
        if let Some(programs) = every_program() {
            guard.keep(programs.as_handle().as_raw_handle(), JOB_OBJECT_QUERY)?;
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        let mut kept = kept();
        if kept.nothing_is_left_to_guard {
            return Ok(None);
        }
        job.let_programs_outlive_this_process()?;
        if let Err(error) = guard.keep(unsafe { GetCurrentProcess() }, PROCESS_SYNCHRONIZE) {
            guard.end();
            return Err(error);
        }
        let guard = Arc::new(guard);
        kept.guards.push(Arc::clone(&guard));
        Ok(Some(guard))
    }

    fn watches(&self) -> bool {
        matches!(self.answer_within(Duration::ZERO), Answer::Watches) && !self.has_ended()
    }

    fn has_ended(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    fn keep(&self, handle: HANDLE, access: u32) -> io::Result<()> {
        let is_kept = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle,
                self.process.as_raw_handle(),
                std::ptr::null_mut(),
                access,
                0,
                0,
            )
        } != 0;
        is_kept.then_some(()).ok_or_else(io::Error::last_os_error)
    }

    fn answer_within(&self, patience: Duration) -> Answer {
        const ENDED: u32 = WAIT_OBJECT_0 + 1;
        let either = [self.ready.as_raw_handle(), self.process.as_raw_handle()];
        match unsafe {
            WaitForMultipleObjects(
                either.len() as u32,
                either.as_ptr(),
                0,
                patience.as_millis() as u32,
            )
        } {
            WAIT_OBJECT_0 => Answer::Watches,
            ENDED => Answer::Ended,
            _ => Answer::Blocked,
        }
    }

    fn wait_for_its_end(&self) {
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), INFINITE) };
    }

    fn end(&self) {
        let process = self.process.as_raw_handle();
        if unsafe { TerminateProcess(process, 1) } != 0 {
            unsafe { WaitForSingleObject(process, LONGEST_END.as_millis() as u32) };
        }
    }
}

fn system_folder() -> io::Result<Vec<u16>> {
    let mut folder = vec![0_u16; 32 * 1024];
    let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), folder.len() as u32) } as usize;
    if length == 0 || length >= folder.len() {
        return Err(io::Error::last_os_error());
    }
    folder.truncate(length + 1);
    Ok(folder)
}

pub fn guard_main(arguments: &[OsString]) -> i32 {
    const USAGE: i32 = 2;
    const UNREADABLE: i32 = 1;
    let mut given = arguments
        .iter()
        .map_while(|argument| argument.to_str()?.parse::<u64>().ok());
    let (Some(pid), Some(started_at)) = (given.next(), given.next()) else {
        return USAGE;
    };
    let Ok(pid) = u32::try_from(pid) else {
        return USAGE;
    };
    let server = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_DUP_HANDLE,
            0,
            pid,
        )
    };
    if server.is_null() {
        return UNREADABLE;
    }
    let server = unsafe { OwnedHandle::from_raw_handle(server) };
    if paneflow_peer::process_start_time(pid) != Some(started_at) {
        return UNREADABLE;
    }
    let ready = given
        .next()
        .and_then(|event| taken_from(&server, event, EVENT_MODIFY_STATE));
    let programs = PaneJob::open(&paneflow_peer::server_job_name(pid, started_at))
        .ok()
        .flatten();
    if let Some(ready) = ready {
        unsafe { SetEvent(ready.as_raw_handle()) };
    }
    if unsafe { WaitForSingleObject(server.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
        return UNREADABLE;
    }
    let lifetime = Lifetime::running(pid, Some(started_at));
    end_what_the_close_missed(lifetime, programs);
    0
}

fn taken_from(server: &OwnedHandle, handle: u64, access: u32) -> Option<OwnedHandle> {
    let handle = usize::try_from(handle).ok().filter(|handle| *handle != 0)?;
    let mut taken: HANDLE = std::ptr::null_mut();
    let is_taken = unsafe {
        DuplicateHandle(
            server.as_raw_handle(),
            std::ptr::with_exposed_provenance_mut(handle),
            GetCurrentProcess(),
            &mut taken,
            access,
            0,
            0,
        )
    } != 0;
    is_taken.then(|| unsafe { OwnedHandle::from_raw_handle(taken) })
}

fn end_what_the_close_missed(server: Lifetime, programs: Option<PaneJob>) {
    let patience = patience();
    let mut behind = Behind::a_server(server, programs.as_ref());
    let mut left = behind.look();
    let mut closing: HashSet<ProcessIdentity> = left.iter().flat_map(Left::programs).collect();
    let mut quiet_since = Instant::now();
    let mut attempts = 0;
    while left.as_ref().is_none_or(|left| !left.is_empty()) && attempts < LAST_ATTEMPTS {
        if let Some(left) = &left {
            let waited_for = closing.len();
            let programs: HashSet<_> = left.programs().collect();
            closing.retain(|program| programs.contains(program));
            if closing.len() < waited_for {
                quiet_since = Instant::now();
            }
        }
        if quiet_since.elapsed() >= patience {
            attempts += 1;
            left.iter().for_each(|left| behind.end(left));
        }
        std::thread::sleep(LOOK_EVERY);
        left = behind.look();
    }
}

fn patience() -> Duration {
    let mut given_to_a_closed_program: u32 = 0;
    let is_read = unsafe {
        SystemParametersInfoW(
            SPI_GETHUNGAPPTIMEOUT,
            0,
            (&raw mut given_to_a_closed_program).cast(),
            0,
        )
    } != 0;
    if !is_read {
        return SHORTEST_PATIENCE;
    }
    (Duration::from_millis(given_to_a_closed_program.into()) * 2).max(SHORTEST_PATIENCE)
}

struct Behind<'a> {
    server: Lifetime,
    programs: Option<&'a PaneJob>,
    held: Held,
}

#[derive(Default)]
struct Held(HashMap<ProcessIdentity, WindowsTerminationHandle>);

impl Held {
    fn hold(
        &mut self,
        process: ProcessIdentity,
        is_left_behind: impl FnOnce(&WindowsTerminationHandle) -> bool,
    ) -> bool {
        if let Some(handle) = self.0.get(&process) {
            return is_left_behind(handle);
        }
        let Ok(handle) = WindowsTerminationHandle::open(process) else {
            return false;
        };
        let is_left_behind = is_left_behind(&handle);
        if is_left_behind {
            self.0.insert(process, handle);
        }
        is_left_behind
    }

    fn has_ended(&self, process: ProcessIdentity) -> bool {
        self.0
            .get(&process)
            .is_some_and(WindowsTerminationHandle::exited)
    }

    fn saw_the_end_of_the_parent_of(&self, process: &WindowsProcessEntry) -> bool {
        self.0
            .iter()
            .any(|(parent, handle)| process.is_child_of(parent.lifetime()) && handle.exited())
    }
}

#[derive(Default)]
struct Left {
    consoles: Vec<ProcessIdentity>,
    attached: Vec<ProcessIdentity>,
    never_started: Vec<ProcessIdentity>,
}

impl<'a> Behind<'a> {
    fn a_server(server: Lifetime, programs: Option<&'a PaneJob>) -> Self {
        Self {
            server,
            programs,
            held: Held::default(),
        }
    }

    fn look(&mut self) -> Option<Left> {
        let mut running = windows_processes().ok()?;
        running.retain(|process| !self.held.has_ended(identity_of(process)));
        let mut left = Left::default();
        for process in running.iter().filter(|process| {
            process.is_child_of(self.server) && process.name.eq_ignore_ascii_case(CONSOLE_PROGRAM)
        }) {
            let console = identity_of(process);
            if self.held.hold(console, |_| true) {
                left.consoles.push(console);
            }
        }
        for process in &running {
            let program = identity_of(process);
            let possible = consoles_older_than(program, &left.consoles);
            if !possible.is_empty()
                && !left.consoles.contains(&program)
                && self.held.hold(program, |handle| {
                    paneflow_peer::console_host(handle.as_handle())
                        .is_ok_and(|host| host.is_some_and(|host| possible.contains(&host)))
                })
            {
                left.attached.push(program);
            }
        }
        for process in &running {
            let program = identity_of(process);
            if !left.consoles.contains(&program)
                && !left.attached.contains(&program)
                && self.lost_the_program_starting_it(process, &running)
            {
                left.never_started.push(program);
            }
        }
        Some(left)
    }

    fn lost_the_program_starting_it(
        &mut self,
        process: &WindowsProcessEntry,
        running: &[WindowsProcessEntry],
    ) -> bool {
        let is_known_to_be_lost =
            process.is_child_of(self.server) || self.held.saw_the_end_of_the_parent_of(process);
        let is_orphan = is_known_to_be_lost
            || !running
                .iter()
                .any(|parent| process.is_child_of(identity_of(parent).lifetime()));
        is_orphan
            && self.held.hold(identity_of(process), |handle| {
                let is_of_the_server = is_known_to_be_lost
                    || self.programs.is_some_and(|programs| {
                        programs.has_program(handle.as_handle()).unwrap_or(false)
                    });
                is_of_the_server
                    && paneflow_peer::has_started(process.pid).is_ok_and(|has_started| !has_started)
            })
    }

    fn end(&self, left: &Left) {
        let has_programs = left.programs().next().is_some();
        let alone = left.consoles.iter().copied().filter(|_| !has_programs);
        for process in left.programs().chain(alone) {
            if let Some(handle) = self.held.0.get(&process) {
                let _ = handle.end();
            }
        }
    }
}

fn consoles_older_than(program: ProcessIdentity, consoles: &[ProcessIdentity]) -> Vec<u32> {
    consoles
        .iter()
        .filter(|console| console.lifetime().saw_the_start_of(program.started_at))
        .map(|console| console.pid)
        .collect()
}

impl Left {
    fn is_empty(&self) -> bool {
        self.consoles.is_empty() && self.never_started.is_empty()
    }

    fn programs(&self) -> impl Iterator<Item = ProcessIdentity> {
        self.attached.iter().chain(&self.never_started).copied()
    }
}

fn identity_of(process: &WindowsProcessEntry) -> ProcessIdentity {
    ProcessIdentity {
        pid: process.pid,
        started_at: process.started_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(pid: u32, started_at: u64) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            started_at: Some(started_at),
        }
    }

    #[test]
    fn a_held_launch_is_waited_for_once_by_all_the_terminals() {
        const HANG: Duration = Duration::from_secs(120);
        static HELD: FirstLaunch = FirstLaunch::not_asked();
        fn a_terminal_waiting_without_end() -> std::sync::mpsc::Receiver<()> {
            let (tell, opened) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                HELD.wait_at_most(HANG * 100, || Ok(()));
                tell.send(())
            });
            opened
        }

        let together = [(); 3].map(|()| a_terminal_waiting_without_end());
        while *HELD.stage() == Stage::NotAsked {
            std::thread::yield_now();
        }
        HELD.wait_at_most(Duration::from_millis(1), || Ok(()));
        for opened in together {
            opened.recv_timeout(HANG).unwrap();
        }
        a_terminal_waiting_without_end().recv_timeout(HANG).unwrap();
    }

    #[test]
    fn a_program_older_than_a_console_was_attached_to_another_owner_of_its_pid() {
        let consoles = [started(40, 100), started(44, 300)];
        assert_eq!(consoles_older_than(started(8, 99), &consoles), [0_u32; 0]);
        assert_eq!(consoles_older_than(started(8, 200), &consoles), [40]);
        let of_unknown_age = ProcessIdentity {
            pid: 8,
            started_at: None,
        };
        assert_eq!(consoles_older_than(of_unknown_age, &consoles), [0_u32; 0]);
    }

    fn is_taken(pid: u32) -> bool {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        drop(unsafe { OwnedHandle::from_raw_handle(process) });
        true
    }

    #[test]
    fn no_program_takes_the_pid_of_one_the_guard_saw() {
        const HANG: Duration = Duration::from_secs(120);
        let pty = crate::pty::open(portable_pty::PtySize::default()).unwrap();
        let mut command = portable_pty::CommandBuilder::new("cmd.exe");
        command.args(["/D", "/Q"]);
        let mut child = pty.slave.spawn_command(command).unwrap();
        let shell = child.process_id().unwrap();
        let this_process = ProcessIdentity::capture(std::process::id()).lifetime();
        let mut behind = Behind::a_server(this_process, None);
        let deadline = Instant::now() + HANG;
        while !behind
            .look()
            .unwrap()
            .attached
            .iter()
            .any(|program| program.pid == shell)
        {
            assert!(
                Instant::now() < deadline,
                "the shell never joined its console"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        drop((child, pty));
        while !behind.look().unwrap().consoles.is_empty() {
            assert!(Instant::now() < deadline, "the console never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            is_taken(shell),
            "another program could take the pid of the shell"
        );
        assert!(
            behind
                .look()
                .unwrap()
                .programs()
                .all(|left| left.pid != shell)
        );
    }
}
