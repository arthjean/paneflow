use paneflow_api::methods::events::TerminalSizeChange;
use paneflow_api::methods::terminal::{
    CellPixels, CwdResult, InputMode, LastExit, ProcessResult, TitleResult,
};

use super::*;
use crate::pane_facts::ProcessRef;
use crate::pane_folder::PaneFolder;
use crate::runtime::{DEFAULT_CELL, ScreenModes, ScreenRequest};

const HOME_VARIABLE: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
const FOREGROUND_READ_BUDGET: Duration = Duration::from_secs(1);
const DRAWN_INPUT_MODE: InputMode = InputMode {
    echo: false,
    canonical: false,
    signals: false,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct SizeCause {
    pub(crate) owner: Option<String>,
    pub(crate) client: Option<String>,
}

pub(super) fn size_signal(
    cols: u16,
    rows: u16,
    cell: Option<CellSize>,
    cause: SizeCause,
) -> TerminalSizeChange {
    let cell = cell.unwrap_or(DEFAULT_CELL);
    TerminalSizeChange {
        cols,
        rows,
        cell: CellPixels {
            width: cell.width.into(),
            height: cell.height.into(),
        },
        owner: cause.owner,
        client_id: cause.client,
    }
}

impl SessionHost {
    pub(crate) fn format_screen(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        request: ScreenRequest,
    ) -> Result<String, HostError> {
        let replays = request.options == paneflow_terminal_ghostty::FormatterOptions::replay()
            && request.area.is_none();
        match self.with_live_runtime(session, generation, |runtime| {
            runtime.format_screen(request)
        }) {
            Err(
                ended @ (HostError::SessionNotLive(_)
                | HostError::Runtime(RuntimeError::NotLive | RuntimeError::Gone)),
            ) if replays => self.last_screen(session, generation).ok_or(ended),
            formatted => formatted,
        }
    }

    fn last_screen(&self, session: &SessionId, asked: Option<SessionGeneration>) -> Option<String> {
        let (ended, queued) = {
            let sessions = self.lock_sessions();
            let record = sessions
                .get(session)
                .filter(|record| !record.is_starting())?;
            let manifest = record
                .manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            manifest.final_output.as_ref()?;
            let ended = manifest.generation;
            let queued = record
                .queued_final_text
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .filter(|queued| queued.generation == ended)
                .map(|queued| queued.screen.clone());
            (ended, queued)
        };
        if asked.is_some_and(|asked| asked != ended) {
            return None;
        }
        match queued {
            Some(screen) => screen.map(|screen| screen.to_string()),
            None => crate::cold_text::read_screen(&self.home, session, ended),
        }
    }

    pub(crate) fn screen_modes(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<ScreenModes, HostError> {
        self.with_live_runtime(session, generation, SessionRuntime::screen_modes)
    }

    #[cfg(unix)]
    pub(crate) fn input_mode(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<InputMode, HostError> {
        self.with_live_runtime(session, generation, |runtime| match runtime.process() {
            Some(_) => runtime.input_mode(),
            None => Ok(DRAWN_INPUT_MODE),
        })
    }

    #[cfg(windows)]
    pub(crate) fn input_mode(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<InputMode, HostError> {
        self.with_live_runtime(session, generation, |runtime| {
            let Some(process) = runtime.process() else {
                return Ok(DRAWN_INPUT_MODE);
            };
            std::env::current_exe()
                .and_then(|server| {
                    crate::input_mode::of_console(std::process::Command::new(server), process.pid)
                })
                .map_err(|error| RuntimeError::Pty(error.to_string()))
        })
    }

    pub fn terminal_size(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<TerminalSizeChange, HostError> {
        self.with_live_runtime(session, generation, |_| Ok(()))?;
        let sessions = self.lock_sessions();
        let record = sessions
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
        Ok(record.size())
    }

    pub(crate) fn terminal_title(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<TitleResult, HostError> {
        self.with_live_runtime(session, generation, |_| Ok(()))?;
        let manifest = self.inspect(session)?.manifest;
        let title = manifest.title.filter(|title| !title.is_empty());
        Ok(TitleResult {
            owner: manifest.facts.title_owner.filter(|_| title.is_some()),
            title,
        })
    }

    pub(crate) fn terminal_cwd(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<CwdResult, HostError> {
        let (folder, owner) = self.reported_folder(session, generation)?;
        Ok(CwdResult {
            cwd: folder.map(PaneFolder::into_shown),
            owner,
        })
    }

    pub(crate) fn folder_here(
        &self,
        session: &SessionId,
    ) -> Result<(Option<String>, Option<ProcessRef>), HostError> {
        let (folder, owner) = self.reported_folder(session, None)?;
        let folder = folder.and_then(|folder| folder.here().map(str::to_owned));
        Ok((folder, owner))
    }

    fn reported_folder(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<(Option<PaneFolder>, Option<ProcessRef>), HostError> {
        self.with_live_runtime(session, generation, |_| Ok(()))?;
        let sessions = self.lock_sessions();
        let record = sessions
            .get(session)
            .ok_or_else(|| HostError::SessionNotFound(session.clone()))?;
        let folder = record
            .manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reported_folder();
        let owner = record.cwd_owner.clone().filter(|_| folder.is_some());
        Ok((folder, owner))
    }

    pub(crate) fn foreground_command(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        budget: Duration,
    ) -> Result<Option<crate::pane_facts::ProcessRef>, HostError> {
        self.with_live_runtime(session, generation, |runtime| {
            let scan = runtime.viewport_scan(budget)?;
            Ok(scan.job.map(|job| job.command().clone()))
        })
    }

    pub(crate) fn terminal_process(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
    ) -> Result<ProcessResult, HostError> {
        let summary = self.inspect(session)?;
        let home = summary
            .manifest
            .launch
            .env
            .get(HOME_VARIABLE)
            .cloned()
            .or_else(|| std::env::home_dir()?.to_str().map(str::to_owned));
        let current = summary.manifest.generation;
        if let Some(requested) = generation
            && requested != current
        {
            return Err(HostError::GenerationMismatch {
                session: session.clone(),
                current,
                requested,
            });
        }
        let ended = |lifecycle: &SessionLifecycle| {
            Some(ProcessResult {
                last_exit: Some(last_exit(lifecycle)?),
                home: home.clone(),
                ..Default::default()
            })
        };
        if let Some(ended) = ended(&summary.manifest.lifecycle) {
            return Ok(ended);
        }
        let live = self.with_live_runtime(session, generation, |runtime| {
            let scan = runtime.viewport_scan(FOREGROUND_READ_BUDGET)?;
            let foreground = scan.job.map(|job| job.command().clone());
            Ok((runtime.process(), foreground))
        });
        let since = self.inspect(session)?.manifest;
        if since.generation == current
            && let Some(ended) = ended(&since.lifecycle)
        {
            return Ok(ended);
        }
        let (child, foreground) = live?;
        let described = |process: &crate::pane_facts::ProcessRef| {
            crate::process_info::describe(process.pid, Some(&process.name))
        };
        let foreground_info = foreground.as_ref().and_then(described);
        let ancestors = foreground
            .filter(|_| foreground_info.is_some())
            .zip(child)
            .map(|(foreground, child)| crate::process_info::ancestors_of(foreground.pid, child))
            .unwrap_or_default();
        Ok(ProcessResult {
            last_exit: None,
            child: child.and_then(|child| crate::process_info::describe(child.pid, None)),
            foreground: foreground_info,
            ancestors: crate::process_info::describe_all(&ancestors),
            home,
        })
    }
}

fn last_exit(lifecycle: &SessionLifecycle) -> Option<LastExit> {
    let unknown = |error: String| LastExit {
        code: None,
        signal: None,
        error: Some(error),
    };
    match lifecycle {
        SessionLifecycle::Exited { code, signal } => Some(LastExit {
            code: Some(*code),
            signal: signal.clone(),
            error: None,
        }),
        SessionLifecycle::Lost => Some(unknown(
            "the server stopped before the program ended".to_string(),
        )),
        SessionLifecycle::Unverified { reason } | SessionLifecycle::Failed { reason } => {
            Some(unknown(reason.clone()))
        }
        SessionLifecycle::Starting | SessionLifecycle::Running => None,
    }
}
