use std::ffi::OsStr;
#[cfg(windows)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use paneflow_config::schema::PaneFlowConfig;
use serde::{Deserialize, Serialize};

mod glyph;
mod helper;
mod menu;
pub(crate) mod window_link;

use window_link::WindowCommand;

const TRAY_FLAG: &str = "--tray";
const ACTION_FLAG: &str = "--tray-action";
const STOP_THE_SERVER: [&str; 3] = ["server", "stop", "--yes"];
const USAGE: i32 = 2;
const MAX_OWNER_BYTES: u64 = 64 * 1024;

static FOLLOWING: AtomicBool = AtomicBool::new(false);
static SHOWN: Mutex<Option<bool>> = Mutex::new(None);
#[cfg(test)]
pub(crate) static SERVER_STOPS_FOR_TEST: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    program: PathBuf,
    bytes: u64,
    modified_ms: u64,
}

impl Owner {
    fn of(program: &Path) -> std::io::Result<Self> {
        let file = program.metadata()?;
        let modified = file
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(Self {
            program: program.to_path_buf(),
            bytes: file.len(),
            modified_ms: u64::try_from(modified.as_millis()).unwrap_or(u64::MAX),
        })
    }

    fn named_in(home: &Path) -> Option<Self> {
        paneflow_host::bootstrap::read_json_record(
            &paneflow_home::tray_owner_path_in(home),
            MAX_OWNER_BYTES,
        )
    }

    fn is_named_in(&self, home: &Path) -> bool {
        Self::named_in(home).as_ref() == Some(self)
    }

    fn already_shows_in(&self, home: &Path) -> bool {
        self.is_named_in(home)
            && paneflow_home::open_lock_file(&paneflow_home::tray_lock_path_in(home))
                .is_ok_and(|lock| matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
    }

    fn withdraw_from(&self, home: &Path) {
        if self.is_named_in(home) {
            let _ = std::fs::remove_file(paneflow_home::tray_owner_path_in(home));
        }
    }

    fn name_in(&self, home: &Path) -> std::io::Result<()> {
        paneflow_home::write_atomically(
            &paneflow_home::tray_owner_path_in(home),
            &serde_json::to_vec(self)?,
        )
    }
}

fn program() -> std::io::Result<PathBuf> {
    use crate::update::install_method::{InstallMethod, detect};
    match detect() {
        InstallMethod::AppImage { source_path, .. } => Ok(source_path),
        _ => std::env::current_exe(),
    }
}

pub(crate) fn run_if_asked() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != TRAY_FLAG {
        return None;
    }
    let home = args.next().map(PathBuf::from);
    Some(match home.filter(|home| home.is_absolute()) {
        Some(home) => helper::run(&home),
        None => USAGE,
    })
}

pub(crate) fn command_asked_at_launch() -> Option<WindowCommand> {
    let mut args = std::env::args().skip(1);
    (args.next()? == ACTION_FLAG)
        .then(|| args.next())
        .flatten()
        .and_then(|name| WindowCommand::named(&name))
}

pub(crate) fn start_following(config: &PaneFlowConfig) {
    FOLLOWING.store(true, Ordering::Release);
    follow_setting(config);
}

pub(crate) fn follow_setting(config: &PaneFlowConfig) {
    if !FOLLOWING.load(Ordering::Acquire) {
        return;
    }
    let wanted = config.tray_icon_shown();
    let mut shown = SHOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if shown.replace(wanted) == Some(wanted) {
        return;
    }
    if !wanted {
        dismiss();
        return;
    }
    let started = std::thread::Builder::new()
        .name("paneflow-tray-start".into())
        .spawn(|| {
            if let Some(home) = paneflow_home::paneflow_home()
                && let Err(error) = start_in(&home)
            {
                log::warn!("paneflow: the tray icon did not start: {error}");
            }
        });
    if let Err(error) = started {
        log::warn!("paneflow: the tray icon did not start: {error}");
    }
}

pub(crate) fn dismiss() {
    if !FOLLOWING.load(Ordering::Acquire) {
        return;
    }
    if let Some(home) = paneflow_home::paneflow_home()
        && let Err(error) = std::fs::remove_file(paneflow_home::tray_owner_path_in(&home))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("paneflow: the tray icon was not told to leave: {error}");
    }
}

fn start_in(home: &Path) -> std::io::Result<()> {
    let program = program()?;
    let owner = Owner::of(&program)?;
    if owner.already_shows_in(home) {
        return Ok(());
    }
    owner.name_in(home)?;
    spawn_apart(
        &program,
        &[OsStr::new(TRAY_FLAG), home.as_os_str()],
        home,
        Stdio::null(),
    )
}

#[cfg(test)]
pub(crate) fn stop_the_server_apart() {
    SERVER_STOPS_FOR_TEST.fetch_add(1, Ordering::AcqRel);
}

#[cfg(not(test))]
pub(crate) fn stop_the_server_apart() {
    let Some(home) = paneflow_home::paneflow_home() else {
        return;
    };
    let log = std::fs::File::create(paneflow_home::server_stop_log_path_in(&home))
        .map_or_else(|_| Stdio::null(), Stdio::from);
    let stopping = program()
        .and_then(|program| spawn_apart(&program, &STOP_THE_SERVER.map(OsStr::new), &home, log));
    if let Err(error) = stopping {
        log::error!("paneflow: the server was not told to stop: {error}");
    }
}

#[cfg(windows)]
fn login_home(args: &[OsString]) -> Option<PathBuf> {
    match args {
        [_, server, start, login, home, ..]
            if server == "server" && start == "start" && login == "--login-home" =>
        {
            Some(PathBuf::from(home)).filter(|home| home.is_absolute())
        }
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn start_beside_a_login_server() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some(home) = login_home(&args) else {
        return;
    };
    let config =
        paneflow_config::loader::load_config_from_path(&paneflow_home::config_path_in(&home));
    if config.tray_icon_shown()
        && let Err(error) = start_in(&home)
    {
        eprintln!("paneflow: the tray icon did not start: {error}");
    }
}

fn spawn_apart(
    program: &Path,
    arguments: &[&OsStr],
    home: &Path,
    log: Stdio,
) -> std::io::Result<()> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .env_remove(paneflow_home::SERVER_ENV);
    if !paneflow_home::is_default_home(home) {
        command.env(paneflow_home::HOME_ENV, home);
    }
    if home.is_dir() {
        command.current_dir(home);
    }
    let mut child = spawn_in_its_own_group(&mut command)?;
    std::thread::Builder::new()
        .name("paneflow-tray-child".into())
        .spawn(move || child.wait())
        .map(drop)
}

#[cfg(windows)]
fn spawn_in_its_own_group(command: &mut Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
    };
    let apart = CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS;
    match command
        .creation_flags(apart | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            command.creation_flags(apart).spawn()
        }
        result => result,
    }
}

#[cfg(unix)]
fn spawn_in_its_own_group(command: &mut Command) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt as _;
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_updated_program_no_longer_owns_the_icon() {
        let home = tempfile::tempdir().unwrap();
        let program = home.path().join("paneflow");
        std::fs::write(&program, b"old").unwrap();
        let old = Owner::of(&program).unwrap();
        assert_eq!(Owner::named_in(home.path()), None);
        old.name_in(home.path()).unwrap();
        assert_eq!(Owner::named_in(home.path()), Some(old.clone()));
        std::fs::write(&program, b"newer").unwrap();
        let new = Owner::of(&program).unwrap();
        new.name_in(home.path()).unwrap();
        assert_ne!(Owner::named_in(home.path()), Some(old));
        assert_eq!(Owner::named_in(home.path()), Some(new));
    }

    #[cfg(windows)]
    #[test]
    fn only_the_login_entry_names_a_home_to_show_the_icon_for() {
        let args = |given: &[&str]| given.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            login_home(&args(&[
                "paneflow.exe",
                "server",
                "start",
                "--login-home",
                r"C:\Users\dev\.paneflow",
                "--",
            ])),
            Some(PathBuf::from(r"C:\Users\dev\.paneflow"))
        );
        assert_eq!(
            login_home(&args(&["paneflow.exe", "server", "start"])),
            None
        );
        assert_eq!(
            login_home(&args(&[
                "paneflow.exe",
                "server",
                "start",
                "--login-home",
                "x"
            ])),
            None
        );
    }
}
