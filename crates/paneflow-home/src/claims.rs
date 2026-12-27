use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::left_behind::{Trace, programs_left_by, real_panes_in, this_boot};
use crate::{
    EarlierPrograms, FolderPlace, LeftBehind, create_private_dir_all, open_lock_file,
    read_regular_capped,
};

const CLAIMS_DIR_NAME: &str = "work-tree-claims";

const PANE: &str = "pane";

const GIT_ACTION: &str = "action";

const REGISTRY_FILE_NAME: &str = "registry";

const LOCK_SUFFIX: &str = "lock";

const MAX_RECORD_BYTES: u64 = 256 * 1024;

const SEPARATOR: char = '\0';

const SESSION_MARK: &str = "session:";

const FOLDER_SID_MARK: &str = "folder-sid:";

const BOOT_MARK: &str = "boot:";

const EARLIER_MARK: &str = "earlier:";

const CLOSED_PANES_MARK: &str = "closed-panes:";

const REGISTRY_PATIENCE: Duration = Duration::from_secs(5);

const RETRY_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claimant<'a> {
    SandboxedPane {
        session: &'a str,
        folder_sid: Option<&'a str>,
    },
    GitAction,
}

impl Claimant<'_> {
    fn kind(self) -> &'static str {
        match self {
            Self::SandboxedPane { .. } => PANE,
            Self::GitAction => GIT_ACTION,
        }
    }

    fn trace(self, home: &Path) -> Option<Trace> {
        match self {
            Self::SandboxedPane {
                session,
                folder_sid,
            } => Some(Trace {
                session: session.into(),
                folder_sid: folder_sid.map(str::to_owned),
                earlier: EarlierPrograms::all_running_now(),
                closed_panes: cfg!(target_os = "macos")
                    .then(|| real_panes_in(home).ok())
                    .flatten(),
            }),
            Self::GitAction => None,
        }
    }

    fn excluded(self) -> &'static str {
        match self {
            Self::SandboxedPane { .. } => GIT_ACTION,
            Self::GitAction => PANE,
        }
    }
}

#[derive(Debug)]
pub enum ClaimError {
    Held(PathBuf),
    LeftBehind(LeftBehind),
    Io(io::Error),
}

impl From<io::Error> for ClaimError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub struct FolderClaim {
    lock: Option<File>,
    record: PathBuf,
    lock_path: PathBuf,
    home: PathBuf,
    trace: Option<Trace>,
}

impl FolderClaim {
    fn may_leave_a_program(&self) -> bool {
        self.trace.as_ref().is_some_and(|trace| {
            programs_left_by(&self.home, &[trace])
                .map_or(true, |left| left.iter().any(Option::is_some))
        })
    }
}

impl Drop for FolderClaim {
    fn drop(&mut self) {
        let kept = self.may_leave_a_program();
        if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
        if !kept {
            forget(&self.record, &self.lock_path);
        }
    }
}

fn forget(record: &Path, lock_path: &Path) {
    let _ = std::fs::remove_file(record);
    let _ = std::fs::remove_file(lock_path);
}

pub fn claim_folders_placed_by(
    place_of: impl Fn(&Path) -> FolderPlace,
    home: &Path,
    claimant: Claimant<'_>,
    folders: &[PathBuf],
    patience: Duration,
) -> Result<FolderClaim, ClaimError> {
    let dir = home.join(CLAIMS_DIR_NAME);
    create_private_dir_all(&dir)?;
    let deadline = Instant::now() + patience;
    loop {
        match claim_now(&place_of, home, &dir, claimant, folders) {
            Err(ClaimError::Held(_) | ClaimError::LeftBehind(_)) if Instant::now() < deadline => {
                std::thread::sleep(RETRY_DELAY);
            }
            claimed => return claimed,
        }
    }
}

fn claim_now(
    place_of: &impl Fn(&Path) -> FolderPlace,
    home: &Path,
    dir: &Path,
    claimant: Claimant<'_>,
    folders: &[PathBuf],
) -> Result<FolderClaim, ClaimError> {
    let _registry = locked_registry(dir)?;
    let places: Vec<FolderPlace> = folders.iter().map(|folder| place_of(folder)).collect();
    let overlaps = |held: &PathBuf| {
        let held = place_of(held);
        places
            .iter()
            .any(|place| held.holds(place) || place.holds(&held))
    };
    let mut abandoned = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let record = entry?.path();
        if record.extension() != Some(claimant.excluded().as_ref()) {
            continue;
        }
        let Some((held, is_abandoned)) = read_record(&record)? else {
            continue;
        };
        let folder = held.folders.iter().find(|held| overlaps(held)).cloned();
        match (is_abandoned, folder) {
            (false, Some(folder)) => return Err(ClaimError::Held(folder)),
            (false, None) => {}
            (true, folder) => match held.into_trace_of_this_boot() {
                Some(trace) => abandoned.push((record, trace, folder)),
                None => forget(&record, &lock_path_of(&record)),
            },
        }
    }
    let traces: Vec<_> = abandoned.iter().map(|(_, trace, _)| trace).collect();
    match programs_left_by(home, &traces) {
        Ok(programs) => {
            let mut left_behind = None;
            for ((record, _, folder), program) in abandoned.into_iter().zip(programs) {
                match (program, folder) {
                    (None, _) => forget(&record, &lock_path_of(&record)),
                    (Some(program), Some(folder)) => {
                        left_behind = Some(LeftBehind { folder, program });
                    }
                    (Some(_), None) => {}
                }
            }
            if let Some(left_behind) = left_behind {
                return Err(ClaimError::LeftBehind(left_behind));
            }
        }
        Err(error) => {
            if let Some(folder) = abandoned.into_iter().find_map(|(_, _, folder)| folder) {
                return Err(ClaimError::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "Paneflow cannot tell whether a program of a sandboxed pane that is no longer open still runs in {}: {error}. Try again, or restart the computer",
                        folder.display()
                    ),
                )));
            }
        }
    }
    let record = dir.join(format!("{}.{}", new_name(), claimant.kind()));
    let lock_path = lock_path_of(&record);
    let trace = claimant.trace(home);
    let text = rendered(trace.as_ref(), folders)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&lock_path)?;
    let claim = FolderClaim {
        lock: Some(lock),
        record,
        lock_path,
        home: home.to_path_buf(),
        trace,
    };
    if let Some(lock) = &claim.lock {
        lock.try_lock().map_err(io::Error::from)?;
    }
    std::fs::write(&claim.record, text)?;
    Ok(claim)
}

fn locked_registry(dir: &Path) -> io::Result<File> {
    let registry = open_lock_file(&dir.join(REGISTRY_FILE_NAME))?;
    let deadline = Instant::now() + REGISTRY_PATIENCE;
    loop {
        match registry.try_lock() {
            Ok(()) => return Ok(registry),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(RETRY_DELAY);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn lock_path_of(record: &Path) -> PathBuf {
    let mut path = record.as_os_str().to_os_string();
    path.push("-");
    path.push(LOCK_SUFFIX);
    path.into()
}

#[derive(Default)]
struct Held {
    folders: Vec<PathBuf>,
    session: Option<String>,
    folder_sid: Option<String>,
    boot: Option<String>,
    earlier: EarlierPrograms,
    closed_panes: Option<PathBuf>,
}

impl Held {
    fn parse(text: &str) -> Self {
        let mut held = Self::default();
        for entry in text.split(SEPARATOR).filter(|entry| !entry.is_empty()) {
            if let Some(session) = entry.strip_prefix(SESSION_MARK) {
                held.session = Some(session.into());
            } else if let Some(sid) = entry.strip_prefix(FOLDER_SID_MARK) {
                held.folder_sid = Some(sid.into());
            } else if let Some(boot) = entry.strip_prefix(BOOT_MARK) {
                held.boot = Some(boot.into());
            } else if let Some(earlier) = entry.strip_prefix(EARLIER_MARK) {
                held.earlier = EarlierPrograms::parse(earlier);
            } else if let Some(panes) = entry.strip_prefix(CLOSED_PANES_MARK) {
                held.closed_panes = Some(panes.into());
            } else {
                held.folders.push(entry.into());
            }
        }
        held
    }

    fn into_trace_of_this_boot(self) -> Option<Trace> {
        let started_before_this_boot =
            matches!((&self.boot, this_boot()), (Some(then), Some(now)) if *then != now);
        if started_before_this_boot {
            return None;
        }
        Some(Trace {
            session: self.session?,
            folder_sid: self.folder_sid,
            earlier: self.earlier,
            closed_panes: self.closed_panes,
        })
    }
}

fn read_record(record: &Path) -> io::Result<Option<(Held, bool)>> {
    let abandoned = match File::open(lock_path_of(record)) {
        Ok(lock) => match lock.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => return Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    match read_regular_capped(record, MAX_RECORD_BYTES) {
        Ok(bytes) if abandoned => {
            let text = String::from_utf8_lossy(&bytes);
            Ok(Some((Held::parse(&text), abandoned)))
        }
        Ok(bytes) => String::from_utf8(bytes)
            .map(|text| Some((Held::parse(&text), abandoned)))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn rendered(trace: Option<&Trace>, folders: &[PathBuf]) -> io::Result<String> {
    let mut text = String::new();
    if let Some(trace) = trace {
        let marks = [
            (SESSION_MARK, Some(trace.session.clone())),
            (FOLDER_SID_MARK, trace.folder_sid.clone()),
            (BOOT_MARK, this_boot()),
            (EARLIER_MARK, Some(trace.earlier.to_string())),
            (
                CLOSED_PANES_MARK,
                trace
                    .closed_panes
                    .as_deref()
                    .and_then(Path::to_str)
                    .map(str::to_owned),
            ),
        ];
        for (mark, value) in marks {
            if let Some(value) = value {
                text.push_str(mark);
                text.push_str(&value);
                text.push(SEPARATOR);
            }
        }
    }
    for folder in folders {
        text.push_str(folder.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not UTF-8", folder.display()),
            )
        })?);
        text.push(SEPARATOR);
    }
    Ok(text)
}

fn new_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{}-{now}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_registry_made_by_an_administrator_still_records_claims() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_registry_made_by_an_administrator_still_records_claims,
        )
        .unwrap()
        {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        drop(claim(home.path(), Claimant::GitAction, "repo").unwrap());
        let registry = home.path().join(CLAIMS_DIR_NAME).join(REGISTRY_FILE_NAME);
        let _restored = crate::administrator_files::made_by_an_administrator(&registry);

        let _held = claim(home.path(), Claimant::GitAction, "repo").unwrap();
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: None,
        };
        assert!(is_held(&claim(home.path(), pane, "repo")));
    }

    fn claim(home: &Path, claimant: Claimant<'_>, folder: &str) -> Result<FolderClaim, ClaimError> {
        let folders = [home.join(folder)];
        claim_folders_placed_by(FolderPlace::of, home, claimant, &folders, Duration::ZERO)
    }

    fn is_held(claimed: &Result<FolderClaim, ClaimError>) -> bool {
        matches!(claimed, Err(ClaimError::Held(_)))
    }

    #[test]
    fn a_pane_and_a_git_action_never_hold_the_same_folder() {
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some("S-1-9-1347-2-1"),
        };
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for (first, second) in [(pane, Claimant::GitAction), (Claimant::GitAction, pane)] {
            let held = claim(home, first, "repo").unwrap();
            assert!(is_held(&claim(home, second, "repo")));
            assert!(is_held(&claim(home, second, "repo/inside")));
            assert!(is_held(&claim(home, second, ".")));
            drop(claim(home, second, "repo-beside").unwrap());
            drop(claim(home, first, "repo").unwrap());
            drop(held);
            drop(claim(home, second, "repo").unwrap());
        }
    }

    #[test]
    fn a_claim_whose_process_ended_holds_nothing_and_is_removed() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(CLAIMS_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some("S-1-9-1347-2-1"),
        };
        for (name, claimant) in [("1-1-1.pane", pane), ("1-1-2.action", Claimant::GitAction)] {
            let record = dir.join(name);
            let trace = claimant.trace(home.path());
            let held = rendered(trace.as_ref(), &[home.path().join("repo")]).unwrap();
            std::fs::write(&record, held).unwrap();
            std::fs::write(lock_path_of(&record), "").unwrap();
        }
        let damaged = dir.join("1-1-3.pane");
        std::fs::write(&damaged, b"C:\\\xff").unwrap();
        std::fs::write(lock_path_of(&damaged), "").unwrap();

        drop(claim(home.path(), Claimant::GitAction, "repo").unwrap());
        drop(claim(home.path(), pane, "repo").unwrap());

        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, [REGISTRY_FILE_NAME]);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_record_of_an_earlier_start_of_the_computer_names_no_program() {
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some("S-1-9-1347-2-1"),
        };
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(crate::panes_dir_in(home.path())).unwrap();
        let trace = pane.trace(home.path());
        let recorded = rendered(trace.as_ref(), &[PathBuf::from("repo")]).unwrap();
        let now = this_boot().unwrap();
        let earlier = recorded.replace(&format!("{BOOT_MARK}{now}"), "boot:earlier");

        assert_eq!(Held::parse(&recorded).into_trace_of_this_boot(), trace);
        assert_eq!(Held::parse(&earlier).into_trace_of_this_boot(), None);
    }

    #[test]
    fn a_record_names_the_real_panes_it_closed_even_once_the_home_leads_elsewhere() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("linked");
        let lead_to = |name: &str| {
            let real = scratch.path().join(name);
            std::fs::create_dir_all(crate::panes_dir_in(&real)).unwrap();
            crate::links::link_directory(&real, &home).unwrap();
            real_panes_in(&home).unwrap()
        };
        let then = lead_to("before");
        let trace = Trace {
            session: "s-1".into(),
            folder_sid: None,
            earlier: EarlierPrograms::default(),
            closed_panes: Some(then.clone()),
        };
        let recorded = rendered(Some(&trace), &[PathBuf::from("repo")]).unwrap();
        crate::links::unlink_directory(&home).unwrap();
        let now = lead_to("after");

        let held = Held::parse(&recorded);
        assert_eq!(held.folders, [PathBuf::from("repo")]);
        let read = held.into_trace_of_this_boot().unwrap();
        assert_eq!(read.closed_panes, Some(then));
        assert_ne!(read.closed_panes, Some(now));
        let of_an_earlier_version = Trace {
            closed_panes: None,
            ..trace
        };
        let recorded = rendered(Some(&of_an_earlier_version), &[]).unwrap();
        let read = Held::parse(&recorded).into_trace_of_this_boot().unwrap();
        assert_eq!(read.closed_panes, None);
    }

    #[cfg(windows)]
    fn close_to_every_program(process: &std::process::Child) {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Security::{
            ACL, ACL_REVISION, DACL_SECURITY_INFORMATION, InitializeAcl,
            InitializeSecurityDescriptor, SECURITY_DESCRIPTOR, SetKernelObjectSecurity,
            SetSecurityDescriptorDacl,
        };

        let mut nobody: ACL = unsafe { std::mem::zeroed() };
        let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let descriptor = (&raw mut descriptor).cast();
        let closed = unsafe {
            InitializeAcl(&mut nobody, size_of::<ACL>() as u32, ACL_REVISION) != 0
                && InitializeSecurityDescriptor(descriptor, 1) != 0
                && SetSecurityDescriptorDacl(descriptor, 1, &nobody, 0) != 0
                && SetKernelObjectSecurity(
                    process.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    descriptor,
                ) != 0
        };
        assert!(closed, "{}", io::Error::last_os_error());
    }

    #[cfg(windows)]
    struct EndedWithTheTest(std::process::Child);

    #[cfg(windows)]
    impl Drop for EndedWithTheTest {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_program_that_ran_before_the_pane_never_keeps_its_folder_closed() {
        let home = tempfile::tempdir().unwrap();
        let hidden = std::process::Command::new("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let hidden = EndedWithTheTest(hidden);
        close_to_every_program(&hidden.0);
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some("S-1-9-1347-2-1"),
        };

        let opened = claim(home.path(), pane, "repo").unwrap();
        let interrupted = std::fs::read_dir(home.path().join(CLAIMS_DIR_NAME))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension() == Some(PANE.as_ref()))
            .map(|record| (std::fs::read(&record).unwrap(), record))
            .unwrap();
        drop(opened);
        let after_its_end = claim(home.path(), Claimant::GitAction, "repo").map(drop);
        let (text, record) = interrupted;
        std::fs::write(record, text).unwrap();
        let after_a_crash = claim(home.path(), Claimant::GitAction, "repo").map(drop);

        drop(hidden);
        after_its_end.unwrap();
        after_a_crash.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn unrelated_programs_that_never_stop_ending_do_not_keep_a_folder_closed() {
        use std::sync::atomic::AtomicBool;

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(CLAIMS_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        let pane = Claimant::SandboxedPane {
            session: "s-1",
            folder_sid: Some("S-1-9-1347-2-1"),
        };
        let recorded = rendered(
            pane.trace(home.path()).as_ref(),
            &[home.path().join("repo")],
        )
        .unwrap();
        let done = AtomicBool::new(false);
        let claimed: Vec<_> = std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().unwrap().get() {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        let ended = std::process::Command::new("cmd.exe")
                            .args(["/d", "/c", "exit"])
                            .status();
                        assert!(ended.unwrap().success());
                    }
                });
            }
            let claimed = (0..40)
                .map(|at| {
                    let record = dir.join(format!("1-1-{at}.pane"));
                    std::fs::write(&record, &recorded).unwrap();
                    claim(home.path(), Claimant::GitAction, "repo").map(drop)
                })
                .collect();
            done.store(true, Ordering::Relaxed);
            claimed
        });
        let is_unknown = |claimed: &_| matches!(claimed, &Err(ClaimError::Io(_)));
        assert!(!claimed.iter().any(is_unknown), "{claimed:?}");
    }
}
