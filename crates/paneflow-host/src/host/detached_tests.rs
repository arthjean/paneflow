use super::*;
use crate::process::ProcessIdentity;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FOLDER_ENV: &str = "DETACHED_PROGRAM_TEST_FOLDER";
const PATIENCE: Duration = Duration::from_secs(30);

fn wait_for_file(file: &Path) {
    let deadline = Instant::now() + PATIENCE;
    while !file.exists() {
        assert!(Instant::now() < deadline, "{} never came", file.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn helper_folder() -> Option<PathBuf> {
    std::env::var_os(FOLDER_ENV).map(PathBuf::from)
}

fn helper_args(name: &str) -> [String; 4] {
    [
        format!("host::detached_tests::{name}"),
        "--exact".into(),
        "--ignored".into(),
        "--nocapture".into(),
    ]
}

#[test]
#[ignore = "helper subprocess: the launcher that ends as soon as its program is detached"]
#[allow(clippy::zombie_processes)]
fn detaching_launcher() {
    let Some(folder) = helper_folder() else {
        return;
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        let mut command = Command::new("ping.exe");
        command
            .args(["-n", "60", "127.0.0.1"])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        command
    };
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt as _;
        let mut command = Command::new("sleep");
        command.arg("60");
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command
    };
    let program = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::fs::write(folder.join("program"), program.id().to_string()).unwrap();
}

#[test]
#[ignore = "helper subprocess: the shell that runs the launcher, then waits to be told to exit"]
fn launching_shell() {
    let Some(folder) = helper_folder() else {
        return;
    };
    if !folder.join("launched").exists() {
        wait_for_file(&folder.join("go"));
        let launched = Command::new(std::env::current_exe().unwrap())
            .args(helper_args("detaching_launcher"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(launched.success());
        std::fs::write(folder.join("launched"), "").unwrap();
    }
    wait_for_file(&folder.join("exit"));
}

struct DetachedProgram(ProcessIdentity);

impl Drop for DetachedProgram {
    fn drop(&mut self) {
        if self.0.is_provably_live() {
            #[cfg(windows)]
            crate::process::terminate_windows_process_tree(self.0.pid, Instant::now() + PATIENCE);
            #[cfg(unix)]
            unsafe {
                libc::kill(self.0.pid as i32, libc::SIGKILL);
            }
        }
    }
}

fn detach_a_program(host: &Arc<SessionHost>, folder: &Path) -> (SessionId, DetachedProgram) {
    let session = host
        .create(CreateSession {
            shell: Some(std::env::current_exe().unwrap().display().to_string()),
            args: helper_args("launching_shell").to_vec(),
            env: BTreeMap::from([(FOLDER_ENV.to_string(), folder.display().to_string())]),
            cwd: Some(folder.display().to_string()),
            ..CreateSession::default()
        })
        .unwrap()
        .manifest
        .session;
    std::thread::sleep(crate::process_listing::LISTING_INTERVAL * 3);
    std::fs::write(folder.join("go"), "").unwrap();
    wait_for_file(&folder.join("launched"));
    let pid = std::fs::read_to_string(folder.join("program"))
        .unwrap()
        .parse()
        .unwrap();
    let program = DetachedProgram(ProcessIdentity::capture(pid));
    assert!(program.0.is_provably_live());
    (session, program)
}

#[test]
fn a_detached_program_whose_launcher_ended_at_once_survives_the_close_of_its_pane() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        &home.path().join("home"),
        Path::new("detached-close"),
        HostTimings::default(),
    )
    .unwrap();
    let (session, program) = detach_a_program(&host, home.path());
    let stopped = host.stop(&session, None).unwrap();
    assert!(!stopped.owns_process(), "{stopped:?}");
    assert!(
        program.0.is_provably_live(),
        "the program its launcher detached is left running"
    );
}

#[test]
fn a_detached_program_whose_launcher_ended_at_once_does_not_prevent_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let host = SessionHost::open(
        &home.path().join("home"),
        Path::new("detached-restart"),
        HostTimings::default(),
    )
    .unwrap();
    let (session, program) = detach_a_program(&host, home.path());
    let exit = home.path().join("exit");
    std::fs::write(&exit, "").unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let known = host.inspect(&session).unwrap();
        if matches!(known.manifest.lifecycle, SessionLifecycle::Exited { .. }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the shell never ended: {known:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::remove_file(&exit).unwrap();
    let restarted = host.restart(&session, None);
    let survived = program.0.is_provably_live();
    let stopped = host.stop(&session, None);
    assert!(restarted.is_ok(), "{restarted:?}");
    assert!(survived, "the restart leaves the program running");
    assert!(stopped.is_ok(), "{stopped:?}");
    assert!(
        program.0.is_provably_live(),
        "closing the new shell leaves it running too"
    );
}
