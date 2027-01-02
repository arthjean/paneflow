use gpui::Platform as _;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, TestAppContext,
    VisualTestContext, point, px, size,
};
use paneflow_layout::{Node, Op};

use super::Rig;
use crate::pane::PaneSurface;
use crate::pane_drag::DropEdge;
use crate::pane_group::PaneGroup;
use crate::terminal::TerminalView;
use crate::terminal::view::{
    SharedTerminal, counting_endpoint, echo_through, enter_the_alternate_screen, redraw,
    requested_grid, shown_grid, shows,
};
use crate::workspace::{Workspace, next_workspace_id_in};
use crate::{ClosePane, SplitVertically};

const MOTION: Duration = Duration::from_millis(250);
const PATIENCE: Duration = Duration::from_secs(30);

fn mount(
    cx: &mut TestAppContext,
) -> (Rig, SharedTerminal, Entity<TerminalView>, Entity<PaneGroup>) {
    let mut rig = Rig::mount_rendered(cx);
    let shared = SharedTerminal::start();
    let build = shared.viewer();
    let (terminal, pane) = rig.act(move |app, window, cx| {
        crate::ui_primitives::set_reduce_motion(false, cx);
        let ws_id = next_workspace_id_in(None);
        let terminal = cx.new(|cx| build(ws_id, cx));
        let pane = app.create_pane(terminal.clone(), ws_id, cx);
        let idx = app.add_workspace_in(Workspace::with_id(ws_id, "shared", pane.clone()), None, cx);
        app.select_workspace_through_model(idx, cx);
        app.focus_active_pane(window, cx);
        (terminal, pane)
    });
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.simulate_resize(size(px(1200.0), px(800.0)));
    SharedTerminal::wait_attached(&terminal, &mut rig.cx);
    play(&mut rig.cx);
    (rig, shared, terminal, pane)
}

fn play(cx: &mut VisualTestContext) {
    let until = Instant::now() + MOTION;
    while Instant::now() < until {
        redraw(cx);
        cx.run_until_parked_with_frame();
        std::thread::sleep(Duration::from_millis(16));
    }
    redraw(cx);
    cx.run_until_parked_with_frame();
}

fn the_other_client_owns(
    shared: &SharedTerminal,
    terminal: &Entity<TerminalView>,
    cx: &mut VisualTestContext,
    marker: &str,
    what: &str,
) {
    echo_through(terminal, cx, marker);
    assert_eq!(
        shared.current_owner(),
        shared.owner_link.client_id(),
        "{what}"
    );
}

fn server_applies(rig: &mut Rig, op: impl FnOnce(&paneflow_layout::State) -> Op) {
    rig.act(|app, _, cx| {
        let mut server = app.layout.model().clone();
        let op = op(server.state());
        server.apply(op, 0).expect("the server applies the op");
        app.reconcile_layout(server.snapshot(), cx);
    });
}

fn click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
}

fn dispatch_from_a_script(rig: &mut Rig, name: &str) {
    let reply = rig.act(|app, _, cx| app.client_dispatch_action_reply(name.to_owned(), cx));
    let crate::app::ipc_handler::IpcReply::Async(dispatched) = reply else {
        panic!("{name} is not a scripted action");
    };
    dispatched.detach();
    play(&mut rig.cx);
}

fn watch_window_bounds(rig: &mut Rig) {
    let app = rig.app.clone();
    rig.cx.update(|window, cx| {
        app.update(cx, |_, cx| {
            cx.observe_window_bounds(window, |app, window, cx| {
                app.note_window_bounds(window, cx);
            })
            .detach();
        });
    });
}

const MOVE_LEFT_LUA: &str = "paneflow.action{ name = 'move_left', title = 'Move left', category = 'Dev',\n\
  run = function() paneflow.client.queue('focus_left') end }\n\
paneflow.bind('ctrl-alt-shift-n', 'move_left')\n";

const MOVE_LEFT: &str = "ctrl-alt-shift-n";

const NEXT_TAB_LUA: &str = "paneflow.bind('cmd-]', 'next_tab')\n";

const NEXT_TAB_KEYS: [&str; 2] = [
    if cfg!(target_os = "macos") {
        "cmd-]"
    } else {
        "ctrl-]"
    },
    "cmd-]",
];

fn focus_reaches(rig: &mut Rig, target: &Entity<PaneGroup>, what: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        rig.cx.run_until_parked_with_frame();
        if rig.cx.update(|window, cx| {
            target
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        }) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never focused its pane");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click_on(rig: &mut Rig, selector: &'static str) {
    let bounds = rig
        .cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is placed"));
    click(&mut rig.cx, bounds.center());
}

fn act_from_outside(rig: &mut Rig, home: &std::path::Path, window: u64) {
    let endpoint = paneflow_home::host_endpoint_path(home);
    let params = serde_json::json!({"action": "focus_left", "window_id": window});
    let acted = std::thread::spawn(move || {
        let outside = paneflow_wire::link::Link::open(
            &endpoint,
            paneflow_wire::link::LinkHello::new("cli", "paneflow-test", "test"),
            |_, _| {},
        )
        .expect("another client connects");
        let _ = outside.call("client.action", params, PATIENCE);
        outside.close();
    });
    let deadline = Instant::now() + PATIENCE;
    while !acted.is_finished() {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        rig.cx.run_until_parked_with_frame();
        assert!(Instant::now() < deadline, "client.action never answered");
        std::thread::sleep(Duration::from_millis(10));
    }
    acted.join().expect("the other client");
    for _ in 0..10 {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        rig.cx.run_until_parked_with_frame();
    }
}

fn pump_until(rig: &mut Rig, what: &str, done: impl Fn(&crate::PaneFlowApp) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        if rig.act(|app, _, _| done(app)) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn finish(mut rig: Rig, shared: SharedTerminal, terminal: Entity<TerminalView>) {
    rig.act(|app, _, cx| {
        app.workspaces.clear();
        cx.notify();
    });
    drop(terminal);
    rig.cx.run_until_parked_with_frame();
    shared.stop();
}

#[gpui::test]
fn pin_a_split_and_an_animated_close_leave_a_terminal_another_client_owns(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_split_and_an_animated_close_leave_a_terminal_another_client_owns,
    ) {
        return;
    }
    let (mut rig, mut shared, terminal, _pane) = mount(cx);
    shared.take_at(77, 19);
    let whole = requested_grid(&terminal, &mut rig.cx);

    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
    play(&mut rig.cx);
    assert_ne!(
        requested_grid(&terminal, &mut rig.cx),
        whole,
        "the split shrinks the pane"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_SPLIT",
        "a split that shrinks the pane does not take the terminal",
    );

    rig.act(|app, window, cx| app.handle_close_pane(&ClosePane, window, cx));
    play(&mut rig.cx);
    assert_eq!(
        requested_grid(&terminal, &mut rig.cx),
        whole,
        "closing the new pane gives the space back"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_CLOSED",
        "an animated close that grows and focuses the pane does not take the terminal",
    );
    assert_eq!(
        shown_grid(&terminal, &mut rig.cx),
        (77, 19),
        "the pane keeps showing the owner's grid"
    );
    finish(rig, shared, terminal);
}

#[gpui::test]
fn pin_a_scripted_focus_or_a_remote_layout_op_leaves_a_terminal_another_client_owns(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_scripted_focus_or_a_remote_layout_op_leaves_a_terminal_another_client_owns,
    ) {
        return;
    }
    let (mut rig, mut shared, terminal, pane) = mount(cx);
    watch_window_bounds(&mut rig);
    rig.act(|app, window, cx| app.handle_split_v(&SplitVertically, window, cx));
    play(&mut rig.cx);
    shared.take_at(77, 19);
    let ours = rig
        .cx
        .update(|_, cx| rig.app.read(cx).layout_pane_id(&pane))
        .expect("the pane has a model id");
    let half = requested_grid(&terminal, &mut rig.cx);

    server_applies(&mut rig, |state| {
        let (ws, tab) = state.find_slot(ours).expect("the pane is placed");
        let Some(Node::Split(split)) = state.workspaces[ws].tabs[tab].root.as_ref() else {
            panic!("the tab holds a split");
        };
        Op::SetRatios {
            split: split.id,
            ratios: vec![0.3, 0.7],
        }
    });
    play(&mut rig.cx);
    assert_ne!(
        requested_grid(&terminal, &mut rig.cx),
        half,
        "the remote op resizes the pane"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_REMOTE_RESIZE",
        "a remote layout op that resizes the pane does not take the terminal",
    );

    server_applies(&mut rig, |_| Op::FocusPane { pane: ours });
    play(&mut rig.cx);
    assert!(
        rig.cx
            .update(|window, cx| pane.read(cx).focus_handle(cx).contains_focused(window, cx)),
        "the scripted focus reaches the pane"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_SCRIPTED_FOCUS",
        "surface.focus from a script does not take the terminal",
    );
    assert_eq!(
        shown_grid(&terminal, &mut rig.cx),
        (77, 19),
        "the pane keeps showing the owner's grid"
    );

    rig.cx.simulate_resize(size(px(1100.0), px(760.0)));
    play(&mut rig.cx);
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_RESIZED_BEFORE_ANY_INPUT",
        "a window resize before any user input in the window does not take the terminal",
    );

    let ours_focused = |rig: &mut Rig| {
        rig.cx
            .update(|window, cx| pane.read(cx).focus_handle(cx).contains_focused(window, cx))
    };
    dispatch_from_a_script(&mut rig, "focus_right");
    assert!(
        !ours_focused(&mut rig),
        "a scripted focus_right leaves the pane"
    );
    dispatch_from_a_script(&mut rig, "focus_left");
    assert!(
        ours_focused(&mut rig),
        "a scripted focus_left comes back to the pane"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_SCRIPTED_FOCUS_LEFT",
        "client.dispatch_action focus_left does not take the terminal",
    );

    rig.cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        gpui::ClipboardItem::new_string("PF_SCRIPTED_PASTE ".to_owned()),
    );
    dispatch_from_a_script(&mut rig, "terminal_paste");
    shows(&terminal, &mut rig.cx, "PF_SCRIPTED_PASTE");
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_AFTER_THE_SCRIPTED_PASTE",
        "client.dispatch_action terminal_paste does not take the terminal",
    );

    enter_the_alternate_screen(&terminal, &mut rig.cx);
    dispatch_from_a_script(&mut rig, "scroll_page_up");
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_AFTER_THE_SCRIPTED_PAGE_UP",
        "client.dispatch_action scroll_page_up in the alternate screen does not take the terminal",
    );
    rig.act(|_, window, cx| window.dispatch_action(Box::new(crate::ScrollPageUp), cx));
    play(&mut rig.cx);
    shared.viewer_owns("the same page up from the user takes the terminal");
    finish(rig, shared, terminal);
}

#[gpui::test]
fn pin_a_key_a_click_a_pane_switch_a_divider_drag_and_a_window_resize_take_the_terminal(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_key_a_click_a_pane_switch_a_divider_drag_and_a_window_resize_take_the_terminal,
    ) {
        return;
    }
    let (mut rig, mut shared, terminal, pane) = mount(cx);
    watch_window_bounds(&mut rig);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(paneflow_home::init_lua_path_in(&home), MOVE_LEFT_LUA).expect("init.lua");
    let keymap = crate::test_server::TestServer::start(&home);
    rig.act(|app, _, _| app.start_lua_config_stream());
    pump_until(&mut rig, "the server keymap reaching the window", |app| {
        app.lua_config_reachable()
            && app.shortcut_for_action("focus_left").is_some()
            && paneflow_host::client_key::Chord::parse(MOVE_LEFT)
                .is_some_and(|chord| app.lua_config.shortcuts.binding(chord, &[]).is_some())
    });
    let notes = home.join("notes.md");
    std::fs::write(&notes, "# Notes\n").expect("a note");
    let beside = pane.clone();
    let note = rig.act(move |app, _, cx| {
        let workspace = app.active_workspace().expect("the workspace").id;
        let view = cx.new(|cx| crate::markdown::MarkdownView::open(notes, cx));
        let note =
            app.create_pane_with_existing_surface(PaneSurface::Markdown(view), workspace, cx);
        assert!(app.split_with_pane_through_model(&beside, DropEdge::Right, &note, cx));
        note
    });
    play(&mut rig.cx);
    focus_reaches(&mut rig, &note, "the note pane");

    shared.take();
    rig.act(|_, window, cx| window.dispatch_action(Box::new(crate::FocusLeft), cx));
    focus_reaches(&mut rig, &pane, "the focus-left command");
    play(&mut rig.cx);
    shared.viewer_owns("the focus-left command of the user takes the terminal it focuses");

    click_on(&mut rig, "layout-child-1");
    focus_reaches(&mut rig, &note, "a click on the note");
    shared.take();
    rig.cx.simulate_keystrokes(MOVE_LEFT);
    focus_reaches(&mut rig, &pane, "a Lua action queueing focus_left");
    play(&mut rig.cx);
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_AFTER_A_LUA_FOCUS",
        "a Lua action that queues focus_left does not take the terminal",
    );

    click_on(&mut rig, "layout-child-1");
    focus_reaches(&mut rig, &note, "a click on the note");
    let window = rig
        .cx
        .update(|window, _| window.window_handle().window_id().as_u64());
    act_from_outside(&mut rig, &home, window);
    play(&mut rig.cx);
    assert!(
        rig.cx
            .update(|window, cx| note.read(cx).focus_handle(cx).contains_focused(window, cx)),
        "another client's client.action naming this window does not move its focus"
    );
    the_other_client_owns(
        &shared,
        &terminal,
        &mut rig.cx,
        "PF_AFTER_A_CLI_FOCUS",
        "another client's client.action naming this window does not take the terminal",
    );
    rig.cx.simulate_keystrokes(MOVE_LEFT);
    focus_reaches(&mut rig, &pane, "a Lua action queueing focus_left");

    shared.take();
    rig.cx.simulate_keystrokes("enter");
    shared.viewer_owns("a key typed in the pane takes the terminal");

    shared.take();
    let pane = rig
        .cx
        .debug_bounds("layout-child-0")
        .expect("the shared pane is placed first");
    click(&mut rig.cx, pane.center());
    shared.viewer_owns("a click in the pane takes the terminal");

    shared.take();
    let divider = rig
        .cx
        .debug_bounds("layout-divider-0")
        .expect("the split has a divider")
        .center();
    rig.cx
        .simulate_mouse_down(divider, MouseButton::Left, Modifiers::default());
    let dragged = point(divider.x + px(80.0), divider.y);
    rig.cx
        .simulate_mouse_move(dragged, Some(MouseButton::Left), Modifiers::default());
    rig.cx
        .simulate_mouse_up(dragged, MouseButton::Left, Modifiers::default());
    play(&mut rig.cx);
    shared.viewer_owns("dragging the divider takes the terminal");

    shared.take();
    rig.cx.simulate_resize(size(px(1100.0), px(760.0)));
    play(&mut rig.cx);
    shared.viewer_owns("resizing the focused window takes the terminal");

    shared.take_still_on_its_way_to_the_viewer();
    rig.cx.simulate_resize(size(px(1000.0), px(700.0)));
    play(&mut rig.cx);
    shared.viewer_owns(
        "resizing the focused window takes the terminal while another client's take is on its way",
    );
    finish(rig, shared, terminal);
    keymap.stop();
    std::fs::remove_file(paneflow_home::init_lua_path_in(&home)).expect("init.lua");
}

#[gpui::test]
fn pin_keys_typed_in_a_terminal_take_the_terminal_their_server_action_brings_into_view(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_keys_typed_in_a_terminal_take_the_terminal_their_server_action_brings_into_view,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(paneflow_home::init_lua_path_in(&home), NEXT_TAB_LUA).expect("init.lua");
    let mut shared = SharedTerminal::start_in(&home);
    let (other_tab, other_session) = shared.open_tab();
    let viewer = shared.viewer();
    let in_other_tab = shared.window_viewer(other_tab, other_session);
    let (terminal, pane, typing, typing_pane) = rig.act(move |app, window, cx| {
        crate::ui_primitives::set_reduce_motion(false, cx);
        let ws_id = next_workspace_id_in(None);
        let terminal = cx.new(|cx| viewer(ws_id, cx));
        let pane = app.create_pane(terminal.clone(), ws_id, cx);
        let idx = app.add_workspace_in(Workspace::with_id(ws_id, "shared", pane.clone()), None, cx);
        app.select_workspace_through_model(idx, cx);
        let typing = cx.new(|cx| in_other_tab(ws_id, cx));
        let typing_pane = app.create_pane(typing.clone(), ws_id, cx);
        assert!(app.split_with_pane_through_model(&pane, DropEdge::Right, &typing_pane, cx));
        app.focus_active_pane(window, cx);
        (terminal, pane, typing, typing_pane)
    });
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.simulate_resize(size(px(1200.0), px(800.0)));
    SharedTerminal::wait_attached(&terminal, &mut rig.cx);
    SharedTerminal::wait_attached(&typing, &mut rig.cx);
    rig.act(|app, _, _| app.start_lua_config_stream());
    pump_until(&mut rig, "the server keymap reaching the window", |app| {
        app.lua_config_reachable()
            && NEXT_TAB_KEYS.iter().all(|key| {
                paneflow_host::client_key::Chord::parse(key)
                    .and_then(|chord| app.lua_config.shortcuts.binding(chord, &[]))
                    .is_some_and(|row| row.binding.action == "next_tab")
            })
    });
    play(&mut rig.cx);
    focus_reaches(&mut rig, &typing_pane, "the pane of the other tab");

    for (round, key) in NEXT_TAB_KEYS.into_iter().enumerate() {
        if round > 0 {
            shared.act("next_tab");
        }
        shared.take();
        rig.cx.simulate_keystrokes(key);
        let deadline = Instant::now() + PATIENCE;
        loop {
            rig.act(|app, _, cx| app.process_lua_config_frames(cx));
            rig.cx.run_until_parked_with_frame();
            if shared.viewer_owns_now() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the next_tab key {key} typed in a terminal takes the terminal the server brings into view"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let shared_pane = pane.clone();
    let (beside_surface, beside_session) = shared.split_beside();
    let beside = shared.window_viewer(beside_surface, beside_session);
    let typing_beside = rig.act(move |app, _, cx| {
        let workspace = app.active_workspace().expect("the workspace").id;
        let typing = cx.new(|cx| beside(workspace, cx));
        let typing_pane = app.create_pane(typing.clone(), workspace, cx);
        assert!(app.split_with_pane_through_model(&shared_pane, DropEdge::Right, &typing_pane, cx));
        (typing, typing_pane)
    });
    SharedTerminal::wait_attached(&typing_beside.0, &mut rig.cx);
    play(&mut rig.cx);
    focus_reaches(&mut rig, &typing_beside.1, "the pane beside the shared one");
    shared.take();
    rig.cx.simulate_keystrokes("alt-left");
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.act(|app, _, cx| app.process_lua_config_frames(cx));
        rig.cx.run_until_parked_with_frame();
        if shared.viewer_owns_now() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the focus-left key typed in a terminal takes the terminal the server focuses"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    rig.act(|app, _, cx| {
        app.workspaces.clear();
        cx.notify();
    });
    drop((terminal, typing, typing_beside));
    rig.cx.run_until_parked_with_frame();
    shared.stop();
    std::fs::remove_file(paneflow_home::init_lua_path_in(&home)).expect("init.lua");
    let _ = std::fs::remove_file(home.join("paneflow.json"));
}

#[gpui::test]
fn pin_a_held_page_key_takes_the_terminal_on_its_press_and_never_on_its_repeats(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_held_page_key_takes_the_terminal_on_its_press_and_never_on_its_repeats,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let mut shared = SharedTerminal::start_in(&home);
    let endpoint = paneflow_home::host_endpoint_path(&home);
    let (through, takes) = counting_endpoint(endpoint.clone(), false);
    let window_link = crate::control_link::adopt_for_test(&endpoint, through);
    let (surface, session) = shared.surface();
    let viewer = shared.window_viewer(surface, session);
    let (terminal, pane) = rig.act(move |app, window, cx| {
        crate::ui_primitives::set_reduce_motion(false, cx);
        let ws_id = next_workspace_id_in(None);
        let terminal = cx.new(|cx| viewer(ws_id, cx));
        let pane = app.create_pane(terminal.clone(), ws_id, cx);
        let idx = app.add_workspace_in(Workspace::with_id(ws_id, "shared", pane.clone()), None, cx);
        app.select_workspace_through_model(idx, cx);
        app.focus_active_pane(window, cx);
        (terminal, pane)
    });
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.simulate_resize(size(px(1200.0), px(800.0)));
    SharedTerminal::wait_attached(&terminal, &mut rig.cx);
    rig.act(|app, _, _| app.start_lua_config_stream());
    pump_until(&mut rig, "the server keymap reaching the window", |app| {
        app.lua_config_reachable() && app.shortcut_for_action("scroll_page_down").is_some()
    });
    play(&mut rig.cx);
    focus_reaches(&mut rig, &pane, "the shared terminal");
    enter_the_alternate_screen(&terminal, &mut rig.cx);

    let page_down = |held| gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("shift-pagedown").expect("a page key"),
        is_held: held,
        prefer_character_input: false,
    };
    let release = || gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("shift-pagedown").expect("a page key"),
    };
    let settle = |rig: &mut Rig, marker: &str| {
        echo_through(&terminal, &mut rig.cx, &format!("{marker}_KEYS"));
        for _ in 0..5 {
            rig.act(|app, _, cx| app.process_lua_config_frames(cx));
            rig.cx.run_until_parked_with_frame();
        }
        echo_through(&terminal, &mut rig.cx, &format!("{marker}_ACTIONS"));
        takes.load(std::sync::atomic::Ordering::Relaxed)
    };
    let owned = |shared: &SharedTerminal| shared.current_owner() == window_link.client_id();

    shared.take();
    rig.cx.simulate_event(page_down(false));
    let pressed = settle(&mut rig, "PF_PAGE_PRESS");
    assert!(
        owned(&shared),
        "the press of a page key the server keymap matches takes the terminal"
    );
    for _ in 0..8 {
        rig.cx.simulate_event(page_down(true));
    }
    assert_eq!(
        settle(&mut rig, "PF_PAGE_REPEATS"),
        pressed,
        "the repeats of a held page key, matched by the server keymap, send no take"
    );
    rig.cx.simulate_event(release());
    rig.cx.simulate_event(page_down(false));
    assert_eq!(
        settle(&mut rig, "PF_PAGE_PRESSED_AGAIN"),
        pressed + 1,
        "a new press of the page key takes the terminal again"
    );

    rig.act(|app, _, cx| {
        app.workspaces.clear();
        cx.notify();
    });
    drop(terminal);
    rig.cx.run_until_parked_with_frame();
    crate::control_link::forget(&endpoint);
    shared.stop();
    let _ = std::fs::remove_file(home.join("paneflow.json"));
}
