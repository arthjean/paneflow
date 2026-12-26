use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::TestAppContext;
use paneflow_config::schema::OpenLinksInConfig;
use paneflow_git::fixture::LinkToAShare;

use super::Rig;
use crate::app::diff_dock::ClosedFileTab;
use crate::app::diff_dock::DiffDockTab;
use crate::terminal::TerminalEvent;

const REASON: &str =
    "This path is on your computer but leads to a network share, so Paneflow didn't open it.";

fn wait_until(rig: &mut Rig<'_>, what: &str, mut done: impl FnMut(&mut Rig<'_>) -> bool) {
    let deadline = Instant::now() + super::IPC_WAIT;
    while !done(rig) {
        assert!(Instant::now() < deadline, "{what} never happened");
        rig.cx.run_until_parked();
        std::thread::sleep(super::PUMP_INTERVAL);
    }
}

fn click_in_a_terminal(rig: &mut Rig<'_>, path: &Path, open_in: OpenLinksInConfig) {
    let name = rig.names()[0].1.clone();
    let terminal = rig.terminal(&name);
    rig.act(|app, window, cx| {
        let click = TerminalEvent::OpenCodePath {
            path: path.to_path_buf(),
            line: None,
            col: None,
            alternate: open_in != OpenLinksInConfig::default(),
            window: window.window_handle(),
        };
        app.handle_terminal_event(terminal, &click, cx);
    });
}

fn files_in_the_dock(rig: &mut Rig<'_>) -> Vec<PathBuf> {
    rig.act(|app, _, cx| {
        app.diff_dock
            .diff_tabs
            .iter()
            .filter_map(|tab| match tab {
                DiffDockTab::File(view) => Some(view.read(cx).path().to_path_buf()),
                _ => None,
            })
            .collect()
    })
}

fn reopen(rig: &mut Rig<'_>, path: &Path) {
    rig.act(|app, window, cx| {
        app.diff_dock.closed_files.record(ClosedFileTab {
            path: path.to_path_buf(),
            scroll_line: 0.0,
        });
        app.reopen_closed_diff_tab(window, cx);
    });
}

fn is_refused_without_a_visit(cx: &mut TestAppContext, open: impl FnOnce(&mut Rig<'_>, &Path)) {
    let planted = LinkToAShare::planted();
    let link = planted.at("main.rs");
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    let already = planted.share.visits();
    let visits = planted.share.visits_during(|| {
        open(&mut rig, &link);
        wait_until(&mut rig, "an answer to the click", |rig| {
            planted.share.visits() > already
                || !rig.toasts().is_empty()
                || !files_in_the_dock(rig).is_empty()
        });
    });
    assert_eq!((visits, rig.toasts()), (0, vec![REASON.to_owned()]));
    assert!(files_in_the_dock(&mut rig).is_empty());
}

fn opens_a_local_link_in_the_dock(cx: &mut TestAppContext, open: impl FnOnce(&mut Rig<'_>, &Path)) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("main.rs");
    let link = folder.path().join("link.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    std::os::windows::fs::symlink_file(&file, &link).unwrap();
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    open(&mut rig, &link);
    wait_until(&mut rig, "the file in the dock", |rig| {
        files_in_the_dock(rig) == [link.clone()]
    });
    assert!(rig.toasts().is_empty());
}

fn use_an_editor_that_only_reads_the_file() {
    super::assert_isolated_home();
    let system = std::env::var("SystemRoot").unwrap();
    unsafe { std::env::set_var("VISUAL", format!(r"{system}\System32\sort.exe")) };
}

#[gpui::test]
fn pin_a_terminal_link_to_the_dock_never_visits_a_hidden_share(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_terminal_link_to_the_dock_never_visits_a_hidden_share) {
        return;
    }
    is_refused_without_a_visit(cx, |rig, link| {
        click_in_a_terminal(rig, link, OpenLinksInConfig::Dock);
    });
}

#[gpui::test]
fn pin_a_terminal_link_to_an_editor_never_visits_a_hidden_share(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_terminal_link_to_an_editor_never_visits_a_hidden_share) {
        return;
    }
    use_an_editor_that_only_reads_the_file();
    is_refused_without_a_visit(cx, |rig, link| {
        click_in_a_terminal(rig, link, OpenLinksInConfig::ExternalEditor);
    });
}

#[gpui::test]
fn pin_reopening_a_closed_file_never_visits_a_hidden_share(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_reopening_a_closed_file_never_visits_a_hidden_share) {
        return;
    }
    is_refused_without_a_visit(cx, reopen);
}

#[gpui::test]
fn pin_a_local_link_still_opens_from_a_terminal(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_local_link_still_opens_from_a_terminal) {
        return;
    }
    opens_a_local_link_in_the_dock(cx, |rig, link| {
        click_in_a_terminal(rig, link, OpenLinksInConfig::Dock);
    });
}

#[gpui::test]
fn pin_a_local_link_still_reopens(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_local_link_still_reopens) {
        return;
    }
    opens_a_local_link_in_the_dock(cx, reopen);
}

#[gpui::test]
fn pin_an_editor_still_gets_folders_local_links_and_named_shares(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_an_editor_still_gets_folders_local_links_and_named_shares) {
        return;
    }
    use_an_editor_that_only_reads_the_file();
    let planted = LinkToAShare::planted();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("main.rs");
    let link = folder.path().join("link.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    std::os::windows::fs::symlink_file(&file, &link).unwrap();
    let mut rig = Rig::mount(cx);
    rig.workspace("alpha");
    for path in [&link, folder.path()] {
        let started = rig.programs_spawned_during(|rig| {
            let before = paneflow_process::spawned_programs().len();
            click_in_a_terminal(rig, path, OpenLinksInConfig::ExternalEditor);
            wait_until(rig, "the editor starting", |_| {
                paneflow_process::spawned_programs().len() > before
            });
        });
        assert!(started[0].contains("sort"), "{started:?}");
    }
    let named = PathBuf::from(planted.share.path().replace('/', r"\"));
    let already = planted.share.visits();
    let visits = planted.share.visits_during(|| {
        click_in_a_terminal(&mut rig, &named, OpenLinksInConfig::ExternalEditor);
        wait_until(&mut rig, "the editor reading the share", |_| {
            planted.share.visits() > already
        });
    });
    assert!(visits > 0);
    assert!(rig.toasts().is_empty());
}
