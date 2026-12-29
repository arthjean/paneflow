use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(windows)]
pub(super) use windows::instead_of;

#[cfg(all(test, unix))]
pub(crate) use unix::write_them_for_the_shell;
#[cfg(unix)]
pub(super) use unix::{can_be_started, instead_of};

pub(super) struct RefusingPrograms {
    folder: PathBuf,
    said: Vec<String>,
}

impl RefusingPrograms {
    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(super) fn said(&self) -> &[String] {
        &self.said
    }
}

#[cfg(windows)]
mod windows {
    use super::{Arc, PathBuf, RefusingPrograms};

    pub(in super::super) fn instead_of(
        _links: &[PathBuf],
        _panes: &[PathBuf],
    ) -> Option<Arc<RefusingPrograms>> {
        None
    }
}

#[cfg(unix)]
mod unix {
    use std::collections::HashMap;
    use std::ffi::{CString, OsString};
    use std::io::ErrorKind;
    use std::os::unix::ffi::OsStrExt as _;
    use std::process::{Command, Stdio};
    use std::sync::{LazyLock, Mutex, PoisonError};
    use std::time::Duration;

    use super::{Arc, Path, PathBuf, RefusingPrograms};
    use crate::snapshot::{date_the_use_of, write_programs_that_refuse};
    use crate::work_tree::{readable, shown};

    type LinksAndPanes = (Vec<PathBuf>, Vec<PathBuf>);

    const EXIT_OF_A_REFUSAL: i32 = 126;

    const MOST_STARTS_OF_A_BUSY_FILE: usize = 20;

    #[derive(Default)]
    struct Made {
        refusing: Vec<Arc<RefusingPrograms>>,
        cannot_start: bool,
    }

    static MADE: LazyLock<Mutex<HashMap<LinksAndPanes, Made>>> = LazyLock::new(Mutex::default);

    #[cfg(test)]
    thread_local! {
        static SHELL: std::cell::Cell<&'static str> = const { std::cell::Cell::new("/bin/sh") };
    }

    #[cfg(test)]
    pub(crate) fn write_them_for_the_shell(shell: &'static str) {
        SHELL.set(shell);
    }

    fn shell() -> &'static str {
        #[cfg(test)]
        return SHELL.get();
        #[cfg(not(test))]
        "/bin/sh"
    }

    pub(in super::super) fn instead_of(
        links: &[PathBuf],
        panes: &[PathBuf],
    ) -> Option<Arc<RefusingPrograms>> {
        if links.is_empty() {
            return None;
        }
        let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
        let made = made.entry((links.to_vec(), panes.to_vec())).or_default();
        if let Some(refusing) = made
            .refusing
            .last()
            .filter(|made| all_may_start(made, links))
        {
            date_the_use_of(&refusing.folder);
            return Some(Arc::clone(refusing));
        }
        if made.cannot_start {
            return None;
        }
        let refusing = match written(links, panes) {
            Ok(refusing) => Arc::new(refusing),
            Err(error) => {
                log::warn!("programs: cannot write a program that refuses: {error}");
                return None;
            }
        };
        let starts = if all_may_start(&refusing, links) {
            one_starts(&refusing, links)
        } else {
            Ok(false)
        };
        if !matches!(starts, Ok(true)) {
            log::warn!(
                "programs: no program can start from {}: {starts:?}",
                refusing.folder.display()
            );
            let _ = std::fs::remove_dir_all(&refusing.folder);
            made.cannot_start = starts.is_ok();
            return None;
        }
        made.refusing.push(Arc::clone(&refusing));
        Some(refusing)
    }

    fn written(links: &[PathBuf], panes: &[PathBuf]) -> std::io::Result<RefusingPrograms> {
        let mut said = Vec::new();
        let mut programs: Vec<(OsString, String)> = Vec::new();
        for link in links {
            let name = link.file_name().unwrap_or_default();
            let refusal = format!(
                "Paneflow does not run {}, because {} leads to a program that {} can write. \
                 Remove that link, or close that pane, then trust its folder in Settings, \
                 Worktrees",
                readable(&name.to_string_lossy()),
                readable(&shown(link)),
                super::super::who_writes(link, panes)
            );
            let quoted = refusal.replace('\'', r"'\''");
            let text = format!(
                "#!{}\nprintf '%s\\n' '{quoted}' >&2\nexit {EXIT_OF_A_REFUSAL}\n",
                shell()
            );
            programs.push((name.to_os_string(), text));
            said.push(refusal);
        }
        let folder = write_programs_that_refuse(&programs)?;
        Ok(RefusingPrograms { folder, said })
    }

    fn one_starts(refusing: &RefusingPrograms, links: &[PathBuf]) -> std::io::Result<bool> {
        let Some(name) = links.first().and_then(|link| link.file_name()) else {
            return Ok(false);
        };
        for _ in 0..MOST_STARTS_OF_A_BUSY_FILE {
            let started = Command::new(refusing.folder.join(name))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            match started.map(|ended| ended.code()) {
                Ok(Some(code)) => return Ok(code == EXIT_OF_A_REFUSAL),
                Ok(None) => return Err(ErrorKind::Interrupted.into()),
                Err(error) => match error.kind() {
                    ErrorKind::NotFound | ErrorKind::PermissionDenied => return Ok(false),
                    ErrorKind::ExecutableFileBusy => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => return Err(error),
                },
            }
        }
        Err(ErrorKind::ExecutableFileBusy.into())
    }

    fn all_may_start(refusing: &RefusingPrograms, links: &[PathBuf]) -> bool {
        links.iter().all(|link| {
            let name = link.file_name().unwrap_or_default();
            can_be_started(&refusing.folder.join(name))
        })
    }

    pub(in super::super) fn can_be_started(program: &Path) -> bool {
        CString::new(program.as_os_str().as_bytes())
            .is_ok_and(|program| unsafe { libc::access(program.as_ptr(), libc::X_OK) } == 0)
    }
}
