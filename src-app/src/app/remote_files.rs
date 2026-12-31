use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, WeakEntity};

use crate::PaneFlowApp;
use crate::app::diff_dock::code::spawn_blocking_then;
use crate::app::files_sidebar::open_with::reveal_in_file_manager;
use crate::app::notifications::ToastAction;
use crate::remote_file::{Wanted, danger_of, last_part};
use crate::terminal::TerminalView;

const QUIET_START: Duration = Duration::from_millis(200);
const OPENED_MS: u64 = 2_500;
pub(crate) const FAILED_MS: u64 = 8_000;
const WHILE_IT_ARRIVES_MS: u64 = 24 * 60 * 60 * 1_000;
const NO_DOWNLOADS_FOLDER: &str = "Paneflow could not find your Downloads folder.";
const TERMINAL_CLOSED: &str = "The terminal closed.";

#[derive(Clone, PartialEq)]
pub(crate) enum FileSource {
    Terminal(WeakEntity<TerminalView>),
    Surface(u64),
}

#[derive(Clone, PartialEq)]
pub(crate) struct RemoteFile {
    pub(crate) host: String,
    pub(crate) source: FileSource,
    pub(crate) path: String,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Unopened {
    OnItsHost(RemoteFile),
    Here(PathBuf),
    OfThisComputer(PathBuf),
}

enum Fetched {
    Dangerous(&'static str),
    Failed(String),
    Copied(PathBuf, Option<&'static str>),
}

fn arriving(name: &str) -> String {
    format!("Downloading “{name}”")
}

impl PaneFlowApp {
    pub(crate) fn open_anyway(&mut self, unopened: Unopened, cx: &mut Context<Self>) {
        match unopened {
            Unopened::OnItsHost(file) => self.fetch_remote_file(file, true, cx),
            Unopened::Here(path) => self.open_fetched_file(path, cx),
            Unopened::OfThisComputer(path) => self.open_file_of_this_computer(path, cx),
        }
    }

    pub(crate) fn open_remote_file(&mut self, file: RemoteFile, cx: &mut Context<Self>) {
        self.fetch_remote_file(file, false, cx);
    }

    fn fetch_remote_file(&mut self, file: RemoteFile, accepted: bool, cx: &mut Context<Self>) {
        if self.remote_hosts.arriving.contains(&file) {
            return;
        }
        let name = last_part(&file.path).to_owned();
        let Some(wanted) = self.wanted_file(&file, cx) else {
            self.tell_a_failed_download(&name, TERMINAL_CLOSED, cx);
            return;
        };
        let downloads = downloads_folder(cx);
        self.remote_hosts.arriving.push(file.clone());
        let (arrives, said) = (file.clone(), arriving(&name));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET_START).await;
            let _ = this.update(cx, |app, cx| {
                if app.remote_hosts.arriving.contains(&arrives) {
                    app.push_toast(said, Vec::new(), WHILE_IT_ARRIVES_MS, cx);
                }
            });
        })
        .detach();
        let asked = name.clone();
        spawn_blocking_then(
            cx,
            move || {
                let danger = danger_of(&asked);
                if let Some(danger) = danger.filter(|_| !accepted) {
                    return Fetched::Dangerous(danger);
                }
                let Some(downloads) = downloads.or_else(dirs::download_dir) else {
                    return Fetched::Failed(NO_DOWNLOADS_FOLDER.to_owned());
                };
                match wanted.fetch(&downloads) {
                    Ok(path) => {
                        let found = danger_of(&path.to_string_lossy());
                        Fetched::Copied(path, found.filter(|_| found != danger))
                    }
                    Err(reason) => Fetched::Failed(reason),
                }
            },
            move |app, fetched, cx| {
                app.remote_hosts.arriving.retain(|other| *other != file);
                app.withdraw_toast(&arriving(&name), cx);
                let is_dialed = app
                    .remote_hosts
                    .host(&file.host)
                    .is_some_and(|item| item.is_dialed());
                if !is_dialed {
                    return;
                }
                match fetched {
                    Fetched::Dangerous(why) => {
                        app.ask_before_opening(&name, why, Unopened::OnItsHost(file), cx);
                    }
                    Fetched::Failed(reason) => app.tell_a_failed_download(&name, &reason, cx),
                    Fetched::Copied(path, Some(why)) => {
                        let name = last_part(&path.to_string_lossy()).to_owned();
                        app.ask_before_opening(&name, why, Unopened::Here(path), cx);
                    }
                    Fetched::Copied(path, None) => app.open_fetched_file(path, cx),
                }
            },
        );
    }

    pub(crate) fn wanted_file(&self, file: &RemoteFile, cx: &Context<Self>) -> Option<Wanted> {
        match &file.source {
            FileSource::Terminal(terminal) => {
                let label = self.host_label(&file.host);
                terminal.upgrade()?.read(cx).wanted_file(file, label)
            }
            FileSource::Surface(surface) => {
                let host = self.remote_hosts.host(&file.host)?;
                host.wanted_file(*surface, &file.path)
            }
        }
    }

    pub(crate) fn host_label(&self, host: &str) -> String {
        self.remote_hosts
            .host(host)
            .map_or(host, |item| &item.host.label)
            .to_owned()
    }

    fn tell_a_failed_download(&mut self, name: &str, reason: &str, cx: &mut Context<Self>) {
        self.push_toast(
            format!("Could not download “{name}”\n{reason}"),
            Vec::new(),
            FAILED_MS,
            cx,
        );
    }

    pub(crate) fn ask_before_opening(
        &mut self,
        name: &str,
        why: &str,
        unopened: Unopened,
        cx: &mut Context<Self>,
    ) {
        self.push_toast(
            format!("“{name}” was not opened\n{why}"),
            vec![ToastAction::OpenAnyway(unopened)],
            FAILED_MS,
            cx,
        );
    }

    fn open_fetched_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let opens = path.clone();
        let open = opener(cx);
        spawn_blocking_then(
            cx,
            move || open(&opens),
            move |app, opened, cx| {
                let name = last_part(&path.to_string_lossy()).to_owned();
                let (message, hold_ms) = match opened {
                    Ok(()) => (format!("Opened a copy of “{name}”"), OPENED_MS),
                    Err(error) => (format!("Could not open “{name}”\n{error}"), FAILED_MS),
                };
                app.push_toast(message, vec![ToastAction::ShowInFolder(path)], hold_ms, cx);
            },
        );
    }

    pub(crate) fn open_file_of_this_computer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let opens = path.clone();
        let open = opener(cx);
        spawn_blocking_then(
            cx,
            move || open(&opens),
            move |app, opened, cx| {
                if let Err(error) = opened {
                    let path = path.to_string_lossy();
                    let message = format!("Could not open “{}”\n{error}", last_part(&path));
                    app.push_toast(message, Vec::new(), FAILED_MS, cx);
                }
            },
        );
    }

    pub(crate) fn show_in_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(error) = reveal_in_file_manager(path).await {
                let _ = this.update(cx, |app, cx| app.show_toast(error, cx));
            }
        })
        .detach();
    }
}

pub(super) type Opener = Box<dyn FnOnce(&std::path::Path) -> std::io::Result<()> + Send>;

#[cfg(not(test))]
fn downloads_folder(_: &Context<PaneFlowApp>) -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
pub(super) fn opener(_: &Context<PaneFlowApp>) -> Opener {
    Box::new(crate::external_open::open_path)
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct FakeDownloads {
    pub(crate) folder: PathBuf,
    pub(crate) opened: std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

#[cfg(test)]
impl gpui::Global for FakeDownloads {}

#[cfg(test)]
fn downloads_folder(cx: &Context<PaneFlowApp>) -> Option<PathBuf> {
    Some(cx.global::<FakeDownloads>().folder.clone())
}

#[cfg(test)]
pub(super) fn opener(cx: &Context<PaneFlowApp>) -> Opener {
    let opened = cx.global::<FakeDownloads>().opened.clone();
    Box::new(move |path| {
        opened.lock().unwrap().push(path.to_path_buf());
        Ok(())
    })
}
