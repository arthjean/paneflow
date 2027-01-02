use gpui::Platform as _;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, ClipboardItem, Entity, TestAppContext, px, size};
use paneflow_host::client_key::Chord;

use super::Rig;
use crate::terminal::TerminalView;
use crate::terminal::view::{SharedTerminal, echo_through, select_word, selected_text};
use crate::workspace::{Workspace, next_workspace_id_in};

const PATIENCE: Duration = Duration::from_secs(120);

const COPY: &str = if cfg!(target_os = "macos") {
    "cmd-c"
} else {
    "ctrl-shift-c"
};

const BOUND_TO_ANOTHER_ACTION: &str = "ctrl-alt-shift-n";

const WITHOUT_EFFECT: &str = "cmd-shift-y";

const INIT_LUA: &str = "paneflow.bind('ctrl-alt-shift-n', 'focus_left')\n";

fn pump_until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut Rig) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        rig.cx.run_until_parked_with_frame();
        if done(rig) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn clipboard(rig: &mut Rig) -> Option<String> {
    rig.cx
        .platform()
        .read_clipboard(gpui::ClipboardKind::Standard)
        .and_then(|item| item.text())
}

fn copies(rig: &mut Rig, terminal: &Entity<TerminalView>, word: &str, after: &str) {
    rig.cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        ClipboardItem::new_string("changed since".to_owned()),
    );
    rig.cx.simulate_keystrokes(COPY);
    pump_until(
        rig,
        &format!("{COPY} copying the selection {after}"),
        |rig| clipboard(rig).as_deref() == Some(word),
    );
    assert_eq!(
        selected_text(terminal, &mut rig.cx).as_deref(),
        Some(word),
        "the selection stays lit after its copy"
    );
}

#[gpui::test]
fn pin_the_copy_key_copies_the_selection_and_only_a_key_sent_to_the_program_clears_it(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_the_copy_key_copies_the_selection_and_only_a_key_sent_to_the_program_clears_it,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(paneflow_home::init_lua_path_in(&home), INIT_LUA).expect("init.lua");
    let shared = SharedTerminal::start_in(&home);
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let (surface, session) = shared.surface();
    let viewer = shared.window_viewer(surface, session);
    let terminal = rig.act(move |app, window, cx| {
        let ws_id = next_workspace_id_in(None);
        let terminal = cx.new(|cx| viewer(ws_id, cx));
        let pane = app.create_pane(terminal.clone(), ws_id, cx);
        let idx = app.add_workspace_in(Workspace::with_id(ws_id, "shared", pane), None, cx);
        app.select_workspace_through_model(idx, cx);
        app.focus_active_pane(window, cx);
        terminal
    });
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.simulate_resize(size(px(1200.0), px(800.0)));
    SharedTerminal::wait_attached(&terminal, &mut rig.cx);
    rig.act(|app, _, _| app.start_lua_config_stream());
    let binds = |app: &crate::PaneFlowApp, key: &str| {
        let chord = Chord::parse(key).expect("a chord");
        app.lua_config.shortcuts.binding(chord, &[]).is_some()
    };
    pump_until(&mut rig, "the server keymap reaching the window", |rig| {
        rig.act(|app, _, _| {
            app.lua_config_reachable()
                && app.shortcut_for_action("terminal_copy").is_some()
                && binds(app, BOUND_TO_ANOTHER_ACTION)
        })
    });
    assert!(!rig.act(|app, _, _| binds(app, WITHOUT_EFFECT)));
    echo_through(&terminal, &mut rig.cx, "PF_SELECTED");

    select_word(&terminal, &mut rig.cx, "PF_SELECTED");
    copies(&mut rig, &terminal, "PF_SELECTED", "made by hand");

    rig.cx.simulate_keystrokes(BOUND_TO_ANOTHER_ACTION);
    copies(
        &mut rig,
        &terminal,
        "PF_SELECTED",
        "after a shortcut bound to another action",
    );

    rig.cx.simulate_keystrokes(WITHOUT_EFFECT);
    copies(
        &mut rig,
        &terminal,
        "PF_SELECTED",
        "after a key that writes nothing to the program",
    );

    for typed in ["q", "left"] {
        select_word(&terminal, &mut rig.cx, "PF_SELECTED");
        rig.cx.simulate_keystrokes(typed);
        pump_until(
            &mut rig,
            &format!("{typed} clearing the selection"),
            |rig| selected_text(&terminal, &mut rig.cx).is_none(),
        );
    }

    let named_only_once_printed = if cfg!(windows) {
        "echo PF_BOT^TOM\r"
    } else {
        "echo PF_BOT''TOM\r"
    };
    let filler = "echo PF_FILLER\r".repeat(60) + named_only_once_printed;
    terminal.update(&mut rig.cx, |view, _| {
        let _ = view.terminal.write_to_pty(filler.into_bytes());
    });
    pump_until(&mut rig, "the word leaving the screen", |rig| {
        terminal
            .read_with(&rig.cx, |view, _| {
                view.terminal.session_backend().select_all_text()
            })
            .is_some_and(|text| text.contains("PF_BOTTOM"))
    });
    terminal.read_with(&rig.cx, |view, _| {
        let _ = view.terminal.session_backend().scroll_to_viewport_row(0);
    });
    select_word(&terminal, &mut rig.cx, "PF_SELECTED");
    let place = |rig: &mut Rig| {
        terminal.read_with(&rig.cx, |view, _| {
            let backend = view.terminal.session_backend();
            let metrics = backend.grid_metrics();
            metrics.topmost_line.0 + metrics.display_offset as i32
        })
    };
    let copied_from = place(&mut rig);
    copies(&mut rig, &terminal, "PF_SELECTED", "made in the history");
    assert_eq!(place(&mut rig), copied_from, "the copy keeps its place");
    terminal.read_with(&rig.cx, |view, _| {
        view.terminal.session_backend().scroll_to_bottom();
    });
    pump_until(&mut rig, "the selection leaving the screen", |rig| {
        terminal.read_with(&rig.cx, |view, _| {
            !view.terminal.session_backend().has_selection()
        })
    });
    assert_eq!(
        selected_text(&terminal, &mut rig.cx).as_deref(),
        Some("PF_SELECTED")
    );
    rig.cx.simulate_keystrokes("w");
    pump_until(
        &mut rig,
        "w clearing the selection left in the history",
        |rig| selected_text(&terminal, &mut rig.cx).is_none(),
    );

    rig.act(|app, _, cx| {
        app.workspaces.clear();
        cx.notify();
    });
    drop(terminal);
    rig.cx.run_until_parked_with_frame();
    crate::control_link::forget(&endpoint);
    shared.stop();
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(&home));
    let _ = std::fs::remove_file(home.join("paneflow.json"));
}
