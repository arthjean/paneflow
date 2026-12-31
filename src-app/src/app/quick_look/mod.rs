use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, AppContext as _, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent,
    SharedString, UniformListScrollHandle, WeakEntity, Window,
};

use crate::PaneFlowApp;
use crate::app::diff_dock::code::spawn_blocking_then;
use crate::app::remote_files::{FileSource, RemoteFile, Unopened};
use crate::app::terminal_links::CodeLink;
use crate::remote_file::{Progress, danger_of, last_part};
use crate::terminal::element::opens_in_the_app;
use crate::terminal::types::HyperlinkSource;
use crate::terminal::{LinkedFile, TerminalView};

mod load;
mod view;

use load::{Content, Loaded};

pub(crate) const NO_FILES: &str = "There are no file links on screen to preview.";
const PANE_CLOSED: &str = "The pane this link came from has closed.";
const NO_CACHE: &str = "Paneflow could not find its cache folder.";
const REPAINT_PROGRESS: Duration = Duration::from_millis(100);

enum State {
    Waiting,
    Downloading(Arc<Progress>),
    Loading,
    Shown(Rc<Loaded>),
}

impl State {
    fn refused(reason: impl Into<SharedString>) -> Self {
        Self::Shown(Rc::new(Loaded {
            content: Content::Refused(reason.into()),
            size: None,
        }))
    }
}

struct Previewed {
    file: LinkedFile,
    name: SharedString,
    state: State,
}

impl Previewed {
    fn of(file: LinkedFile) -> Self {
        let name = match &file {
            LinkedFile::Here { path, .. } => last_part(&path.to_string_lossy()).to_owned(),
            LinkedFile::OnItsHost(path) => last_part(path).to_owned(),
        };
        Self {
            file,
            name: name.into(),
            state: State::Waiting,
        }
    }
}

pub(crate) struct SeenIn {
    pub(crate) terminal: WeakEntity<TerminalView>,
    pub(crate) host: Option<String>,
}

pub(crate) struct QuickLookEnded {
    opens: Option<LinkedFile>,
}

pub(crate) struct QuickLookView {
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    seen_in: SeenIn,
    label: String,
    files: Vec<Previewed>,
    shown: usize,
    list: UniformListScrollHandle,
    pointer_moved: bool,
}

impl EventEmitter<QuickLookEnded> for QuickLookView {}

impl Drop for QuickLookView {
    fn drop(&mut self) {
        for previewed in &self.files {
            if let State::Downloading(progress) = &previewed.state {
                progress.cancel();
            }
        }
    }
}

impl QuickLookView {
    fn turn(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.files.len();
        if count < 2 {
            return;
        }
        let step = if forward { 1 } else { count - 1 };
        self.shown = (self.shown + step) % count;
        self.list = UniformListScrollHandle::new();
        self.load_what_is_near(cx);
        cx.notify();
    }

    fn load_what_is_near(&mut self, cx: &mut Context<Self>) {
        let count = self.files.len();
        for index in [self.shown, self.shown + 1, self.shown + count - 1] {
            let index = index % count;
            let Previewed { file, state, .. } = &self.files[index];
            if !matches!(state, State::Waiting) {
                continue;
            }
            match file {
                LinkedFile::Here { path, .. } => self.load(index, path.clone(), cx),
                LinkedFile::OnItsHost(path) if index == self.shown => {
                    self.download(index, path.clone(), cx);
                }
                LinkedFile::OnItsHost(_) => {}
            }
        }
    }

    fn load(&mut self, index: usize, path: PathBuf, cx: &mut Context<Self>) {
        self.files[index].state = State::Loading;
        spawn_blocking_then(
            cx,
            move || load::load(&path),
            move |view, loaded, cx| {
                view.files[index].state = State::Shown(Rc::new(loaded));
                cx.notify();
            },
        );
    }

    fn download(&mut self, index: usize, path: String, cx: &mut Context<Self>) {
        let wanted = self.seen_in.terminal.upgrade().and_then(|terminal| {
            let file = RemoteFile {
                host: self.seen_in.host.clone()?,
                source: FileSource::Terminal(self.seen_in.terminal.clone()),
                path,
            };
            terminal.read(cx).wanted_file(&file, self.label.clone())
        });
        let Some(wanted) = wanted else {
            self.files[index].state = State::refused(PANE_CLOSED);
            return;
        };
        let progress = Arc::new(Progress::default());
        self.files[index].state = State::Downloading(progress.clone());
        self.follow_the_download(index, cx);
        spawn_blocking_then(
            cx,
            move || {
                let folder = load::copies_folder().ok_or_else(|| NO_CACHE.to_owned())?;
                load::delete_old_copies(&folder);
                wanted.fetch_into(&folder, &progress)
            },
            move |view, copied, cx| {
                match copied {
                    Ok(path) => view.load(index, path, cx),
                    Err(reason) => {
                        let reason = format!("Could not download it: {reason}");
                        view.files[index].state = State::refused(reason);
                    }
                }
                cx.notify();
            },
        );
    }

    fn follow_the_download(&self, index: usize, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REPAINT_PROGRESS).await;
                let is_arriving = this.update(cx, |view, cx| {
                    cx.notify();
                    matches!(view.files[index].state, State::Downloading(_))
                });
                if !is_arriving.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end(None, window, cx);
    }

    fn end(&mut self, opens: Option<LinkedFile>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(return_focus) = self.return_focus.take() {
            return_focus.focus(window, cx);
        }
        cx.emit(QuickLookEnded { opens });
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.files[self.shown].file.clone();
        self.end(Some(file), window, cx);
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close(window, cx),
            "enter" => self.open(window, cx),
            "left" => self.turn(false, cx),
            "right" => self.turn(true, cx),
            _ => {}
        }
        self.pointer_moved = false;
        cx.stop_propagation();
        cx.notify();
    }
}

impl PaneFlowApp {
    pub(crate) fn show_quick_look(
        &mut self,
        files: Vec<LinkedFile>,
        terminal: &Entity<TerminalView>,
        host: Option<String>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let app = cx.weak_entity();
        let terminal = terminal.downgrade();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = app.update(cx, |app, cx| {
                    app.open_quick_look(files, SeenIn { terminal, host }, window, cx);
                });
            });
        });
    }

    fn open_quick_look(
        &mut self,
        files: Vec<LinkedFile>,
        seen_in: SeenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            self.show_toast(NO_FILES, cx);
            return;
        }
        let return_focus = window.focused(cx);
        let label = seen_in
            .host
            .as_deref()
            .map(|host| self.host_label(host))
            .unwrap_or_default();
        let view = cx.new(|cx| {
            let mut view = QuickLookView {
                focus: cx.focus_handle(),
                return_focus,
                seen_in,
                label,
                files: files.into_iter().map(Previewed::of).collect(),
                shown: 0,
                list: UniformListScrollHandle::new(),
                pointer_moved: false,
            };
            view.load_what_is_near(cx);
            view
        });
        view.read(cx).focus.clone().focus(window, cx);
        cx.subscribe_in(&view, window, Self::quick_look_ended)
            .detach();
        self.quick_look = Some(view);
        cx.notify();
    }

    fn quick_look_ended(
        &mut self,
        view: &Entity<QuickLookView>,
        event: &QuickLookEnded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_look.take_if(|open| open == view);
        cx.notify();
        if let Some(file) = &event.opens {
            let SeenIn { terminal, host } = &view.read(cx).seen_in;
            let (terminal, host) = (terminal.clone(), host.clone());
            self.open_linked_file(file.clone(), terminal, host, window, cx);
        }
    }

    fn open_linked_file(
        &mut self,
        file: LinkedFile,
        terminal: WeakEntity<TerminalView>,
        host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, line, col) = match file {
            LinkedFile::Here { path, line, col } => (path, line, col),
            LinkedFile::OnItsHost(path) => {
                if let Some(host) = host {
                    let source = FileSource::Terminal(terminal);
                    self.open_remote_file(RemoteFile { host, source, path }, cx);
                }
                return;
            }
        };
        match (opens_in_the_app(&path), terminal.upgrade()) {
            (Some(HyperlinkSource::FilePath), Some(terminal)) => {
                self.open_markdown_in_pane(&terminal, path, cx);
            }
            (Some(HyperlinkSource::CodePath), Some(terminal)) => {
                let link = CodeLink {
                    path,
                    line,
                    col,
                    alternate: false,
                    window: window.window_handle(),
                };
                self.follow_code_link(&terminal, link, cx);
            }
            _ => self.open_in_its_app(path, cx),
        }
    }

    fn open_in_its_app(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        spawn_blocking_then(
            cx,
            move || (danger_of(&path.to_string_lossy()), path),
            |app, (danger, path), cx| match danger {
                Some(why) => {
                    let name = last_part(&path.to_string_lossy()).to_owned();
                    app.ask_before_opening(&name, why, Unopened::OfThisComputer(path), cx);
                }
                None => app.open_file_of_this_computer(path, cx),
            },
        );
    }
}
