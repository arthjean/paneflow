use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_config::schema::{SessionGeneration, SessionId};

use super::quoting::{Quoting, program_key, runs_a_script};
use crate::host::{HostError, SessionHost};
use crate::pane_facts::ProcessRef;

const FOREGROUND_READ_BUDGET: Duration = Duration::from_secs(1);
const PROMPT_HELPER_READS: usize = 4;
const PROMPT_HELPER_PAUSE: Duration = Duration::from_millis(50);
const KEEP_NO_WORKING_FOLDER: [&str; 3] = ["pwsh", "powershell", "nu"];

pub(super) struct Shown {
    foreground: Option<ProcessRef>,
}

fn absolute_folder(path: &str) -> Option<PathBuf> {
    let path = PathBuf::from(path);
    (path.is_absolute() && path.is_dir()).then_some(path)
}

fn moves_with_its_folder(program: &str) -> bool {
    let key = program_key(program);
    if cfg!(windows) && Quoting::of_shell(program).is_some() {
        return key == "cmd";
    }
    !KEEP_NO_WORKING_FOLDER.contains(&key.as_str())
}

impl Shown {
    pub(super) fn read(
        host: &SessionHost,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<Self, HostError> {
        let foreground = host.foreground_command(session, generation, FOREGROUND_READ_BUDGET)?;
        Ok(Self { foreground })
    }

    pub(super) fn read_once_settled(
        host: &SessionHost,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<Self, HostError> {
        let mut shown = Self::read(host, session, generation)?;
        for _ in 0..PROMPT_HELPER_READS {
            if shown.is_a_shell() {
                break;
            }
            std::thread::sleep(PROMPT_HELPER_PAUSE);
            shown = Self::read(host, session, generation)?;
        }
        Ok(shown)
    }

    fn is_a_shell(&self) -> bool {
        self.foreground
            .as_ref()
            .is_some_and(|process| Quoting::of_shell(&process.name).is_some())
    }

    pub(super) fn quoting(&self) -> Quoting {
        self.foreground
            .as_ref()
            .and_then(|process| {
                let quoting = Quoting::of_shell(&process.name)?;
                let argv = crate::process::process_argv(process.pid).unwrap_or_default();
                Some(quoting.with_arguments(argv.get(1..).unwrap_or_default()))
            })
            .unwrap_or(Quoting::ReadByAnything)
    }

    pub(super) fn folder(&self, host: &SessionHost, session: &SessionId) -> Option<PathBuf> {
        let process = self.foreground.as_ref()?;
        let reported = host.terminal_cwd(session, None).ok()?;
        if reported
            .owner
            .as_ref()
            .is_some_and(|owner| owner.pid == process.pid)
            && let Some(folder) = reported.cwd.as_deref().and_then(absolute_folder)
        {
            return Some(folder);
        }
        if !moves_with_its_folder(&process.name) {
            return None;
        }
        crate::owner_facts::cwd(process.pid)
            .as_deref()
            .and_then(absolute_folder)
    }

    pub(super) fn folder_to_read(
        &self,
        host: &SessionHost,
        session: &SessionId,
    ) -> Option<PathBuf> {
        self.folder(host, session).or_else(|| {
            let reported = host.terminal_cwd(session, None).ok()?.cwd;
            let live = || crate::owner_facts::cwd(self.foreground.as_ref()?.pid);
            reported
                .as_deref()
                .and_then(absolute_folder)
                .or_else(|| live().as_deref().and_then(absolute_folder))
        })
    }

    pub(super) fn prompt_folder(&self, host: &SessionHost, session: &SessionId) -> Option<PathBuf> {
        let process = self.foreground.as_ref()?;
        let quoting = Quoting::of_shell(&process.name)?;
        if quoting == Quoting::Wsl || host.screen_modes(session, None).ok()?.alternate_screen {
            return None;
        }
        let argv = crate::process::process_argv(process.pid)?;
        if runs_a_script(&process.name, argv.get(1..).unwrap_or_default()) {
            return None;
        }
        self.folder(host, session)
    }
}

pub(super) fn home_folder() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

pub(super) fn is_the_same_folder(one: &Path, other: &Path) -> bool {
    match (std::fs::canonicalize(one), std::fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}
