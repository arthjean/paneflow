#[cfg(target_os = "windows")]
use std::ffi::OsString;
#[cfg(target_os = "windows")]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(target_os = "windows")]
use std::process::Command;
#[cfg(target_os = "windows")]
use std::process::Stdio;
#[cfg(target_os = "windows")]
use std::time::Duration;

#[cfg(target_os = "windows")]
use anyhow::Context;
use anyhow::{Result, bail};

#[cfg(target_os = "windows")]
const PARENT_EXIT_TIMEOUT: Duration = Duration::from_secs(2 * 60);

#[cfg(target_os = "windows")]
const MSIEXEC_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[cfg(target_os = "windows")]
const _: () =
    assert!(MSIEXEC_TIMEOUT.as_secs() <= super::super::LONGEST_PLATFORM_INSTALL.as_secs());

#[cfg(target_os = "windows")]
const WINDOWS_WAIT_SLICE_MS: u32 = 500;

#[cfg(target_os = "windows")]
const NATIVE_STDOUT_CAP: u64 = 64 * 1024;

#[cfg(target_os = "windows")]
const WINDOWS_PUBLISHER_ORGANIZATION: &str = "StriveX";

const MAX_MSI_BYTES: u64 = 500 * 1024 * 1024;

#[cfg(target_os = "windows")]
const MSIEXEC_EXIT_USER_CANCEL: i32 = 1602;

#[cfg(target_os = "windows")]
const MSI_RELAY_ARG: &str = "--msi-relay";
#[cfg(target_os = "windows")]
const RELAY_PARENT_PID_ARG: &str = "--parent-pid";
#[cfg(target_os = "windows")]
const RELAY_MSI_ARG: &str = "--msi";
#[cfg(target_os = "windows")]
const RELAY_MSI_LOG_ARG: &str = "--msi-log";
#[cfg(target_os = "windows")]
const RELAY_RESTART_ARG: &str = "--restart";
#[cfg(target_os = "windows")]
const RELAY_LOG_ARG: &str = "--relay-log";
#[cfg(target_os = "windows")]
const RELAY_COPY_PREFIX: &str = "paneflow-msi-relay-";

#[derive(Clone, Debug)]
pub struct StagedMsiUpdate {
    msi_path: PathBuf,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    log_path: PathBuf,
    restart_path: PathBuf,
}

impl StagedMsiUpdate {
    pub fn is_staged(&self) -> bool {
        std::fs::File::open(&self.msi_path)
            .and_then(|file| file.metadata())
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
            && self
                .restart_path
                .parent()
                .is_some_and(std::path::Path::is_dir)
    }
}

pub fn stage(asset_url: &str, install_path: &Path) -> Result<StagedMsiUpdate> {
    stage_with_restart_path(asset_url, binary_path_in_install_dir(install_path))
}

fn stage_with_restart_path(asset_url: &str, restart_path: PathBuf) -> Result<StagedMsiUpdate> {
    let temp = std::env::temp_dir();
    let pid = std::process::id();
    let msi_path = temp.join(format!("paneflow-update-{pid}.msi"));
    let log_path = temp.join(format!("paneflow-msi-{pid}.log"));

    let download_result = download_with_verification(asset_url, &msi_path);
    if let Err(e) = download_result {
        let _ = std::fs::remove_file(&msi_path);
        return Err(e);
    }

    #[cfg(target_os = "windows")]
    if let Err(e) = windows_verify_trust(&msi_path) {
        let _ = std::fs::remove_file(&msi_path);
        return Err(e);
    }

    Ok(StagedMsiUpdate {
        msi_path,
        log_path,
        restart_path,
    })
}

pub fn spawn_relay(staged: StagedMsiUpdate) -> Result<()> {
    if !staged.is_staged() {
        bail!(
            "The replacement is not staged on disk. Download the update again before restarting."
        );
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsString;
        use std::os::windows::process::CommandExt;

        use windows_sys::Win32::System::Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
        };

        let parent_pid = std::process::id();
        let temp = std::env::temp_dir();
        let relay_exe = temp.join(format!("{RELAY_COPY_PREFIX}{parent_pid}.exe"));
        let relay_log = temp.join(format!("{RELAY_COPY_PREFIX}{parent_pid}.log"));
        let current_exe = std::env::current_exe().context("resolve current paneflow executable")?;

        std::fs::copy(&current_exe, &relay_exe).with_context(|| {
            format!(
                "copy MSI relay helper {} -> {}",
                current_exe.display(),
                relay_exe.display()
            )
        })?;

        append_relay_log(
            &relay_log,
            &format!(
                "spawning relay parent={} relay={} msi={} elevated_msiexec={}",
                parent_pid,
                relay_exe.display(),
                staged.msi_path.display(),
                restart_path_requires_elevation(&staged.restart_path)
            ),
        );

        let args: Vec<OsString> = relay_args(parent_pid, &staged, &relay_log);
        Command::new(&relay_exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS)
            .spawn()
            .with_context(|| format!("spawn MSI relay {}", relay_exe.display()))?;

        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = staged;
        bail!("MSI relay is only available on Windows")
    }
}

#[cfg(target_os = "windows")]
pub fn is_relay_invocation(args: &[String]) -> bool {
    relay_arg_index(args).is_some()
}

#[cfg(target_os = "windows")]
pub fn run_relay_from_args(args: &[String]) -> i32 {
    match parse_relay_invocation(args) {
        Ok(invocation) => match run_native_relay(invocation) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("paneflow-msi-relay: {err:#}");
                1
            }
        },
        Err(err) => {
            eprintln!("paneflow-msi-relay: {err:#}");
            if let Some(path) = relay_log_path_from_args(args) {
                append_relay_log(&path, &format!("relay argument parse failed: {err:#}"));
            }
            2
        }
    }
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
struct RelayInvocation {
    parent_pid: u32,
    msi_path: PathBuf,
    msi_log_path: PathBuf,
    restart_path: PathBuf,
    relay_log_path: PathBuf,
}

#[cfg(target_os = "windows")]
fn relay_args(
    parent_pid: u32,
    staged: &StagedMsiUpdate,
    relay_log_path: &Path,
) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;

    vec![
        OsString::from(MSI_RELAY_ARG),
        OsString::from(RELAY_PARENT_PID_ARG),
        OsString::from(parent_pid.to_string()),
        OsString::from(RELAY_MSI_ARG),
        staged.msi_path.as_os_str().to_os_string(),
        OsString::from(RELAY_MSI_LOG_ARG),
        staged.log_path.as_os_str().to_os_string(),
        OsString::from(RELAY_RESTART_ARG),
        staged.restart_path.as_os_str().to_os_string(),
        OsString::from(RELAY_LOG_ARG),
        relay_log_path.as_os_str().to_os_string(),
    ]
}

#[cfg(target_os = "windows")]
fn parse_relay_invocation(args: &[String]) -> Result<RelayInvocation> {
    let relay_idx = relay_arg_index(args).context(format!("missing {MSI_RELAY_ARG}"))?;

    let mut parent_pid = None;
    let mut msi_path = None;
    let mut msi_log_path = None;
    let mut restart_path = None;
    let mut relay_log_path = None;

    let mut idx = relay_idx + 1;
    while idx < args.len() {
        let key = args[idx].as_str();
        let value = args
            .get(idx + 1)
            .with_context(|| format!("missing value for {key}"))?;
        match key {
            RELAY_PARENT_PID_ARG => {
                parent_pid = Some(
                    value
                        .parse::<u32>()
                        .with_context(|| format!("invalid {RELAY_PARENT_PID_ARG}: {value}"))?,
                );
            }
            RELAY_MSI_ARG => msi_path = Some(PathBuf::from(value)),
            RELAY_MSI_LOG_ARG => msi_log_path = Some(PathBuf::from(value)),
            RELAY_RESTART_ARG => restart_path = Some(PathBuf::from(value)),
            RELAY_LOG_ARG => relay_log_path = Some(PathBuf::from(value)),
            other => bail!("unknown relay argument {other}"),
        }
        idx += 2;
    }

    Ok(RelayInvocation {
        parent_pid: parent_pid.context("missing relay parent PID")?,
        msi_path: msi_path.context("missing relay MSI path")?,
        msi_log_path: msi_log_path.context("missing relay MSI log path")?,
        restart_path: restart_path.context("missing relay restart path")?,
        relay_log_path: relay_log_path.context("missing relay diagnostic log path")?,
    })
}

#[cfg(target_os = "windows")]
fn relay_arg_index(args: &[String]) -> Option<usize> {
    args.iter()
        .position(|arg| arg == MSI_RELAY_ARG)
        .filter(|idx| *idx > 0)
}

#[cfg(target_os = "windows")]
fn relay_log_path_from_args(args: &[String]) -> Option<PathBuf> {
    args.windows(2)
        .find(|pair| pair.first().map(String::as_str) == Some(RELAY_LOG_ARG))
        .and_then(|pair| pair.get(1))
        .map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn run_native_relay(invocation: RelayInvocation) -> Result<i32> {
    run_relay_with(invocation, run_msiexec_for_relay, relaunch_paneflow)
}

#[cfg(target_os = "windows")]
fn run_relay_with(
    invocation: RelayInvocation,
    install: impl FnOnce(&Path, &Path, &Path, bool) -> RelayInstallResult,
    relaunch: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<i32> {
    append_relay_log(
        &invocation.relay_log_path,
        &format!(
            "started pid={} parent={} msi={} restart={}",
            std::process::id(),
            invocation.parent_pid,
            invocation.msi_path.display(),
            invocation.restart_path.display()
        ),
    );

    wait_for_parent_exit(invocation.parent_pid, &invocation.relay_log_path);
    std::thread::sleep(Duration::from_millis(350));

    let result = install(
        &invocation.msi_path,
        &invocation.msi_log_path,
        &invocation.relay_log_path,
        restart_path_requires_elevation(&invocation.restart_path),
    );
    let _ = std::fs::remove_file(&invocation.msi_path);

    append_relay_log(
        &invocation.relay_log_path,
        &format!("msiexec exited with {}", result.exit_code),
    );

    relaunch(&invocation.restart_path, &invocation.relay_log_path)
        .with_context(|| format!("relaunch after msiexec exit {}", result.exit_code))?;

    Ok(result.exit_code)
}

#[cfg(target_os = "windows")]
struct RelayInstallResult {
    exit_code: i32,
}

#[cfg(target_os = "windows")]
fn run_msiexec_for_relay(
    msi_path: &Path,
    log_path: &Path,
    relay_log_path: &Path,
    elevated: bool,
) -> RelayInstallResult {
    append_relay_log(
        relay_log_path,
        &format!(
            "running {}msiexec msi={} log={}",
            if elevated { "elevated " } else { "" },
            msi_path.display(),
            log_path.display()
        ),
    );

    if elevated {
        return run_elevated_msiexec_for_relay(msi_path, log_path, relay_log_path);
    }

    match run_msiexec(msi_path, log_path) {
        Ok(()) => RelayInstallResult { exit_code: 0 },
        Err(MsiexecError::NotFound) => {
            append_relay_log(relay_log_path, "msiexec.exe not found");
            RelayInstallResult { exit_code: 127 }
        }
        Err(MsiexecError::RunFailed(err)) => {
            append_relay_log(relay_log_path, &format!("run msiexec failed: {err:#}"));
            RelayInstallResult { exit_code: 1 }
        }
        Err(MsiexecError::Timeout) => {
            append_relay_log(relay_log_path, "msiexec timed out");
            RelayInstallResult { exit_code: 124 }
        }
        Err(MsiexecError::NonZeroExit { code }) => RelayInstallResult { exit_code: code },
    }
}

#[cfg(target_os = "windows")]
fn run_elevated_msiexec_for_relay(
    msi_path: &Path,
    log_path: &Path,
    relay_log_path: &Path,
) -> RelayInstallResult {
    let Some(msiexec) = msiexec_exe() else {
        append_relay_log(relay_log_path, "msiexec.exe not found");
        return RelayInstallResult { exit_code: 127 };
    };

    let args = msiexec_args(msi_path, log_path);
    match shell_execute_wait_elevated(&msiexec, &args) {
        Ok(code) => RelayInstallResult { exit_code: code },
        Err(ElevatedProcessError::Cancelled) => {
            append_relay_log(relay_log_path, "elevated msiexec cancelled by user");
            RelayInstallResult {
                exit_code: MSIEXEC_EXIT_USER_CANCEL,
            }
        }
        Err(ElevatedProcessError::LaunchFailed(err)) => {
            append_relay_log(
                relay_log_path,
                &format!("launch elevated msiexec failed: {err:#}"),
            );
            RelayInstallResult { exit_code: 1 }
        }
        Err(ElevatedProcessError::WaitFailed(err)) => {
            append_relay_log(
                relay_log_path,
                &format!("wait elevated msiexec failed: {err}"),
            );
            RelayInstallResult { exit_code: 1 }
        }
    }
}

#[cfg(target_os = "windows")]
fn wait_for_parent_exit(parent_pid: u32, relay_log_path: &Path) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

    let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, parent_pid) };
    if handle.is_null() {
        append_relay_log(
            relay_log_path,
            &format!("parent {parent_pid} already exited or cannot be opened"),
        );
        return;
    }

    append_relay_log(relay_log_path, &format!("waiting for parent {parent_pid}"));
    let started = std::time::Instant::now();
    let mut wait_result;
    loop {
        wait_result = unsafe { WaitForSingleObject(handle, WINDOWS_WAIT_SLICE_MS) };
        if wait_result != WAIT_TIMEOUT || started.elapsed() >= PARENT_EXIT_TIMEOUT {
            break;
        }
    }
    unsafe {
        let _ = CloseHandle(handle);
    }

    if wait_result == WAIT_OBJECT_0 {
        append_relay_log(relay_log_path, "parent exited");
    } else if wait_result == WAIT_TIMEOUT {
        append_relay_log(
            relay_log_path,
            &format!(
                "parent {parent_pid} did not exit within {}s; continuing",
                PARENT_EXIT_TIMEOUT.as_secs()
            ),
        );
    } else if wait_result == WAIT_FAILED {
        append_relay_log(relay_log_path, "parent wait failed; continuing");
    } else {
        append_relay_log(
            relay_log_path,
            &format!("parent wait returned {wait_result}; continuing"),
        );
    }
}

#[cfg(target_os = "windows")]
fn relaunch_paneflow(restart_path: &Path, relay_log_path: &Path) -> Result<()> {
    relaunch_with(
        restart_path,
        relay_log_path,
        paneflow_process::desktop::start_as_the_user_would,
        open_through_explorer,
    )
}

#[cfg(target_os = "windows")]
fn open_through_explorer(program: &Path) -> std::io::Result<()> {
    let explorer = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("explorer.exe"))
        .filter(|explorer| explorer.is_absolute())
        .ok_or_else(|| std::io::Error::other("SystemRoot names no Windows folder"))?;
    Command::new(explorer)
        .arg(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(target_os = "windows")]
fn relaunch_with(
    restart_path: &Path,
    relay_log_path: &Path,
    start: impl FnOnce(
        &Path,
        &Path,
        Vec<(OsString, OsString)>,
    ) -> std::io::Result<paneflow_process::desktop::Started>,
    open_without_its_variables: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<()> {
    let folder = std::env::var_os("SystemRoot").map_or_else(std::env::temp_dir, |root| {
        PathBuf::from(root).join("System32")
    });
    let environment = match paneflow_process::sign_in_environment() {
        Ok(sign_in) => environment_for_relaunch(sign_in, std::env::vars_os()),
        Err(error) => {
            append_relay_log(relay_log_path, &error);
            std::env::vars_os().collect()
        }
    };
    let started = match start(restart_path, &folder, environment) {
        Ok(started) => started,
        Err(refused) => {
            append_relay_log(
                relay_log_path,
                &format!("cannot start {}: {refused}", restart_path.display()),
            );
            open_without_its_variables(restart_path)
                .inspect_err(|error| {
                    append_relay_log(
                        relay_log_path,
                        &format!("explorer relaunch failed: {error}"),
                    );
                })
                .with_context(|| {
                    format!(
                        "relaunch {} ({refused}), then through explorer.exe",
                        restart_path.display()
                    )
                })?;
            append_relay_log(
                relay_log_path,
                "relaunch requested through explorer.exe: the PANEFLOW_* variables of the updated app, PANEFLOW_HOME included, were lost",
            );
            return Ok(());
        }
    };
    if let Some(refused) = &started.refused_by_the_desktop {
        append_relay_log(
            relay_log_path,
            &format!("the desktop could not start the app: {refused}"),
        );
    }
    append_relay_log(
        relay_log_path,
        &format!(
            "relaunched {} pid={} with the rights of {:?}",
            restart_path.display(),
            started.pid,
            started.rights
        ),
    );
    Ok(())
}

#[cfg(target_os = "windows")]
fn environment_for_relaunch(
    sign_in: Vec<(OsString, OsString)>,
    of_the_updated_app: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    let is_read_by_paneflow = |(name, _): &(OsString, OsString)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("PANEFLOW_")
    };
    sign_in
        .into_iter()
        .filter(|variable| !is_read_by_paneflow(variable))
        .chain(of_the_updated_app.filter(is_read_by_paneflow))
        .collect()
}

fn binary_path_in_install_dir(install_path: &Path) -> PathBuf {
    let mut exe = install_path.join("paneflow");
    if !std::env::consts::EXE_EXTENSION.is_empty() {
        exe.set_extension(std::env::consts::EXE_EXTENSION);
    }
    exe
}

#[cfg(target_os = "windows")]
fn restart_path_requires_elevation(restart_path: &Path) -> bool {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .any(|root| path_starts_with_case_insensitive(restart_path, &root))
}

#[cfg(target_os = "windows")]
fn path_starts_with_case_insensitive(path: &Path, root: &Path) -> bool {
    let path = normalize_windows_path(path);
    let root = normalize_windows_path(root);
    path == root || path.starts_with(&(root + "\\"))
}

#[cfg(target_os = "windows")]
fn normalize_windows_path(path: &Path) -> String {
    path.as_os_str()
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
enum ElevatedProcessError {
    Cancelled,
    LaunchFailed(anyhow::Error),
    WaitFailed(std::io::Error),
}

#[cfg(target_os = "windows")]
fn shell_execute_wait_elevated(
    exe: &Path,
    args: &[std::ffi::OsString],
) -> std::result::Result<i32, ElevatedProcessError> {
    use std::ffi::OsStr;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NO_CONSOLE, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };

    const ERROR_CANCELLED: i32 = 1223;

    let verb = wide_null(OsStr::new("runas"));
    let file = wide_null(exe.as_os_str());
    let parameters = shell_execute_parameters(args);
    let parameters = wide_null(OsStr::new(&parameters));

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NO_CONSOLE | SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = 0;

    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED) {
            return Err(ElevatedProcessError::Cancelled);
        }
        return Err(ElevatedProcessError::LaunchFailed(
            anyhow::Error::new(err).context(format!("launch elevated {}", exe.display())),
        ));
    }

    if info.hProcess.is_null() {
        return Err(ElevatedProcessError::LaunchFailed(anyhow::anyhow!(
            "ShellExecuteExW returned no process handle for {}",
            exe.display()
        )));
    }

    let started = std::time::Instant::now();
    let mut wait_result;
    loop {
        wait_result = unsafe { WaitForSingleObject(info.hProcess, WINDOWS_WAIT_SLICE_MS) };
        if wait_result != WAIT_TIMEOUT || started.elapsed() >= MSIEXEC_TIMEOUT {
            break;
        }
    }
    if wait_result == WAIT_TIMEOUT {
        unsafe {
            let _ = TerminateProcess(info.hProcess, 1);
        }
        unsafe {
            let _ = CloseHandle(info.hProcess);
        }
        return Err(ElevatedProcessError::WaitFailed(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "elevated msiexec exceeded {}s deadline",
                MSIEXEC_TIMEOUT.as_secs()
            ),
        )));
    }
    if wait_result == WAIT_FAILED {
        let err = std::io::Error::last_os_error();
        unsafe {
            let _ = CloseHandle(info.hProcess);
        }
        return Err(ElevatedProcessError::WaitFailed(err));
    }
    if wait_result != WAIT_OBJECT_0 {
        unsafe {
            let _ = CloseHandle(info.hProcess);
        }
        return Err(ElevatedProcessError::WaitFailed(std::io::Error::other(
            format!("unexpected wait result {wait_result}"),
        )));
    }

    let mut exit_code = 0u32;
    let got_code = unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) };
    unsafe {
        let _ = CloseHandle(info.hProcess);
    }
    if got_code == 0 {
        return Err(ElevatedProcessError::WaitFailed(
            std::io::Error::last_os_error(),
        ));
    }

    Ok(exit_code as i32)
}

#[cfg(target_os = "windows")]
fn msiexec_args(msi: &Path, log: &Path) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;

    vec![
        OsString::from("/i"),
        msi.as_os_str().to_os_string(),
        OsString::from("/qb"),
        OsString::from("/norestart"),
        OsString::from("MSIRESTARTMANAGERCONTROL=Disable"),
        OsString::from("/l*v"),
        log.as_os_str().to_os_string(),
    ]
}

#[cfg(target_os = "windows")]
pub(crate) fn shell_execute_parameters(args: &[std::ffi::OsString]) -> String {
    args.iter()
        .map(|arg| quote_windows_arg(arg.as_os_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "windows")]
fn quote_windows_arg(arg: &std::ffi::OsStr) -> String {
    let value = arg.to_string_lossy();
    if value.is_empty() {
        return "\"\"".to_string();
    }
    if !value.chars().any(|c| c.is_whitespace() || c == '"') {
        return value.into_owned();
    }

    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                quoted.push(ch);
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(target_os = "windows")]
pub(crate) fn wide_null(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    value.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn append_relay_log(path: &Path, message: &str) {
    let timestamp = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => format!("{}.{:03}", elapsed.as_secs(), elapsed.subsec_millis()),
        Err(_) => "time-unavailable".to_string(),
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "[{timestamp}] {message}");
    }
}

#[cfg(target_os = "windows")]
pub fn remove_stale_relay_copies() {
    remove_relay_copies_in(&std::env::temp_dir());
}

#[cfg(target_os = "windows")]
fn remove_relay_copies_in(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if !is_relay_copy(&path) {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => log::info!(
                "self-update/msi: removed stale relay copy {}",
                path.display()
            ),
            Err(error) => log::debug!(
                "self-update/msi: kept relay copy {}: {error}",
                path.display()
            ),
        }
    }
}

#[cfg(target_os = "windows")]
fn is_relay_copy(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(RELAY_COPY_PREFIX))
}

#[cfg(target_os = "windows")]
fn windows_verify_trust(msi: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOKE_WHOLECHAIN, WTD_SAFER_FLAG, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE, WinVerifyTrust,
    };

    let wide: Vec<u16> = msi
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let hwnd: windows_sys::Win32::Foundation::HWND = std::ptr::null_mut();

    let mut file_info: WINTRUST_FILE_INFO = unsafe { std::mem::zeroed() };
    file_info.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
    file_info.pcwszFilePath = wide.as_ptr();

    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_WHOLECHAIN;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut file_info;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    data.dwProvFlags = WTD_SAFER_FLAG;

    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            hwnd,
            &mut action,
            &mut data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
        )
    };

    let publisher_organization = (status == 0).then(|| windows_signer_organization(&data));

    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            hwnd,
            &mut action,
            &mut data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
        );
    }

    if status == 0 {
        let publisher =
            publisher_organization.context("missing Windows publisher verification result")??;
        if publisher == WINDOWS_PUBLISHER_ORGANIZATION {
            return Ok(());
        }
        return Err(anyhow::Error::new(super::super::error::IntegrityMismatch {
            expected: format!("Windows publisher O={WINDOWS_PUBLISHER_ORGANIZATION}"),
            got: format!("Windows publisher O={publisher}"),
        }));
    }

    Err(anyhow::Error::new(super::super::error::IntegrityMismatch {
        expected: "trusted Authenticode signature".to_string(),
        got: format!("WinVerifyTrust returned 0x{:08X}", status as u32),
    }))
}

#[cfg(target_os = "windows")]
fn windows_signer_organization(
    data: &windows_sys::Win32::Security::WinTrust::WINTRUST_DATA,
) -> Result<String> {
    use windows_sys::Win32::Security::Cryptography::{
        CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME,
    };
    use windows_sys::Win32::Security::WinTrust::{
        WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData,
    };

    let provider = unsafe { WTHelperProvDataFromStateData(data.hWVTStateData) };
    if provider.is_null() {
        bail!("WinVerifyTrust returned no provider state");
    }
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    if signer.is_null() {
        bail!("WinVerifyTrust returned no primary signer");
    }
    let cert = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if cert.is_null() {
        bail!("WinVerifyTrust returned no signer certificate");
    }
    let context = unsafe { (*cert).pCert };
    if context.is_null() {
        bail!("WinVerifyTrust signer certificate has no context");
    }

    let oid = szOID_ORGANIZATION_NAME as *const core::ffi::c_void;
    let required = unsafe {
        CertGetNameStringW(
            context,
            CERT_NAME_ATTR_TYPE,
            0,
            oid,
            std::ptr::null_mut(),
            0,
        )
    };
    if required <= 1 {
        bail!("Windows signer certificate has no Organization attribute");
    }
    let mut buf = vec![0u16; required as usize];
    let written = unsafe {
        CertGetNameStringW(
            context,
            CERT_NAME_ATTR_TYPE,
            0,
            oid,
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    };
    if written == 0 {
        bail!("read Windows signer Organization attribute");
    }
    let nul = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..nul]))
}

fn download_with_verification(asset_url: &str, dest: &Path) -> Result<()> {
    super::super::verified_download::download_verified_asset(asset_url, dest, MAX_MSI_BYTES, "MSI")
}

#[cfg(target_os = "windows")]
enum MsiexecError {
    NotFound,
    RunFailed(anyhow::Error),
    Timeout,
    NonZeroExit { code: i32 },
}

#[cfg(target_os = "windows")]
fn run_msiexec(msi: &Path, log: &Path) -> std::result::Result<(), MsiexecError> {
    let msiexec = msiexec_exe().ok_or(MsiexecError::NotFound)?;

    let mut cmd = Command::new(&msiexec);
    cmd.arg("/i")
        .arg(msi)
        .arg("/qb")
        .arg("/norestart")
        .arg("MSIRESTARTMANAGERCONTROL=Disable")
        .arg("/l*v")
        .arg(log);
    let out = paneflow_process::run_with_timeout(cmd, MSIEXEC_TIMEOUT, NATIVE_STDOUT_CAP).map_err(
        |e| match e {
            paneflow_process::ProcError::Timeout => MsiexecError::Timeout,
            other => MsiexecError::RunFailed(anyhow::Error::new(other)),
        },
    )?;

    if out.status.success() {
        return Ok(());
    }
    Err(MsiexecError::NonZeroExit {
        code: out.status.code().unwrap_or(-1),
    })
}

#[cfg(target_os = "windows")]
fn msiexec_exe() -> Option<PathBuf> {
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        let candidate = PathBuf::from(system_root)
            .join("System32")
            .join("msiexec.exe");
        if candidate.exists() {
            return Some(candidate);
        }
    }

    which::which("msiexec").ok()
}

#[cfg(all(test, target_os = "windows"))]
pub(crate) fn exercise_relay(home: &Path, on_relaunch: impl Fn()) {
    for code in [0, MSIEXEC_EXIT_USER_CANCEL, 1603] {
        let staged = StagedMsiUpdate {
            msi_path: home.join("update.msi"),
            log_path: home.join("install.log"),
            restart_path: home.join("paneflow.exe"),
        };
        std::fs::write(&staged.msi_path, b"fixture").unwrap();
        assert!(staged.is_staged());
        let mut relaunched = false;
        let result = run_relay_with(
            RelayInvocation {
                parent_pid: 0,
                msi_path: staged.msi_path.clone(),
                msi_log_path: staged.log_path.clone(),
                restart_path: staged.restart_path.clone(),
                relay_log_path: home.join("relay.log"),
            },
            |path, _, _, _| {
                assert_eq!(path, staged.msi_path);
                RelayInstallResult { exit_code: code }
            },
            |path, _| {
                assert_eq!(path, staged.restart_path);
                on_relaunch();
                relaunched = true;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result, code);
        assert!(relaunched);
        assert!(!staged.is_staged());
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    const RELAUNCHED: &str = "relaunched after the update";

    fn variables_read_by_paneflow() -> Vec<String> {
        let mut read: Vec<String> = std::env::vars()
            .filter(|(name, _)| name.starts_with("PANEFLOW_"))
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        read.sort();
        read
    }

    #[ctor::ctor(unsafe, priority = late)]
    fn tell_the_home_when_relaunched() {
        let Ok(program) = std::env::current_exe() else {
            return;
        };
        if program.file_stem() != Some(RELAUNCHED.as_ref()) {
            return;
        }
        let home = paneflow_home::paneflow_home().unwrap_or_default();
        let told = format!(
            "{}\n{}",
            home.display(),
            variables_read_by_paneflow().join("\n")
        );
        let unfinished = program.with_extension("part");
        let told = std::fs::write(&unfinished, told)
            .and_then(|()| std::fs::rename(&unfinished, program.with_extension("txt")));
        std::process::exit(i32::from(told.is_err()));
    }

    #[test]
    fn the_app_relaunched_after_an_update_opens_the_home_of_the_one_that_was_updated() {
        if crate::app::layout_pins::ran_in_a_home_named(
            "l'été de Zoé & 日本",
            the_app_relaunched_after_an_update_opens_the_home_of_the_one_that_was_updated,
        ) {
            return;
        }
        let home = paneflow_home::paneflow_home().unwrap();
        assert!(home.ends_with("l'été de Zoé & 日本"));
        let install = tempfile::tempdir().unwrap();
        let app = install.path().join(format!("{RELAUNCHED}.exe"));
        std::fs::copy(std::env::current_exe().unwrap(), &app).unwrap();
        let relay_log = install.path().join("relay.log");
        run_relay_with(
            RelayInvocation {
                parent_pid: 0,
                msi_path: install.path().join("update.msi"),
                msi_log_path: install.path().join("install.log"),
                restart_path: app.clone(),
                relay_log_path: relay_log.clone(),
            },
            |_, _, _, _| RelayInstallResult { exit_code: 0 },
            relaunch_paneflow,
        )
        .unwrap();

        let told = app.with_extension("txt");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !told.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                std::fs::read_to_string(&relay_log).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let told = std::fs::read_to_string(told).unwrap();
        let (opened, read) = told.split_once('\n').unwrap();
        assert_eq!(Path::new(opened), home);
        assert_eq!(read, variables_read_by_paneflow().join("\n"));
    }

    #[test]
    fn an_app_that_cannot_be_started_directly_comes_back_through_explorer_and_the_log_says_so() {
        const ELEVATION_REQUIRED: i32 = 740;
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("paneflow.exe");
        let relay_log = folder.path().join("relay.log");
        let mut opened = None;
        let relaunched = relaunch_with(
            &app,
            &relay_log,
            |_, _, _| Err(std::io::Error::from_raw_os_error(ELEVATION_REQUIRED)),
            |program| {
                opened = Some(program.to_path_buf());
                Ok(())
            },
        );
        relaunched.unwrap();
        assert_eq!(opened, Some(app));
        let logged = std::fs::read_to_string(&relay_log).unwrap();
        assert!(logged.contains("os error 740"), "{logged}");
        assert!(
            logged.contains("PANEFLOW_HOME included, were lost"),
            "{logged}"
        );
    }

    #[test]
    fn a_relaunch_takes_paneflow_variables_from_the_app_and_the_others_from_windows() {
        let pairs = |given: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
            given
                .iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect()
        };
        let relaunched = environment_for_relaunch(
            pairs(&[("Path", "new"), ("Paneflow_Home", r"C:\settings")]),
            pairs(&[("PATH", "old"), ("PANEFLOW_CONFIG", r"C:\my init.lua")]).into_iter(),
        );
        assert_eq!(
            relaunched,
            pairs(&[("Path", "new"), ("PANEFLOW_CONFIG", r"C:\my init.lua")])
        );
    }

    #[test]
    fn a_release_without_its_msi_says_so_and_stages_nothing() {
        let url = crate::update::verified_download::tests::server_answering(404);
        let error =
            stage(&url, Path::new("C:\\Program Files\\PaneFlow")).expect_err("nothing is staged");
        assert_eq!(
            crate::update::UpdateError::classify(&error),
            crate::update::UpdateError::ReleaseAssetMissing { url }
        );
    }

    #[test]
    fn stale_relay_sweep_removes_idle_copies_and_keeps_running_ones_and_logs() {
        use std::os::windows::process::CommandExt;
        let directory = tempfile::tempdir().unwrap();
        let idle = directory
            .path()
            .join(format!("{RELAY_COPY_PREFIX}10340.exe"));
        let running = directory
            .path()
            .join(format!("{RELAY_COPY_PREFIX}3116.exe"));
        let relay_log = directory
            .path()
            .join(format!("{RELAY_COPY_PREFIX}10340.log"));
        let msi_log = directory.path().join("paneflow-msi-10340.log");
        let unrelated = directory.path().join("other-tool.exe");
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("cmd.exe");
        std::fs::copy(&shell, &running).unwrap();
        for path in [&idle, &relay_log, &msi_log, &unrelated] {
            std::fs::write(path, b"relay").unwrap();
        }
        let mut relay = Command::new(&running)
            .args(["/D", "/Q", "/C", "pause"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();

        remove_relay_copies_in(directory.path());
        let running_kept = running.exists();
        let still_live = relay.try_wait().unwrap().is_none();
        relay.kill().unwrap();
        relay.wait().unwrap();

        assert!(!idle.exists());
        assert!(running_kept);
        assert!(still_live);
        assert!(relay_log.exists());
        assert!(msi_log.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn relay_invocation_parses_paths_with_spaces() {
        let args = vec![
            "paneflow".to_string(),
            MSI_RELAY_ARG.to_string(),
            RELAY_PARENT_PID_ARG.to_string(),
            "1234".to_string(),
            RELAY_MSI_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow update.msi".to_string(),
            RELAY_MSI_LOG_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow msi.log".to_string(),
            RELAY_RESTART_ARG.to_string(),
            "C:\\Program Files\\PaneFlow\\paneflow.exe".to_string(),
            RELAY_LOG_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\relay.log".to_string(),
        ];

        let parsed = parse_relay_invocation(&args).expect("parse relay args");

        assert_eq!(parsed.parent_pid, 1234);
        assert_eq!(
            parsed.msi_path,
            PathBuf::from("C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow update.msi")
        );
        assert_eq!(
            parsed.restart_path,
            PathBuf::from("C:\\Program Files\\PaneFlow\\paneflow.exe")
        );
    }

    #[test]
    fn relay_invocation_parses_when_flag_is_not_argv1() {
        let args = vec![
            "paneflow".to_string(),
            "--host-added-flag".to_string(),
            MSI_RELAY_ARG.to_string(),
            RELAY_PARENT_PID_ARG.to_string(),
            "1234".to_string(),
            RELAY_MSI_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow-update.msi".to_string(),
            RELAY_MSI_LOG_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow-msi.log".to_string(),
            RELAY_RESTART_ARG.to_string(),
            "C:\\Program Files\\PaneFlow\\paneflow.exe".to_string(),
            RELAY_LOG_ARG.to_string(),
            "C:\\Users\\Example\\AppData\\Local\\Temp\\relay.log".to_string(),
        ];

        assert!(is_relay_invocation(&args));
        let parsed = parse_relay_invocation(&args).expect("parse relay args");

        assert_eq!(parsed.parent_pid, 1234);
        assert_eq!(
            parsed.msi_log_path,
            PathBuf::from("C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow-msi.log")
        );
    }

    #[test]
    fn relay_parse_error_writes_relay_log_when_log_arg_is_present() {
        let log_path = std::env::temp_dir().join(format!(
            "paneflow-relay-parse-test-{}.log",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let args = vec![
            "paneflow".to_string(),
            MSI_RELAY_ARG.to_string(),
            RELAY_LOG_ARG.to_string(),
            log_path.display().to_string(),
        ];

        let code = run_relay_from_args(&args);
        let contents = std::fs::read_to_string(&log_path).expect("relay parse log written");
        let _ = std::fs::remove_file(&log_path);

        assert_eq!(code, 2);
        assert!(contents.contains("relay argument parse failed"));
        assert!(contents.contains("missing relay parent PID"));
    }

    #[test]
    fn shell_execute_parameters_quote_windows_paths() {
        use std::ffi::OsString;

        let args = vec![
            OsString::from("--flag"),
            OsString::from("C:\\Program Files\\PaneFlow\\paneflow.exe"),
            OsString::from("quote\"inside"),
        ];

        assert_eq!(
            shell_execute_parameters(&args),
            "--flag \"C:\\Program Files\\PaneFlow\\paneflow.exe\" \"quote\\\"inside\""
        );
    }

    #[test]
    fn msiexec_parameters_quote_windows_paths() {
        assert_eq!(
            shell_execute_parameters(&msiexec_args(
                Path::new("C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow update.msi"),
                Path::new("C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow msi.log"),
            )),
            "/i \"C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow update.msi\" /qb /norestart MSIRESTARTMANAGERCONTROL=Disable /l*v \"C:\\Users\\Example\\AppData\\Local\\Temp\\paneflow msi.log\""
        );
    }

    #[test]
    fn program_files_restart_requires_elevation() {
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            let path = PathBuf::from(program_files)
                .join("PaneFlow")
                .join("paneflow.exe");
            assert!(restart_path_requires_elevation(&path));
        }

        assert!(!restart_path_requires_elevation(Path::new(
            "C:\\Users\\Example\\AppData\\Local\\Programs\\PaneFlow\\paneflow.exe"
        )));
    }
}
