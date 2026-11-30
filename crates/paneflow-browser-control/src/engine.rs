use std::path::PathBuf;
use std::time::Duration;

use paneflow_browser_client::BrowserClient;
use paneflow_browser_proto::{CommandError, OriginDecision, ProfileName, Reply, TabId};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineStatus {
    pub binary: PathBuf,
    pub installed: bool,
    pub installable: bool,
    pub runtime_release: Option<String>,
    pub missing_reason: Option<String>,
    pub running: Option<RunningHost>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningHost {
    pub pid: u32,
    pub engine: String,
    pub sandbox: bool,
    pub renderers: Option<paneflow_browser_client::SandboxReport>,
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TabCommand {
    Navigate(String),
    Reload,
    Close,
    DevTools {
        method: String,
        params: serde_json::Value,
    },
    Decide {
        origin: String,
        decision: OriginDecision,
    },
    AnswerDialog {
        dialog: u64,
        accept: bool,
        text: Option<String>,
    },
    AnswerFiles {
        request: u64,
        paths: Option<Vec<String>>,
    },
    Guard(bool),
}

pub trait Engine: Send + Sync + 'static {
    fn status(&self) -> EngineStatus;

    fn open_tab(
        &self,
        profile: ProfileName,
        url: &str,
        guarded: bool,
        deadline: Duration,
    ) -> (TabId, Result<Reply, CommandError>);

    fn send(
        &self,
        tab: TabId,
        command: TabCommand,
        deadline: Duration,
    ) -> Result<Reply, CommandError>;

    fn fire(&self, tab: TabId, command: TabCommand);
}

impl Engine for BrowserClient {
    fn status(&self) -> EngineStatus {
        let runtime = self.runtime_status();
        let (installed, runtime_release, missing_reason) = match &runtime {
            Some(paneflow_browser_client::RuntimeStatus::Installed(installed)) => {
                (true, Some(installed.version.clone()), None)
            }
            Some(status) => (
                false,
                None,
                Some(status.describe(paneflow_browser_proto::PROTOCOL_VERSION)),
            ),
            None => {
                let binary = self.binary();
                let present = binary.is_file();
                (
                    present,
                    None,
                    (!present).then(|| format!("{} does not exist", binary.display())),
                )
            }
        };
        EngineStatus {
            binary: self.binary(),
            installed,
            installable: runtime.is_some(),
            runtime_release,
            missing_reason,
            running: self.host_info().map(|info| RunningHost {
                renderers: paneflow_browser_client::sandbox_report(info.pid),
                pid: info.pid,
                engine: info.engine,
                sandbox: info.sandbox,
                runtime: info.runtime,
            }),
        }
    }

    fn open_tab(
        &self,
        profile: ProfileName,
        url: &str,
        guarded: bool,
        deadline: Duration,
    ) -> (TabId, Result<Reply, CommandError>) {
        let (tab, ticket) = BrowserClient::open_tab_guarded(self, profile, url, guarded);
        (tab, ticket.wait(deadline))
    }

    fn send(
        &self,
        tab: TabId,
        command: TabCommand,
        deadline: Duration,
    ) -> Result<Reply, CommandError> {
        let ticket = match command {
            TabCommand::Navigate(url) => self.navigate(tab, url),
            TabCommand::Reload => self.reload(tab),
            TabCommand::Close => self.close_tab(tab),
            TabCommand::DevTools { method, params } => self.devtools(tab, method, params),
            TabCommand::Decide { origin, decision } => self.decide_origin(tab, origin, decision),
            TabCommand::AnswerDialog {
                dialog,
                accept,
                text,
            } => self.answer_dialog(tab, dialog, accept, text),
            TabCommand::AnswerFiles { request, paths } => self.answer_files(tab, request, paths),
            TabCommand::Guard(guarded) => self.guard(tab, guarded),
        };
        ticket.wait(deadline)
    }

    fn fire(&self, tab: TabId, command: TabCommand) {
        let _ticket = match command {
            TabCommand::Navigate(url) => self.navigate(tab, url),
            TabCommand::Reload => self.reload(tab),
            TabCommand::Close => self.close_tab(tab),
            TabCommand::DevTools { method, params } => self.devtools(tab, method, params),
            TabCommand::Decide { origin, decision } => self.decide_origin(tab, origin, decision),
            TabCommand::AnswerDialog {
                dialog,
                accept,
                text,
            } => self.answer_dialog(tab, dialog, accept, text),
            TabCommand::AnswerFiles { request, paths } => self.answer_files(tab, request, paths),
            TabCommand::Guard(guarded) => self.guard(tab, guarded),
        };
    }
}
