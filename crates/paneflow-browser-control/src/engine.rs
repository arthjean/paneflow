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
    pub runtime_source: Option<String>,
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
            runtime_source: self
                .runtime_store()
                .map(|store| store.source().as_str().to_string()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_browser_client::HostConfig;
    use paneflow_browser_runtime::Store;

    fn packaged(versions: &std::path::Path, version: &str) {
        let dir = versions.join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            format!(
                r#"{{"schema":1,"runtime_version":"{version}","target":"{}","cef_version":"156.0.31","chromium_version":"156.0.8078.100","cef_archive_sha256":"a6c3","protocol_versions":[{}],"host_binary":"paneflow-browser-host"}}"#,
                paneflow_browser_runtime::CURRENT_TARGET,
                paneflow_browser_proto::PROTOCOL_VERSION
            ),
        )
        .unwrap();
        let host = dir.join(paneflow_browser_runtime::host_executable_path(
            "paneflow-browser-host",
        ));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, b"host").unwrap();
    }

    #[test]
    fn the_status_names_the_runtime_version_and_where_it_comes_from() {
        let home = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        packaged(packages.path(), "0.2.0");
        for (store, source) in [
            (
                Store::system(
                    home.path(),
                    packages.path().to_path_buf(),
                    "paneflow-browser-host",
                ),
                "system",
            ),
            (
                Store::for_home(home.path(), "paneflow-browser-host"),
                "home",
            ),
        ] {
            let mut config = HostConfig::for_home(home.path().to_path_buf());
            config.runtime = Some(store);
            let (client, _events) = BrowserClient::new(config);
            let status = Engine::status(&client);
            assert_eq!(status.runtime_source.as_deref(), Some(source));
            if source == "system" {
                assert_eq!(status.runtime_release.as_deref(), Some("0.2.0"));
                assert!(status.installed);
            }
        }
    }
}
