use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::*;
use crate::app::notifications::ToastAction;
use crate::app::remote_files::FakeDownloads;
use crate::terminal::LinkedFile;

pub(super) struct Downloads {
    folder: tempfile::TempDir,
    pub(super) fake: FakeDownloads,
}

impl Downloads {
    pub(super) fn of(lab: &mut Lab) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let fake = FakeDownloads {
            folder: folder.path().to_path_buf(),
            ..Default::default()
        };
        let shown = fake.clone();
        lab.cx.update(|_, cx| cx.set_global(shown));
        Self { folder, fake }
    }

    fn copy(&self, name: &str) -> PathBuf {
        self.folder.path().join("Paneflow").join("Lab").join(name)
    }

    pub(super) fn opened(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.fake.opened.lock().unwrap())
    }

    fn kept(&self) -> usize {
        std::fs::read_dir(self.copy("")).map_or(0, Iterator::count)
    }
}

fn save_a_minute_ago(path: &Path, text: &str, minutes: u64) {
    std::fs::write(path, text).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    let date = SystemTime::now() - Duration::from_secs(60 * minutes);
    file.set_modified(date).unwrap();
}

impl Lab {
    fn follow(&mut self, path: &Path) {
        let pane = self.shown_panes()[0];
        let path = path.to_string_lossy().into_owned();
        self.terminal_of(pane).update(&mut self.cx, |_, cx| {
            cx.emit(TerminalEvent::OpenRemoteFile(path))
        });
    }

    fn said(&mut self, start: &str) -> Vec<ToastAction> {
        self.pump(start, |app, _| {
            app.toast
                .iter()
                .any(|toast| toast.message.starts_with(start))
        });
        self.app.update(&mut self.cx, |app, cx| {
            let actions = app.toast.as_ref().unwrap().actions.clone();
            app.dismiss_toast(cx);
            actions
        })
    }
}

#[gpui::test]
fn a_file_of_the_host_opens_from_one_copy_until_that_copy_is_edited(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_file_of_the_host_opens_from_one_copy_until_that_copy_is_edited) {
        return;
    }
    let mut lab = Lab::open(cx);
    let downloads = Downloads::of(&mut lab);
    let there = lab.home.path().join("notes.txt");
    let copy = downloads.copy("notes.txt");
    let opened = "Opened a copy of “notes.txt”";

    save_a_minute_ago(&there, "one", 3);
    for _ in 0..2 {
        lab.follow(&there);
        let actions = lab.said(opened);
        assert!(actions == [ToastAction::ShowInFolder(copy.clone())]);
        assert_eq!(downloads.opened(), std::slice::from_ref(&copy));
        assert_eq!(std::fs::read(&copy).unwrap(), b"one");
        assert_eq!(downloads.kept(), 1);
    }
    #[cfg(windows)]
    {
        let mut mark = copy.clone().into_os_string();
        mark.push(":Zone.Identifier");
        assert!(std::fs::read_to_string(mark).unwrap().contains("ZoneId=3"));
    }

    save_a_minute_ago(&there, "a second version", 2);
    lab.follow(&there);
    lab.said(opened);
    assert_eq!(downloads.opened(), std::slice::from_ref(&copy));
    assert_eq!(std::fs::read(&copy).unwrap(), b"a second version");
    assert_eq!(downloads.kept(), 1);

    std::fs::write(&copy, "my own edits").unwrap();
    lab.follow(&there);
    lab.said("Opened a copy of “notes (2).txt”");
    assert_eq!(downloads.opened(), [downloads.copy("notes (2).txt")]);
    assert_eq!(std::fs::read(&copy).unwrap(), b"my own edits");

    std::fs::remove_file(&there).unwrap();
    lab.follow(&there);
    lab.said("Could not download “notes.txt”\n");
    assert!(downloads.opened().is_empty());
    assert_eq!(downloads.kept(), 2);
    lab.leave();
}

impl Lab {
    fn quick_look(&mut self, paths: &[&Path]) {
        let pane = self.shown_panes()[0];
        let files = paths
            .iter()
            .map(|path| LinkedFile::OnItsHost(path.to_string_lossy().into_owned()))
            .collect();
        let terminal = self.terminal_of(pane);
        self.cx.update(|window, cx| {
            let window = window.window_handle();
            terminal.update(cx, |_, cx| {
                cx.emit(TerminalEvent::QuickLook { files, window })
            });
        });
    }

    fn previews(&mut self, said: &[&str]) {
        self.pump(&said.join(", "), |app, cx| {
            app.quick_look
                .as_ref()
                .is_some_and(|view| view.read(cx).told() == said)
        });
    }
}

#[gpui::test]
fn quick_look_shows_files_of_the_host_and_opens_the_one_on_view(cx: &mut TestAppContext) {
    if ran_in_its_own_home(quick_look_shows_files_of_the_host_and_opens_the_one_on_view) {
        return;
    }
    let mut lab = Lab::open(cx);
    let downloads = Downloads::of(&mut lab);
    let pane = lab.shown_panes()[0];
    lab.click_into(pane);
    let typed_into = lab.focused();
    let notes = lab.home.path().join("notes.txt");
    let gone = lab.home.path().join("gone.txt");
    std::fs::write(&notes, "one\ntwo").unwrap();

    lab.quick_look(&[]);
    lab.said("There are no file links on screen to preview.");

    lab.quick_look(&[&notes, &gone]);
    lab.previews(&[
        "notes.txt",
        "1 of 2",
        "TXT text",
        "2 lines",
        "7 bytes",
        "Remote",
    ]);
    assert!(lab.focused() != typed_into);
    lab.cx.simulate_keystrokes("right");
    lab.pump("the missing file", |app, cx| {
        let told = app.quick_look.as_ref().unwrap().read(cx).refusal();
        told.is_some_and(|reason| reason.starts_with("Could not download it: "))
    });
    lab.cx.simulate_keystrokes("right");
    lab.previews(&[
        "notes.txt",
        "1 of 2",
        "TXT text",
        "2 lines",
        "7 bytes",
        "Remote",
    ]);
    assert_eq!(downloads.kept(), 0);

    lab.cx.simulate_keystrokes("enter");
    lab.said("Opened a copy of “notes.txt”");
    assert_eq!(downloads.opened(), [downloads.copy("notes.txt")]);
    assert!(
        lab.app
            .read_with(&lab.cx, |app, _| app.quick_look.is_none())
    );
    assert!(lab.focused() == typed_into);
    lab.leave();
}

#[gpui::test]
fn a_file_that_could_run_waits_for_a_second_click(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_file_that_could_run_waits_for_a_second_click) {
        return;
    }
    let mut lab = Lab::open(cx);
    let downloads = Downloads::of(&mut lab);
    let there = lab.home.path().join("page.html");
    save_a_minute_ago(&there, "<p>", 1);
    lab.follow(&there);
    let actions = lab.said("“page.html” was not opened\nOpening it could run its code");
    assert_eq!(downloads.kept(), 0);
    let [ToastAction::OpenAnyway(unopened)] = &actions[..] else {
        panic!("no way to open it");
    };
    lab.app
        .update(&mut lab.cx, |app, cx| app.open_anyway(unopened.clone(), cx));
    lab.said("Opened a copy of “page.html”");
    assert_eq!(downloads.opened(), [downloads.copy("page.html")]);
    lab.leave();
}

#[gpui::test]
fn a_file_asked_of_a_host_you_disconnect_is_not_opened(cx: &mut TestAppContext) {
    if ran_in_its_own_home(a_file_asked_of_a_host_you_disconnect_is_not_opened) {
        return;
    }
    let mut lab = Lab::open(cx);
    let downloads = Downloads::of(&mut lab);
    let there = lab.home.path().join("notes.txt");
    save_a_minute_ago(&there, "one", 1);
    let pane = lab.shown_panes()[0];
    let terminal = lab.terminal_of(pane);
    let app = lab.app.clone();
    lab.cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let file = crate::app::remote_files::RemoteFile {
                host: LAB.into(),
                source: crate::app::remote_files::FileSource::Terminal(terminal.downgrade()),
                path: there.to_string_lossy().into_owned(),
            };
            app.open_remote_file(file, cx);
            assert_eq!(app.remote_hosts.arriving.len(), 1);
            let wake = app.app_wake.clone();
            app.remote_hosts.toggle(LAB, wake);
        });
    });
    lab.pump("the end of the download", |app, _| {
        app.remote_hosts.arriving.is_empty()
    });
    assert!(downloads.opened().is_empty());
    let said = lab.app.read_with(&lab.cx, |app, _| app.toast_messages());
    assert_eq!(said, Vec::<String>::new());
    lab.leave();
}
