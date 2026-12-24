use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use paneflow_resume_handoff::{CwdSource, Handoff, LAUNCHER_STEM, MAX_HANDOFF_BYTES};

use crate::attempt::Outcome;

const EXIT_NOT_FOUND: u8 = 127;
const EXIT_REFUSED: u8 = 126;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    NotFound,
    NotExecutable,
    CwdMissing,
    HandoffInvalid,
}

impl Failure {
    const fn reason(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::NotExecutable => "not_executable",
            Self::CwdMissing => "cwd_missing",
            Self::HandoffInvalid => "handoff_invalid",
        }
    }

    const fn exit_code(self) -> u8 {
        match self {
            Self::NotFound => EXIT_NOT_FOUND,
            Self::NotExecutable | Self::CwdMissing | Self::HandoffInvalid => EXIT_REFUSED,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resolved {
    Program(PathBuf),
    Failed(Failure),
}

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    let [handoff_path] = args else {
        eprintln!("{LAUNCHER_STEM}: usage: {LAUNCHER_STEM} <handoff file>");
        return ExitCode::from(EXIT_REFUSED);
    };
    let text = match take_private_file(Path::new(handoff_path)) {
        Ok(text) => text,
        Err(message) => {
            eprintln!("{LAUNCHER_STEM}: {message}");
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    let handoff = match paneflow_resume_handoff::decode(&text) {
        Ok(handoff) => handoff,
        Err(invalid) => {
            eprintln!("{LAUNCHER_STEM}: {invalid}");
            if let Some(attempt) = invalid.attempt.as_deref() {
                report_failure(attempt, Failure::HandoffInvalid);
            }
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    if let Err(failure) = enter_directory(&handoff) {
        report_failure(&handoff.attempt, failure);
        return ExitCode::from(failure.exit_code());
    }
    let path_var = std::env::var_os("PATH");
    let program = match program_of(&handoff, path_var.as_deref()) {
        Resolved::Program(program) => program,
        Resolved::Failed(failure) => {
            match failure {
                Failure::NotFound => {
                    eprintln!("{LAUNCHER_STEM}: {}: not found", handoff.argv[0]);
                }
                _ => eprintln!("{LAUNCHER_STEM}: {}: not executable", handoff.argv[0]),
            }
            report_failure(&handoff.attempt, failure);
            return ExitCode::from(failure.exit_code());
        }
    };
    start(&handoff, &program)
}

fn enter_directory(handoff: &Handoff) -> Result<(), Failure> {
    match std::env::set_current_dir(&handoff.cwd) {
        Ok(()) => Ok(()),
        Err(_) if handoff.cwd_source == CwdSource::Report => {
            eprintln!("{LAUNCHER_STEM}: {}: no such directory", handoff.cwd);
            Err(Failure::CwdMissing)
        }
        Err(_) => Ok(()),
    }
}

#[cfg(unix)]
fn take_private_file(path: &Path) -> Result<String, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let own_user = unsafe { libc::geteuid() };
    if !is_private_handoff(
        metadata.is_file(),
        metadata.uid(),
        metadata.mode(),
        own_user,
    ) {
        return Err(format!(
            "{}: refused: a handoff must be a regular file of this user with mode 0600",
            path.display()
        ));
    }
    read_then_remove(file, path)
}

#[cfg(unix)]
pub(crate) fn is_private_handoff(is_file: bool, owner: u32, mode: u32, own_user: u32) -> bool {
    is_file && owner == own_user && mode & 0o777 == 0o600
}

#[cfg(not(unix))]
fn take_private_file(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{}: refused: not a regular file", path.display()));
    }
    read_then_remove(file, path)
}

fn read_then_remove(file: std::fs::File, path: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_HANDOFF_BYTES).unwrap_or(u64::MAX) + 1;
    let read = file.take(limit).read_to_end(&mut bytes);
    let removed = std::fs::remove_file(path);
    read.map_err(|error| format!("{}: {error}", path.display()))?;
    removed.map_err(|error| format!("{}: cannot remove it: {error}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", path.display()))
}

pub(crate) fn program_of(handoff: &Handoff, path_var: Option<&OsStr>) -> Resolved {
    match handoff.program_path.as_deref() {
        Some(program_path) if Path::new(program_path).is_absolute() => {
            resolve_program(program_path, None)
        }
        Some(_) => Resolved::Failed(Failure::HandoffInvalid),
        None => resolve_program(&handoff.argv[0], path_var),
    }
}

pub(crate) fn resolve_program(program: &str, path_var: Option<&OsStr>) -> Resolved {
    let named = Path::new(program);
    if named.is_absolute() {
        return match executable(named) {
            Some(true) => Resolved::Program(named.to_path_buf()),
            Some(false) => Resolved::Failed(Failure::NotExecutable),
            None => Resolved::Failed(Failure::NotFound),
        };
    }
    if program.is_empty() || program.contains(['/', '\\']) {
        return Resolved::Failed(Failure::HandoffInvalid);
    }
    let mut seen_unexecutable = false;
    for dir in path_var.map(std::env::split_paths).into_iter().flatten() {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        for name in candidate_names(program) {
            let candidate = dir.join(&name);
            match executable(&candidate) {
                Some(true) => return Resolved::Program(candidate),
                Some(false) => seen_unexecutable = true,
                None => {}
            }
        }
    }
    Resolved::Failed(if seen_unexecutable {
        Failure::NotExecutable
    } else {
        Failure::NotFound
    })
}

#[cfg(unix)]
fn candidate_names(program: &str) -> Vec<String> {
    vec![program.to_owned()]
}

#[cfg(windows)]
fn candidate_names(program: &str) -> Vec<String> {
    if Path::new(program).extension().is_some() {
        return vec![program.to_owned()];
    }
    ["exe", "com", "cmd", "bat"]
        .iter()
        .map(|extension| format!("{program}.{extension}"))
        .collect()
}

#[cfg(unix)]
fn executable(path: &Path) -> Option<bool> {
    use std::os::unix::ffi::OsStrExt;
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    Some(unsafe { libc::access(raw.as_ptr(), libc::X_OK) } == 0)
}

#[cfg(windows)]
fn executable(path: &Path) -> Option<bool> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|_| true)
}

#[cfg(unix)]
fn start(handoff: &Handoff, program: &Path) -> ExitCode {
    use std::os::unix::process::CommandExt;
    report_started(&handoff.attempt, std::process::id());
    let error = std::process::Command::new(program)
        .arg0(&handoff.argv[0])
        .args(&handoff.argv[1..])
        .envs(handoff.variables.iter().cloned())
        .exec();
    eprintln!("{LAUNCHER_STEM}: {}: {error}", handoff.argv[0]);
    let failure = if error.kind() == std::io::ErrorKind::NotFound {
        Failure::NotFound
    } else {
        Failure::NotExecutable
    };
    report_failure(&handoff.attempt, failure);
    ExitCode::from(failure.exit_code())
}

#[cfg(windows)]
fn start(handoff: &Handoff, program: &Path) -> ExitCode {
    let _ = ctrlc::set_handler(|| {});
    let mut command = windows_command(program, &handoff.argv);
    command.envs(handoff.variables.iter().cloned());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("{LAUNCHER_STEM}: {}: {error}", handoff.argv[0]);
            report_failure(&handoff.attempt, Failure::NotExecutable);
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    report_started(&handoff.attempt, child.id());
    match child.wait() {
        Ok(status) => exit_code_from_status(&status),
        Err(error) => {
            eprintln!("{LAUNCHER_STEM}: {}: {error}", handoff.argv[0]);
            ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
fn windows_command(program: &Path, argv: &[String]) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.args(argv.iter().skip(1));
    command
}

#[cfg(windows)]
fn exit_code_from_status(status: &std::process::ExitStatus) -> ExitCode {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::from(1), ExitCode::from)
}

fn report_started(attempt: &str, pid: u32) {
    crate::attempt::report(attempt, Outcome::Started(pid));
}

fn report_failure(attempt: &str, failure: Failure) {
    crate::attempt::report(attempt, Outcome::Failed(failure.reason()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_a_regular_0600_file_of_this_user_is_a_private_handoff() {
        assert!(is_private_handoff(true, 1000, 0o100600, 1000));
        assert!(!is_private_handoff(true, 0, 0o100600, 1000));
        assert!(!is_private_handoff(true, 1000, 0o100640, 1000));
        assert!(!is_private_handoff(true, 1000, 0o100700, 1000));
        assert!(!is_private_handoff(false, 1000, 0o040600, 1000));
    }

    fn handoff(program_path: Option<&Path>, argv0: &str) -> Handoff {
        Handoff {
            attempt: "0123456789abcdef0123456789abcdef".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            cwd_source: CwdSource::Spawn,
            program_path: program_path.map(|path| path.display().to_string()),
            argv: vec![argv0.to_owned()],
            variables: Vec::new(),
        }
    }

    #[test]
    fn a_program_path_is_run_as_given_whatever_the_launchers_own_path_holds() {
        let dir = tempfile::TempDir::new().unwrap();
        let program = dir
            .path()
            .join(if cfg!(windows) { "tool.cmd" } else { "tool" });
        std::fs::write(&program, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let empty = tempfile::TempDir::new().unwrap();
        let path_var = empty.path().as_os_str();
        assert_eq!(
            program_of(&handoff(Some(&program), "tool"), Some(path_var)),
            Resolved::Program(program.clone())
        );
        assert_eq!(
            program_of(&handoff(None, "tool"), Some(path_var)),
            Resolved::Failed(Failure::NotFound)
        );
        assert_eq!(
            program_of(
                &handoff(Some(Path::new("tool")), "tool"),
                Some(dir.path().as_os_str())
            ),
            Resolved::Failed(Failure::HandoffInvalid)
        );
        assert_eq!(
            program_of(&handoff(Some(&dir.path().join("gone")), "tool"), None),
            Resolved::Failed(Failure::NotFound)
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_target_receives_an_ampersand_argument_intact_or_refuses_it_and_runs_nothing_else() {
        let dir = tempfile::TempDir::new().unwrap();
        let received = dir.path().join("received.txt");
        let sentinel = dir.path().join("sentinel.txt");
        let program = dir.path().join("echo-arg.cmd");
        std::fs::write(
            &program,
            format!(
                "@echo off\r\nsetlocal EnableDelayedExpansion\r\nset \"arg=%~1\"\r\n>\"{}\" echo(!arg!\r\n",
                received.display()
            ),
        )
        .unwrap();
        for argument in ["a&b".to_owned(), "a&echo pwned>sentinel.txt".to_owned()] {
            let _ = std::fs::remove_file(&received);
            let argv = vec!["echo-arg".to_owned(), argument.clone()];
            match windows_command(&program, &argv)
                .current_dir(dir.path())
                .output()
            {
                Ok(output) => {
                    assert!(output.status.success(), "{output:?}");
                    let text = std::fs::read_to_string(&received).unwrap();
                    assert_eq!(text.trim_end(), argument);
                }
                Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput),
            }
            assert!(!sentinel.exists(), "{argument} ran a second command");
        }
    }

    #[test]
    fn a_relative_or_empty_program_is_an_invalid_handoff_and_a_missing_one_is_not_found() {
        assert_eq!(
            resolve_program("./run.sh", None),
            Resolved::Failed(Failure::HandoffInvalid)
        );
        assert_eq!(
            resolve_program("", None),
            Resolved::Failed(Failure::HandoffInvalid)
        );
        assert_eq!(
            resolve_program("paneflow-no-such-program", None),
            Resolved::Failed(Failure::NotFound)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_name_found_only_without_the_execute_bit_is_not_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let program = dir.path().join("tool");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resolve_program("tool", Some(dir.path().as_os_str())),
            Resolved::Failed(Failure::NotExecutable)
        );
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            resolve_program("tool", Some(dir.path().as_os_str())),
            Resolved::Program(program)
        );
    }
}
