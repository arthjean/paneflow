use gpui::TestBackgroundExecutorExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::forget_the_previous_pin;
use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};

const PATIENCE: Duration = Duration::from_secs(60);

const INIT_LUA: &str = "local seen = { calls = 0 }\n\
paneflow.action{ name = 'record', title = 'Record the call', category = 'Dev',\n\
  description = 'Remember who asked', keywords = {'memo'}, args = { file = 'string?' },\n\
  run = function(ctx, args)\n\
    seen = { calls = seen.calls + 1, origin = ctx.origin, tab = ctx.tab_id, surface = ctx.surface_id, file = args.file }\n\
  end }\n\
paneflow.action{ name = 'seen', title = 'Seen', category = 'Dev', run = function() return seen end }\n\
paneflow.action{ name = 'needs_file', title = 'Needs a file', category = 'Dev', args = { file = 'string' }, run = function() end }\n\
paneflow.bind('ctrl-alt-shift-k', 'record', { file = 'app.log' })\n";

fn call(home: &Path, method: &str, params: Value) -> Value {
    crate::test_server::call(
        &paneflow_home::host_endpoint_path(home),
        method,
        params,
        Duration::from_secs(60),
    )
}

fn seen(home: &Path) -> Value {
    call(home, "action.invoke", json!({"name": "seen"}))["result"].clone()
}

pub(super) fn mount(cx: &mut TestAppContext) -> (Entity<PaneFlowApp>, VisualTestContext) {
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, mut cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal, ws_id, cx);
            let idx = app.add_workspace_in(Workspace::with_id(ws_id, "alpha", pane), None, cx);
            app.select_workspace_through_model(idx, cx);
            app.focus_active_pane(window, cx);
        });
    });
    cx.run_until_parked_with_frame();
    (app, cx)
}

pub(super) fn pump_until(
    app: &Entity<PaneFlowApp>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&PaneFlowApp, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        cx.update(|_, cx| app.update(cx, |app, cx| app.process_lua_config_frames(cx)));
        cx.run_until_parked_with_frame();
        if cx.update(|_, cx| done(app.read(cx), cx)) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for(what: &str, cx: &mut VisualTestContext, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        cx.run_until_parked_with_frame();
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn entries(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) -> Vec<(String, Option<String>)> {
    cx.update(|_, cx| app.read(cx).command_palette_entries(cx))
}

pub(super) fn open_palette(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext, query: &str) {
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            if !app.command_palette_is_open() {
                app.open_command_palette(window, cx);
            }
            app.command_palette_filter(query, cx);
        })
    });
    cx.run_until_parked_with_frame();
}

pub(super) fn close_palette(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| app.update(cx, |app, cx| app.close_command_palette(window, cx)));
    cx.run_until_parked_with_frame();
}

#[gpui::test]
fn pin_init_lua_actions_join_the_palette_and_run_from_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_init_lua_actions_join_the_palette_and_run_from_it) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;

    open_palette(&app, cx, "");
    let built_in = entries(&app, cx);
    open_palette(&app, cx, "split");
    let built_in_split = entries(&app, cx);
    let options = cx.update(|_, cx| app.read(cx).command_palette_exposed_options(cx));
    assert_eq!(options.len(), built_in_split.len());
    assert!(!options.is_empty());
    for (idx, (node, (label, _))) in options.iter().zip(&built_in_split).enumerate() {
        assert_eq!(node.role(), gpui::accesskit::Role::ListBoxOption, "{label}");
        assert_eq!(node.label(), Some(label.as_str()));
        assert_eq!(node.position_in_set(), Some(idx), "{label}");
        assert_eq!(node.size_of_set(), Some(built_in_split.len()), "{label}");
        assert_eq!(node.is_selected(), Some(idx == 0), "{label}");
        assert!(
            node.supports_action(gpui::accesskit::Action::Click),
            "{label}"
        );
    }
    close_palette(&app, cx);

    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the window reaching the worker", |app, _| {
        app.lua_config_reachable()
    });
    open_palette(&app, cx, "");
    assert_eq!(
        entries(&app, cx),
        built_in,
        "no init.lua leaves the palette as it was"
    );
    open_palette(&app, cx, "split");
    assert_eq!(entries(&app, cx), built_in_split);
    close_palette(&app, cx);

    worker.stop();
    pump_until(
        &app,
        cx,
        "the window noticing the worker leaving",
        |app, _| !app.lua_config_reachable(),
    );
    std::fs::write(paneflow_home::init_lua_path_in(&home), INIT_LUA).expect("init.lua");
    let worker = crate::test_server::TestServer::start(&home);
    pump_until(
        &app,
        cx,
        "the actions of init.lua reaching the window",
        |app, _| !app.lua_config.actions.is_empty(),
    );

    let (tab, surface) = cx.update(|window, cx| {
        let context = app.read(cx).focused_invoke_context("palette", window, cx);
        (context.tab_id, context.surface_id)
    });
    assert!(
        tab.is_some() && surface.is_some(),
        "a focused terminal gives its ids"
    );

    open_palette(&app, cx, "");
    let browsing = entries(&app, cx);
    assert!(
        browsing.contains(&("Dev".to_string(), None)),
        "{browsing:?}"
    );
    assert_eq!(browsing.len(), built_in.len() + 1);
    for query in ["memo", "remember who", "record", "Record the"] {
        open_palette(&app, cx, query);
        assert!(
            entries(&app, cx).contains(&("Record the call".to_string(), Some("Dev".to_string()))),
            "{query} must find the action: {:?}",
            entries(&app, cx)
        );
    }

    open_palette(&app, cx, "memo");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.command_palette_choose("Record the call", window, cx)
        })
    });
    assert!(!cx.update(|_, cx| app.read(cx).command_palette_is_open()));
    wait_for("the palette run of record", cx, || {
        seen(&home)["calls"] == 1
    });
    let recorded = seen(&home);
    assert_eq!(recorded["origin"], "palette");
    assert_eq!(recorded["tab"], json!(tab));
    assert_eq!(recorded["surface"], json!(surface));

    open_palette(&app, cx, "needs a file");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.command_palette_choose("Needs a file", window, cx)
        })
    });
    pump_until(&app, cx, "the missing-argument toast", |app, _| {
        app.toast_messages()
            .iter()
            .any(|message| message.starts_with("Needs a file: missing argument \"file\""))
    });

    pump_until(&app, cx, "the bound action reachable", |app, _| {
        app.lua_config_reachable() && !app.lua_config.actions.is_empty()
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&crate::FocusWorkspacesSidebar, window, cx)
        })
    });
    cx.simulate_keystrokes("ctrl-alt-shift-k");
    let deadline = Instant::now() + PATIENCE;
    while seen(&home)["origin"] != "key" {
        cx.update(|_, cx| app.update(cx, |app, cx| app.process_lua_config_frames(cx)));
        cx.run_until_parked_with_frame();
        if Instant::now() >= deadline {
            let (reachable, actions, toasts) = cx.update(|_, cx| {
                let app = app.read(cx);
                (
                    app.lua_config_reachable(),
                    app.lua_config.actions.len(),
                    app.toast_messages(),
                )
            });
            panic!(
                "the key run of record never happened: reachable {reachable}, {actions} actions, toasts {toasts:?}, seen {}",
                seen(&home)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let recorded = seen(&home);
    assert_eq!(recorded["origin"], "key");
    assert_eq!(recorded["file"], "app.log");
    cx.update(|window, cx| app.update(cx, |app, cx| app.focus_active_pane(window, cx)));

    worker.stop();
    pump_until(&app, cx, "the window noticing the outage", |app, _| {
        !app.lua_config_reachable()
    });
    open_palette(&app, cx, "");
    assert_eq!(
        entries(&app, cx),
        built_in,
        "an unreachable worker leaves the built-in entries"
    );
    close_palette(&app, cx);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&crate::FocusWorkspacesSidebar, window, cx)
        })
    });
    cx.simulate_keystrokes("ctrl-alt-shift-k");
    cx.simulate_keystrokes("ctrl-alt-shift-k");
    cx.run_until_parked_with_frame();
    let outage = cx.update(|_, cx| {
        app.read(cx)
            .toast_messages()
            .into_iter()
            .filter(|message| message == crate::app::lua_config::SCRIPTING_UNAVAILABLE)
            .count()
    });
    assert_eq!(outage, 1, "one outage toast per outage");
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(&home));
}

#[gpui::test]
fn pin_a_broken_init_lua_shows_one_toast_with_its_line(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_broken_init_lua_shows_one_toast_with_its_line) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }\nlocal x = = 1\n",
    )
    .expect("init.lua");
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the load error toast", |app, _| {
        !app.toast_messages().is_empty()
    });
    let count = |app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            app.read(cx)
                .toast_messages()
                .into_iter()
                .filter(|message| message.starts_with("init.lua:2: "))
                .count()
        })
    };
    assert_eq!(
        count(&app, cx),
        1,
        "{:?}",
        cx.update(|_, cx| app.read(cx).toast_messages())
    );

    call(&home, "config.reload", json!({}));

    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }\n\n\
         paneflow.bind('ctrl-alt-u', 'ok')\n\
         paneflow.bind('ctrl-alt-u>x', 'ok')\n",
    )
    .expect("init.lua");
    call(&home, "config.reload", json!({}));
    pump_until(&app, cx, "the conflict toast", |app, _| {
        app.toast_messages()
            .iter()
            .any(|message| message.starts_with("init.lua:3: ") && message.contains("ctrl-alt-u>x"))
    });
    assert_eq!(
        count(&app, cx),
        1,
        "the same error twice queues no second toast"
    );
    worker.stop();
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(&home));
}

#[gpui::test]
fn pin_a_stopped_client_script_shows_a_toast_in_its_own_window_only(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_stopped_client_script_shows_a_toast_in_its_own_window_only)
    {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    let endpoint = crate::control_link::current_endpoint().expect("an endpoint");
    let link = crate::control_link::link(&endpoint).expect("the window's link");
    for (client_id, reason) in [
        ("client:another".to_string(), "not ours"),
        (
            link.client_id(),
            "the script was stopped: it took too much memory",
        ),
    ] {
        crate::control_link::forward(
            &endpoint,
            Some("client_script_stopped"),
            crate::control_link::StreamFrame::Frame(
                json!({"client_id": client_id, "reason": reason}),
            ),
        );
    }
    pump_until(&app, cx, "the toast of the stopped script", |app, _| {
        app.toast_messages()
            .iter()
            .any(|toast| toast == "Client script: the script was stopped: it took too much memory")
    });
    let toasts = cx.update(|_, cx| app.read(cx).toast_messages());
    assert!(
        !toasts.iter().any(|toast| toast.contains("not ours")),
        "{toasts:?}"
    );
    worker.stop();
}

#[gpui::test]
fn pin_the_window_lists_and_dispatches_its_built_in_actions(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_window_lists_and_dispatches_its_built_in_actions) {
        return;
    }
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let tabs = |app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let app = app.read(cx);
            app.workspaces[app.active_idx].tabs().len()
        })
    };

    let listed = super::perform(cx, "list_actions", json!({})).expect("list_actions answers");
    let actions = listed["actions"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"))
        .clone();
    assert_eq!(actions.len(), crate::keybindings::builtin_actions().len());
    let new_tab = actions
        .iter()
        .find(|action| action["name"] == "new_tab")
        .expect("new_tab is listed");
    assert!(
        new_tab["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert!(
        new_tab["group"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );

    let before = tabs(&app, cx);
    let dispatched = super::perform(cx, "dispatch_action", json!({"name": "new_tab"}));
    assert_eq!(
        dispatched,
        Ok(json!({"dispatched": true, "name": "new_tab"}))
    );
    cx.run_until_parked_with_frame();
    assert_eq!(tabs(&app, cx), before + 1, "the built-in action ran");

    let refused = super::perform(cx, "dispatch_action", json!({"name": "no_such_action"}))
        .expect_err("an unknown action is refused");
    assert!(refused.contains("no_such_action"), "{refused}");
}

#[gpui::test]
fn pin_server_shortcuts_refresh_the_palette_and_a_failed_read_leaves_keys_to_the_terminal(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_server_shortcuts_refresh_the_palette_and_a_failed_read_leaves_keys_to_the_terminal,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().unwrap();
    let path = paneflow_home::config_path_in(&home);
    let original = std::fs::read(&path).ok();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "initial shortcuts", |app, _| {
        app.shortcut_for_action("new_tab").is_some()
    });
    let key = "ctrl-alt-shift-y";
    std::fs::write(&path, json!({"shortcuts": {(key): "new_tab"}}).to_string()).unwrap();
    let expected = crate::keybindings::format_keystroke(key);
    pump_until(
        &app,
        cx,
        "the menu shortcut after keymap_changed",
        |app, _| app.shortcut_for_action("new_tab") == Some(expected.as_str()),
    );
    open_palette(&app, cx, "new tab");
    assert!(
        cx.update(|_, cx| app.read(cx).command_palette_exposed_options(cx))
            .iter()
            .any(|node| node.label() == Some("New tab")
                && node.keyboard_shortcut() == Some(expected.as_str()))
    );
    for stroke in ["ctrl-enter", "shift-enter"] {
        cx.simulate_keystrokes(stroke);
        cx.run_until_parked_with_frame();
        cx.update(|_, cx| {
            let app = app.read(cx);
            assert_eq!(app.recording_shortcut, Some("new_tab"));
            let options = app.command_palette_exposed_options(cx);
            assert_eq!(
                options[0].keyboard_shortcut(),
                Some(crate::settings::tabs::shortcuts::LISTENING_FACE)
            );
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked_with_frame();
        cx.update(|_, cx| {
            let app = app.read(cx);
            assert!(app.recording_shortcut.is_none());
            assert!(app.command_palette_is_open());
            assert_eq!(
                app.command_palette_exposed_options(cx)[0].keyboard_shortcut(),
                Some(expected.as_str())
            );
        });
    }
    let failed = crate::app::lua_config::fetch_keymap(|method| {
        assert_eq!(method, "client.keymap");
        Err("unavailable".into())
    });
    cx.update(|_, cx| app.update(cx, |app, cx| app.apply_lua_config_frame(failed, cx)));
    assert!(
        cx.update(|_, cx| app.read(cx).command_palette_exposed_options(cx))
            .iter()
            .all(|node| node.keyboard_shortcut().is_none())
    );
    close_palette(&app, cx);
    cx.update(|window, cx| app.update(cx, |app, cx| app.focus_active_pane(window, cx)));
    cx.simulate_keystrokes(key);
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        let view = app.read(cx).focused_terminal(cx).unwrap();
        let keys = view.read(cx).terminal.queued_key_input_for_test();
        assert!(
            keys.iter()
                .any(|input| paneflow_host::client_key::Chord::from_input(input)
                    == paneflow_host::client_key::Chord::parse(key))
        );
    });
    worker.stop();
    match original {
        Some(bytes) => std::fs::write(path, bytes).unwrap(),
        None => std::fs::remove_file(path).unwrap(),
    }
}

#[gpui::test]
fn pin_a_field_keeps_text_and_returns_font_and_settings_shortcuts_once(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_field_keeps_text_and_returns_font_and_settings_shortcuts_once,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("open_settings").is_some()
    });
    let terminal = cx.update(|_, cx| app.read(cx).focused_terminal(cx).unwrap());
    open_palette(&app, cx, "");
    cx.simulate_keystrokes("a");
    cx.run_until_parked_with_frame();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).command_palette_query_seen.clone()),
        "a"
    );
    let window = cx
        .application_handle()
        .open_window(
            gpui::WindowOptions {
                focus: false,
                ..crate::frame_policy::paced_window_options()
            },
            |_, cx| cx.new(|_| gpui::EmptyView),
        )
        .unwrap();
    let second = cx.update(|_, cx| {
        let second = cx.new(|cx| PaneFlowApp::start(Startup::Conformance, cx));
        second.update(cx, |app, _| {
            app.lua_config.window = Some(window.into());
            app.start_lua_config_stream();
        });
        second
    });
    let expected = crate::terminal::element::global_font_size() + 1.;
    cx.simulate_keystrokes("secondary-=");
    pump_until(&app, cx, "the pane font", |_, cx| {
        terminal.read(cx).terminal.font_size_override.is_some()
    });
    cx.update(|_, cx| second.update(cx, |app, cx| app.process_lua_config_frames(cx)));
    cx.run_until_parked_with_frame();
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected)
    );
    close_palette(&app, cx);
    let file = home.join("shortcut.rs");
    std::fs::write(&file, "fn main() {}").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            crate::ui_primitives::set_reduce_motion(true, cx);
            app.diff_dock.picked = true;
            if !app.diff_dock_visible() {
                app.toggle_diff_dock(cx);
            }
            app.open_diff_file_tab(file, window, cx);
        })
    });
    cx.run_until_parked_with_frame();
    assert!(cx.update(|window, _| {
        gpui::KeyBindingContextPredicate::parse("CodeEditor")
            .unwrap()
            .eval(&window.context_stack())
    }));
    cx.simulate_keystrokes("secondary-=");
    pump_until(&app, cx, "the font from the editor", |_, cx| {
        terminal.read(cx).terminal.font_size_override != Some(expected)
    });
    cx.simulate_keystrokes("secondary-,");
    pump_until(&app, cx, "settings", |app, _| {
        app.settings_section.is_some()
    });
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected + 1.)
    );
    cx.update(|_, cx| second.update(cx, |app, cx| app.process_lua_config_frames(cx)));
    cx.run_until_parked_with_frame();
    assert!(cx.update(|_, cx| second.read(cx).settings_section.is_none()));
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected + 1.)
    );
    worker.stop();
}

#[gpui::test]
fn pin_placed_terminal_search_routes_font_and_settings_shortcuts(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_placed_terminal_search_routes_font_and_settings_shortcuts) {
        return;
    }
    let home = paneflow_home::paneflow_home().unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("open_settings").is_some()
    });
    let terminal = cx.update(|_, cx| app.read(cx).focused_terminal(cx).unwrap());
    cx.update(|window, cx| window.dispatch_action(Box::new(crate::ToggleSearch), cx));
    cx.run_until_parked_with_frame();
    assert!(cx.update(|_, cx| terminal.read(cx).search_active()));
    let press = |key: &str, cx: &mut VisualTestContext| {
        let stroke = crate::keybindings::parse_keystroke(key).unwrap();
        cx.update(|window, cx| window.dispatch_keystroke(stroke, cx))
    };
    let expected = crate::terminal::element::global_font_size() + 1.;
    assert!(press("secondary-=", cx));
    pump_until(&app, cx, "the terminal font", |_, cx| {
        terminal.read(cx).terminal.font_size_override.is_some()
    });
    assert!(press("secondary-,", cx));
    pump_until(&app, cx, "the window settings", |app, _| {
        app.settings_section.is_some()
    });
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected)
    );
    worker.stop();
}

#[gpui::test]
fn pin_escape_closes_the_find_bar_from_the_field_and_from_the_terminal(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_escape_closes_the_find_bar_from_the_field_and_from_the_terminal,
    ) {
        return;
    }
    let home = paneflow_home::paneflow_home().unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("open_settings").is_some()
    });
    let terminal = cx.update(|_, cx| app.read(cx).focused_terminal(cx).unwrap());
    let escape = |cx: &mut VisualTestContext| {
        let stroke = crate::keybindings::parse_keystroke("escape").unwrap();
        cx.update(|window, cx| window.dispatch_keystroke(stroke, cx))
    };

    cx.update(|window, cx| window.dispatch_action(Box::new(crate::ToggleSearch), cx));
    cx.run_until_parked_with_frame();
    cx.simulate_input("a");
    assert!(escape(cx));
    pump_until(&app, cx, "Escape in the field", |_, cx| {
        !terminal.read(cx).search_active()
    });

    cx.update(|window, cx| window.dispatch_action(Box::new(crate::ToggleSearch), cx));
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        let shell = gpui::Focusable::focus_handle(terminal.read(cx), cx);
        shell.focus(window, cx);
        window.draw(cx);
    });
    assert!(cx.update(|_, cx| terminal.read(cx).search_active()));
    escape(cx);
    pump_until(&app, cx, "Escape in the terminal", |_, cx| {
        !terminal.read(cx).search_active()
    });
    worker.stop();
}

#[gpui::test]
fn pin_azerty_digit_keys_run_their_shortcuts_in_a_terminal_and_outside(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_azerty_digit_keys_run_their_shortcuts_in_a_terminal_and_outside,
    ) {
        return;
    }
    use crate::keybindings::keyboards::AZERTY;
    use paneflow_host::client_key::Chord;

    let home = paneflow_home::paneflow_home().unwrap();
    let path = paneflow_home::config_path_in(&home);
    let original = std::fs::read(&path).ok();
    cx.update(crate::keybindings::register_editing_keys);
    let secondary = cx.read(gpui::Modifiers::secondary_key);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let terminal = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let ws_id = next_workspace_id_in(None);
            let terminal = cx.new(|cx| TerminalView::new(ws_id, cx));
            let pane = app.create_pane(terminal.clone(), ws_id, cx);
            app.add_workspace_in(Workspace::with_id(ws_id, "beta", pane), None, cx);
            app.select_workspace_through_model(1, cx);
            app.focus_active_pane(window, cx);
            terminal
        })
    });
    cx.run_until_parked_with_frame();
    cx.set_global(AZERTY[0]);
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("new_tab").is_some()
    });
    for (action, key) in [
        ("select_workspace_1", "secondary-1"),
        ("select_workspace_6", "secondary-shift-6"),
        ("font_size_decrease", "secondary--"),
    ] {
        assert_eq!(
            cx.update(|_, cx| app.read(cx).shortcut_for_action(action).map(str::to_owned)),
            Some(crate::keybindings::format_keystroke(key)),
            "Settings and the menus show what answers"
        );
    }
    let search = |query: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.shortcut_search_input
                    .update(cx, |input, cx| input.set_value(query, cx));
                app.shortcut_search_changed(cx);
                let hits = app.shortcut_rows.iter().flat_map(|section| &section.hits);
                let found: Vec<_> = hits
                    .filter_map(|hit| app.effective_shortcuts[hit.index].action_name.builtin())
                    .collect();
                (found, app.shortcut_empty_note(cx).1)
            })
        })
    };
    for (query, action) in [
        ("secondary-shift-6", "select_workspace_6"),
        ("secondary--", "font_size_decrease"),
        ("secondary-shift-1", "select_workspace_1"),
    ] {
        let shown = crate::keybindings::format_keystroke(query);
        assert_eq!(
            search(&shown, cx).0.first(),
            Some(&action),
            "searching {shown}"
        );
    }
    for (query, note) in [
        ("ctrl+alt+shift+7", "It is free to assign."),
        ("ctrl+alt+7", "It types a character on this keyboard."),
    ] {
        assert_eq!(search(query, cx), (Vec::new(), Some(note)), "{query}");
    }
    let plus = gpui::Keystroke {
        modifiers: secondary,
        key: "+".into(),
        key_char: None,
    };
    let shown_plus = crate::keybindings::format_keystroke("secondary-+");
    let (shown, conflict) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.settings_focus.focus(window, cx);
            app.shortcut_key_search = true;
            assert!(app.handle_shortcut_page_key(&plus, window, cx));
            let shown = app.shortcut_search_input.read(cx).value();
            app.start_shortcut_recording("toggle_zoom");
            app.handle_shortcut_recording(&plus, window, cx);
            let conflict = app.shortcut_conflict.as_ref();
            let conflict =
                conflict.map(|conflict| (conflict.label.clone(), conflict.owner.clone()));
            app.cancel_shortcut_recording();
            (shown, conflict)
        })
    });
    assert_eq!(shown, shown_plus);
    assert_eq!(search(&shown, cx).0.first(), Some(&"split_equalize"));
    let evens = cx.update(|_, cx| {
        let entries = &app.read(cx).effective_shortcuts;
        let evens = entries
            .iter()
            .find(|entry| entry.action_name == "split_equalize");
        evens.map(|entry| (shown_plus, entry.description.clone()))
    });
    assert_eq!(conflict, evens);
    search("", cx);
    let typed_in_beta = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| terminal.read(cx).terminal.queued_key_input_for_test())
    };

    for keyboard in AZERTY {
        cx.set_global(keyboard);
        for in_a_terminal in [true, false] {
            let what = format!("{}, in a terminal: {in_a_terminal}", keyboard.name);
            let focus = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    app.update(cx, |app, cx| {
                        app.focus_active_pane(window, cx);
                        if !in_a_terminal {
                            app.handle_focus_workspaces_sidebar(
                                &crate::FocusWorkspacesSidebar,
                                window,
                                cx,
                            );
                        }
                    })
                });
                cx.run_until_parked_with_frame();
                assert_eq!(
                    cx.update(|window, _| window
                        .context_stack()
                        .last()
                        .is_some_and(|context| context.contains("Terminal"))),
                    in_a_terminal
                );
            };
            for (digit, workspace) in [(1, 0), (2, 1)] {
                focus(cx);
                cx.simulate_event(keyboard.press(digit, secondary));
                pump_until(&app, cx, &format!("workspace {digit}, {what}"), |app, _| {
                    app.active_idx == workspace
                });
            }
            focus(cx);
            cx.update(|_, cx| {
                terminal.update(cx, |view, _| view.terminal.font_size_override = Some(30.));
            });
            cx.simulate_event(keyboard.press(0, secondary));
            pump_until(&app, cx, &format!("the font reset, {what}"), |_, cx| {
                terminal.read(cx).terminal.font_size_override.is_none()
            });
            let sent = typed_in_beta(cx);
            assert!(sent.is_empty(), "{what}: {sent:?}");
        }
    }

    let size = |cx: &gpui::App| {
        let own = terminal.read(cx).terminal.font_size_override;
        own.unwrap_or_else(crate::terminal::element::global_font_size)
    };
    cx.set_global(AZERTY[0]);
    let before = cx.update(|_, cx| size(cx));
    cx.simulate_event(AZERTY[0].press(6, secondary));
    pump_until(&app, cx, "a smaller font outside a terminal", |_, cx| {
        size(cx) == before - 1.
    });

    cx.update(|window, cx| app.update(cx, |app, cx| app.focus_active_pane(window, cx)));
    cx.run_until_parked_with_frame();
    let ctrl_alt = gpui::Modifiers {
        alt: true,
        ..gpui::Modifiers::control()
    };
    cx.simulate_event(AZERTY[0].press(6, secondary));
    cx.set_global(AZERTY[2]);
    cx.simulate_event(AZERTY[2].press(5, ctrl_alt));
    let sent = typed_in_beta(cx);
    assert_eq!(
        sent.iter().map(Chord::from_input).collect::<Vec<_>>(),
        [Chord::parse("secondary--"), Chord::parse("ctrl-alt-(")],
        "the server matches the first, and the second reaches the program"
    );

    let record = |keyboard: crate::keybindings::keyboards::Keyboard,
                  digit,
                  modifiers,
                  cx: &mut VisualTestContext| {
        cx.set_global(keyboard);
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.start_shortcut_recording("toggle_zoom");
                let typed = keyboard.press(digit, modifiers).keystroke;
                app.handle_shortcut_recording(&typed, window, cx);
                let conflict = app.shortcut_conflict.as_ref();
                let label = conflict.map(|conflict| conflict.label.clone());
                let still_recording = app.recording_shortcut.is_some();
                app.cancel_shortcut_recording();
                (label, still_recording)
            })
        })
    };
    for (digit, key) in [(1, "secondary-1"), (6, "secondary--")] {
        assert_eq!(
            record(AZERTY[2], digit, secondary, cx),
            (Some(crate::keybindings::format_keystroke(key)), true),
        );
    }
    assert_eq!(record(AZERTY[0], 5, ctrl_alt, cx), (None, true));
    let refusal = format!(
        "{} types a character on this keyboard. Press another shortcut.",
        crate::keybindings::format_keystroke("ctrl-alt-5")
    );
    assert!(cx.update(|_, cx| {
        let app = app.read(cx);
        let mut toasts = app.toast.iter().chain(&app.toast_queue);
        toasts.any(|toast| toast.message == refusal)
    }));

    std::fs::write(
        &path,
        json!({"shortcuts": {
            "secondary-é": "font_size_increase",
            "ctrl-alt-3": "font_size_decrease",
        }})
        .to_string(),
    )
    .unwrap();
    let written = crate::keybindings::format_keystroke("secondary-é");
    pump_until(&app, cx, "the shortcut written with é", |app, _| {
        app.shortcut_for_action("font_size_increase") == Some(written.as_str())
    });
    cx.simulate_event(AZERTY[0].press(3, ctrl_alt));
    terminal.update(cx, |view, _| view.commit_text("#"));
    let sent = typed_in_beta(cx);
    assert_eq!(sent.len(), 3, "AltGr types its character: {sent:?}");
    assert_eq!(sent[2].text, "#");
    for keyboard in AZERTY {
        cx.set_global(keyboard);
        cx.update(|window, cx| app.update(cx, |app, cx| app.focus_active_pane(window, cx)));
        cx.run_until_parked_with_frame();
        let before = cx.update(|_, cx| size(cx));
        cx.simulate_event(keyboard.press(2, secondary));
        pump_until(&app, cx, "a larger font", |_, cx| size(cx) == before + 1.);
    }
    worker.stop();
    match original {
        Some(bytes) => std::fs::write(path, bytes).unwrap(),
        None => std::fs::remove_file(path).unwrap(),
    }
}

fn shortcuts_found(
    app: &Entity<PaneFlowApp>,
    query: &str,
    cx: &mut VisualTestContext,
) -> (Vec<String>, Option<&'static str>) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.shortcut_search_input
                .update(cx, |input, cx| input.set_value(query, cx));
            app.shortcut_search_changed(cx);
            let hits = app.shortcut_rows.iter().flat_map(|section| &section.hits);
            let found = hits
                .map(|hit| app.effective_shortcuts[hit.index].description.clone())
                .collect();
            (found, app.shortcut_empty_note(cx).1)
        })
    })
}

fn press_in_the_recorder(
    app: &Entity<PaneFlowApp>,
    key: &str,
    cx: &mut VisualTestContext,
) -> Option<String> {
    let pressed = crate::keybindings::parse_keystroke(key).expect(key);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_shortcut_recording(&pressed, window, cx);
            let conflict = app.shortcut_conflict.as_ref();
            conflict.map(|conflict| conflict.owner.clone())
        })
    })
}

fn record(app: &Entity<PaneFlowApp>, action: &'static str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| app.update(cx, |app, _| app.start_shortcut_recording(action)));
}

#[gpui::test]
fn pin_settings_warn_before_taking_a_shortcut_of_init_lua(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_settings_warn_before_taking_a_shortcut_of_init_lua) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let init_lua = paneflow_home::init_lua_path_in(&home);
    let script = "paneflow.action{ name = 'dev_layout', title = 'Dev layout', run = function() end }\n\
         paneflow.action{ name = 'untitled', title = ' ', run = function() end }\n\
         paneflow.bind('Control+Alt+Shift+K', 'dev_layout')\n\
         paneflow.bind('ctrl-alt-shift-page_up', 'untitled')\n\
         paneflow.bind('ctrl-alt--', 'dev_layout')\n\
         paneflow.bind('ctrl-alt-+', 'untitled')\n\
         paneflow.bind('ctrl-alt-shift-m', 'new_tab')\n";
    std::fs::write(&init_lua, script).expect("init.lua");
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the actions of init.lua", |app, _| {
        !app.lua_config.actions.is_empty()
    });

    for (query, owner) in [
        ("ctrl+alt+shift+k", "Dev layout"),
        ("ctrl+alt+shift+pageup", "untitled"),
        ("ctrl+alt+-", "Dev layout"),
        ("ctrl+alt++", "untitled"),
    ] {
        assert_eq!(
            shortcuts_found(&app, query, cx).0,
            [owner],
            "searching {query}"
        );
    }
    assert_eq!(
        shortcuts_found(&app, "dev layout", cx).0,
        ["Dev layout", "Dev layout"]
    );
    assert_eq!(
        shortcuts_found(&app, "ctrl+alt+shift+j", cx),
        (Vec::new(), Some("It is free to assign."))
    );

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_settings_at(crate::SettingsSection::Shortcuts, window, cx);
        })
    });
    shortcuts_found(&app, "ctrl+alt+shift+k", cx);
    let deadline = Instant::now() + PATIENCE;
    while cx.debug_bounds("lua-shortcut").is_none() {
        assert!(Instant::now() < deadline, "the page never shows the row");
        cx.update(|window, _| window.refresh());
        cx.run_until_parked_with_frame();
        std::thread::sleep(Duration::from_millis(10));
    }

    record(&app, "toggle_zoom", cx);
    for (key, owner) in [
        ("ctrl-alt-shift-pageup", "untitled (init.lua:4)"),
        ("ctrl-alt--", "Dev layout (init.lua:5)"),
        ("ctrl-alt-+", "untitled (init.lua:6)"),
        ("ctrl-alt-shift-m", "New tab (init.lua:7)"),
        ("ctrl-alt-shift-k", "Dev layout (init.lua:3)"),
    ] {
        assert_eq!(
            press_in_the_recorder(&app, key, cx).as_deref(),
            Some(owner),
            "{key}"
        );
    }

    std::fs::write(&init_lua, "local x = = 1\n").expect("init.lua");
    call(&home, "config.reload", json!({}));
    pump_until(&app, cx, "the load error", |app, _| {
        let toasts = app.toast_messages();
        toasts.iter().any(|toast| toast.starts_with("init.lua:1: "))
    });
    assert_eq!(
        shortcuts_found(&app, "ctrl+alt+shift+k", cx).0,
        ["Dev layout"],
        "a file that does not load leaves its last shortcuts in place"
    );

    let replaced = "paneflow.action{ name = 'notes', title = 'Notes', run = function() end }\n\
         paneflow.bind('ctrl-alt-shift-k', 'notes')\n";
    std::fs::write(&init_lua, replaced).expect("init.lua");
    call(&home, "config.reload", json!({}));
    pump_until(&app, cx, "the reloaded actions", |app, _| {
        app.lua_config.actions.len() == 1 && app.lua_config.title_of("notes") == "Notes"
    });
    let shown = cx.update(|_, cx| {
        let conflict = app.read(cx).shortcut_conflict.as_ref();
        conflict.map(|conflict| conflict.owner.clone())
    });
    assert_eq!(shown, None, "the warning about a replaced shortcut is gone");
    let warned = press_in_the_recorder(&app, "ctrl-alt-shift-k", cx);
    assert_eq!(warned.as_deref(), Some("Notes (init.lua:2)"));
    assert_eq!(shortcuts_found(&app, "ctrl+alt+shift+k", cx).0, ["Notes"]);

    assert_eq!(press_in_the_recorder(&app, "ctrl-alt-shift-k", cx), None);
    let taken = crate::keybindings::format_keystroke("ctrl-alt-shift-k");
    pump_until(&app, cx, "the confirmed shortcut", |app, _| {
        app.shortcut_for_action("toggle_zoom") == Some(taken.as_str())
    });
    assert_eq!(
        shortcuts_found(&app, "ctrl+alt+shift+k", cx).0,
        ["Toggle zoom"]
    );
    assert_eq!(std::fs::read_to_string(&init_lua).unwrap(), replaced);
    worker.stop();
}

#[gpui::test]
fn pin_settings_know_the_shortcuts_of_init_lua_on_azerty(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_settings_know_the_shortcuts_of_init_lua_on_azerty) {
        return;
    }
    use crate::keybindings::keyboards::AZERTY;

    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.action{ name = 'digit', title = 'On the digit', run = function() end }\n\
         paneflow.action{ name = 'letter', title = 'On the letter', run = function() end }\n\
         paneflow.bind('secondary-1', 'digit')\n\
         paneflow.bind('secondary-é', 'letter')\n",
    )
    .expect("init.lua");
    let secondary = cx.read(gpui::Modifiers::secondary_key);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the actions of init.lua", |app, _| {
        !app.lua_config.actions.is_empty()
    });
    for keyboard in AZERTY {
        cx.set_global(keyboard);
        cx.update(|_, cx| app.update(cx, |app, cx| app.relabel_shortcuts(cx)));
        for (digit, title, line) in [(1, "On the digit", 3), (2, "On the letter", 4)] {
            let what = format!("key {digit} on {}", keyboard.name);
            let typed = keyboard.press(digit, secondary).keystroke;
            let (shown, owner) = cx.update(|window, cx| {
                app.update(cx, |app, cx| {
                    app.settings_focus.focus(window, cx);
                    app.shortcut_key_search = true;
                    assert!(app.handle_shortcut_page_key(&typed, window, cx));
                    let shown = app.shortcut_search_input.read(cx).value();
                    app.start_shortcut_recording("toggle_zoom");
                    app.handle_shortcut_recording(&typed, window, cx);
                    let conflict = app.shortcut_conflict.as_ref();
                    let owner = conflict.map(|conflict| conflict.owner.clone());
                    app.cancel_shortcut_recording();
                    (shown, owner)
                })
            });
            let found = shortcuts_found(&app, &shown, cx).0;
            assert_eq!(found.first().map(String::as_str), Some(title), "{what}");
            assert_eq!(owner, Some(format!("{title} (init.lua:{line})")), "{what}");
        }
    }
    worker.stop();
}

#[gpui::test]
fn pin_unassigning_an_action_keeps_the_shortcut_init_lua_gave_away(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_unassigning_an_action_keeps_the_shortcut_init_lua_gave_away) {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.action{ name = 'dev_layout', title = 'Dev layout', run = function() end }\n\
         paneflow.bind('secondary-shift-d', 'dev_layout')\n",
    )
    .expect("init.lua");
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the actions of init.lua", |app, _| {
        !app.lua_config.actions.is_empty()
    });
    let lua_label = |app: &PaneFlowApp| app.lua_config.shortcuts.lua_label("dev_layout");
    let bound = cx.update(|_, cx| lua_label(app.read(cx)));
    assert!(bound.is_some());

    record(&app, "split_horizontally", cx);
    assert_eq!(press_in_the_recorder(&app, "ctrl-alt-shift-h", cx), None);
    pump_until(&app, cx, "the shortcut of the split", |app, _| {
        app.shortcut_for_action("split_horizontally").is_some()
    });
    record(&app, "split_horizontally", cx);
    assert_eq!(press_in_the_recorder(&app, "backspace", cx), None);
    pump_until(&app, cx, "the split left without a shortcut", |app, _| {
        app.shortcut_for_action("split_horizontally").is_none()
    });
    assert_eq!(cx.update(|_, cx| lua_label(app.read(cx))), bound);

    let take = |action: &'static str, cx: &mut VisualTestContext| {
        record(&app, action, cx);
        assert!(press_in_the_recorder(&app, "secondary-shift-d", cx).is_some());
        assert_eq!(press_in_the_recorder(&app, "secondary-shift-d", cx), None);
        pump_until(&app, cx, "the shortcut taken over", |app, _| {
            app.shortcut_for_action(action) == bound.as_deref() && lua_label(app).is_none()
        });
    };
    let given_back = |how: &str, cx: &mut VisualTestContext| {
        pump_until(&app, cx, how, |app, _| {
            app.shortcut_for_action("split_horizontally") != bound.as_deref()
                && app.shortcut_for_action("toggle_zoom") != bound.as_deref()
        });
        let left = cx.update(|_, cx| lua_label(app.read(cx)));
        assert_eq!(left, bound, "init.lua has its shortcut back after {how}");
    };
    take("split_horizontally", cx);
    record(&app, "split_horizontally", cx);
    assert_eq!(press_in_the_recorder(&app, "backspace", cx), None);
    given_back("unassigning the action that took it", cx);

    take("split_horizontally", cx);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.persist_shortcut_change(
                || crate::config_writer::reset_shortcut("split_horizontally"),
                cx,
            );
        })
    });
    given_back("resetting the action that took it", cx);

    take("split_horizontally", cx);
    take("toggle_zoom", cx);
    record(&app, "split_horizontally", cx);
    assert_eq!(press_in_the_recorder(&app, "backspace", cx), None);
    record(&app, "toggle_zoom", cx);
    assert_eq!(press_in_the_recorder(&app, "ctrl-alt-shift-y", cx), None);
    given_back("moving the last action that took it", cx);
    worker.stop();
}

#[gpui::test]
fn pin_remote_shortcuts_follow_the_active_server_across_switch_reload_and_reconnect(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_remote_shortcuts_follow_the_active_server_across_switch_reload_and_reconnect,
    ) {
        return;
    }
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let home = paneflow_home::paneflow_home().unwrap();
    let path = paneflow_home::config_path_in(&home);
    let original = std::fs::read(&path).ok();
    let local = |shortcuts: Value| json!({"shortcuts": shortcuts}).to_string();
    std::fs::write(&path, local(json!({"ctrl-alt-shift-l": "close_pane"}))).unwrap();
    std::fs::write(paneflow_home::init_lua_path_in(&home), INIT_LUA).unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    cx.update(crate::install_macos_menu_action_fallbacks);
    let (app, mut cx) = mount(cx);
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked_with_frame();
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    let label = |key: &str| crate::keybindings::format_keystroke(key);
    let local_label = label("ctrl-alt-shift-l");
    pump_until(&app, cx, "the local shortcuts", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("close_pane") == Some(&local_label)
    });

    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let float = "ctrl-alt-shift-d";
    let config = |pane: &str, workspace: &str| {
        json!({
            "default_shell": shell,
            "shell_integration": false,
            "shortcuts": {
                (pane): "close_pane",
                (workspace): "close_workspace",
                (float): "toggle_floating_pane"
            }
        })
        .to_string()
    };
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let names = ["East", "West"];
    let keys = ["ctrl-alt-shift-e", "ctrl-alt-shift-w"];
    let closers = ["ctrl-alt-shift-x", "ctrl-alt-shift-y"];
    let servers = [0, 1].map(|i| {
        std::fs::write(
            paneflow_home::config_path_in(dirs[i].path()),
            config(keys[i], closers[i]),
        )
        .unwrap();
        crate::test_server::TestServer::start(dirs[i].path())
    });
    let remote = |i: usize, method: &str, params: Value| {
        crate::test_server::call(&servers[i].endpoint, method, params, PATIENCE)
    };
    let mut workspace = [0u64; 2];
    for (i, panes) in [(0, 4), (1, 2)] {
        remote(
            i,
            "workspace.create",
            json!({"name": names[i], "cwd": dirs[i].path()}),
        );
        workspace[i] = remote(i, "workspace.list", json!({}))["workspaces"][0]["workspace_id"]
            .as_u64()
            .unwrap();
        for _ in 1..panes {
            let view = remote(i, "workspace.view", json!({"workspace_id": workspace[i]}));
            let surface = &view["tabs"][0]["panes"][0]["surface"]["surface_id"];
            remote(
                i,
                "surface.split",
                json!({"surface_id": surface, "direction": "vertical"}),
            );
        }
    }
    let panes = |i: usize| {
        remote(i, "workspace.view", json!({"workspace_id": workspace[i]}))["tabs"][0]["panes"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!([panes(0), panes(1)], [4, 2]);

    let online = Arc::new(AtomicBool::new(true));
    cx.update(|_, cx| {
        app.update(cx, |app, _| {
            let wake = app.app_wake.clone();
            app.remote_hosts.connect_for_test(
                vec![
                    ("East", servers[0].endpoint.clone(), online.clone()),
                    (
                        "West",
                        servers[1].endpoint.clone(),
                        Arc::new(AtomicBool::new(true)),
                    ),
                ],
                &wake,
            );
        })
    });
    let pump = |cx: &mut VisualTestContext,
                what: &str,
                done: &dyn Fn(&PaneFlowApp, &gpui::App) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            cx.update(|_, cx| {
                app.update(cx, |app, cx| {
                    app.process_lua_config_frames(cx);
                    app.process_layout_client(cx);
                })
            });
            cx.run_until_parked_with_frame();
            if cx.update(|_, cx| done(app.read(cx), cx)) {
                return;
            }
            assert!(Instant::now() < deadline, "{what} never happened");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let live = |app: &PaneFlowApp, name: &str| {
        app.remote_hosts.iter().any(|item| {
            item.host.id == name
                && (item.is_live() || item.reconnecting())
                && !item.reconnecting()
                && !item.rows().is_empty()
        })
    };
    pump(cx, "both servers", &|app, _| {
        live(app, "East") && live(app, "West")
    });
    let select = |cx: &mut VisualTestContext, i: usize| {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.remote_hosts.select(names[i], workspace[i]);
                cx.notify();
            })
        });
        pump(cx, "the remote terminal focus", &|app, cx| {
            app.remote_hosts.shortcut_target(cx).is_some()
        });
    };
    let press = |cx: &mut VisualTestContext, keys: &[&str]| {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.handle_focus_workspaces_sidebar(&crate::FocusWorkspacesSidebar, window, cx)
            })
        });
        for key in keys {
            cx.simulate_keystrokes(key);
        }
    };
    let settle = |cx: &mut VisualTestContext, expected: [usize; 2]| {
        let deadline = Instant::now() + PATIENCE;
        while [panes(0), panes(1)] != expected {
            pump(cx, "a moment", &|_, _| true);
            let held = cx.update(|_, cx| {
                let app = app.read(cx);
                format!(
                    "target {}, toasts {:?}",
                    app.remote_hosts.shortcut_target(cx).is_some(),
                    app.toast_messages()
                )
            });
            assert!(
                Instant::now() < deadline,
                "the servers keep {:?} panes, not {expected:?}: {held}",
                [panes(0), panes(1)]
            );
        }
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            pump(cx, "a quiet moment", &|_, _| true);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!([panes(0), panes(1)], expected);
        assert_eq!(
            seen(&home)["calls"],
            0,
            "a local shortcut ran in a remote workspace"
        );
    };
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            app.read(cx)
                .shortcut_for_action("close_pane")
                .map(str::to_owned)
        })
    };
    let menu = |cx: &mut VisualTestContext, title: &str| {
        pump(cx, "a drawn frame", &|_, _| true);
        cx.update(|_, cx| cx.get_menus())
            .unwrap()
            .into_iter()
            .flat_map(|menu| menu.items)
            .find_map(|item| match item {
                gpui::MenuItem::Action { name, .. } if name.starts_with(title) => Some(name),
                _ => None,
            })
            .unwrap()
    };
    let item = |title: &str, key: Option<&str>| match key {
        Some(key) => format!("{title}    {}", label(key)),
        None => title.to_owned(),
    };
    let settings = menu(cx, "Settings");
    assert_ne!(
        settings, "Settings\u{2026}",
        "the local menu shows its chords"
    );

    select(cx, 0);
    assert_eq!(
        shown(cx),
        Some(label(keys[0])),
        "East shows its own close_pane chord"
    );
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(closers[0]))
    );
    assert_eq!(
        menu(cx, "Settings"),
        "Settings\u{2026}",
        "a local-only menu item shows another server's chord"
    );
    assert!(
        cx.update(|_, cx| app.read(cx).command_palette_exposed_options(cx))
            .iter()
            .all(|node| {
                node.keyboard_shortcut().is_none_or(|shown| {
                    ![local_label.clone(), label("ctrl-alt-shift-k")].contains(&shown.to_owned())
                })
            }),
        "the palette lists a local chord in a remote workspace"
    );
    press(
        cx,
        &["ctrl-alt-shift-k", "ctrl-alt-shift-l", keys[1], keys[0]],
    );
    settle(cx, [3, 2]);

    select(cx, 1);
    assert_eq!(
        shown(cx),
        Some(label(keys[1])),
        "West shows its own close_pane chord"
    );
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(closers[1]))
    );
    press(cx, &["ctrl-alt-shift-k", keys[0], keys[1]]);
    settle(cx, [3, 1]);

    let local_closer = "ctrl-alt-shift-o";
    std::fs::write(
        &path,
        local(json!({"ctrl-alt-shift-l": "close_pane", (local_closer): "close_workspace"})),
    )
    .unwrap();
    let local_close = label(local_closer);
    pump(cx, "the local reload", &|app, _| {
        crate::keybindings::label_in(&app.effective_shortcuts, "close_workspace")
            == Some(local_close.as_str())
    });
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(closers[1])),
        "a local reload replaced West's menu"
    );

    let reloaded = ["ctrl-alt-shift-j", "ctrl-alt-shift-z"];
    std::fs::write(
        paneflow_home::config_path_in(dirs[0].path()),
        config(reloaded[0], reloaded[1]),
    )
    .unwrap();
    let east_reloaded = label(reloaded[0]);
    pump(cx, "East's table reloading in the background", &|app, _| {
        app.remote_hosts.label_for_test("East", "close_pane") == Some(east_reloaded.clone())
    });
    assert_eq!(
        shown(cx),
        Some(label(keys[1])),
        "East's reload leaked into West"
    );
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(closers[1]))
    );
    select(cx, 0);
    assert_eq!(shown(cx), Some(east_reloaded.clone()));
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(reloaded[1]))
    );
    press(cx, &[keys[0], reloaded[0]]);
    settle(cx, [2, 1]);

    online.store(false, Ordering::Release);
    cx.update(|_, cx| app.read(cx).remote_hosts.drop_link_for_test("East"));
    pump(cx, "East reconnecting", &|app, _| {
        app.remote_hosts
            .iter()
            .any(|item| item.host.id == "East" && item.reconnecting())
    });
    assert_eq!(
        shown(cx),
        None,
        "another server's chord shows during the outage"
    );
    assert_eq!(menu(cx, "Close Workspace"), "Close Workspace");
    assert_eq!(menu(cx, "Settings"), "Settings\u{2026}");
    press(
        cx,
        &["ctrl-alt-shift-k", "ctrl-alt-shift-l", keys[1], reloaded[0]],
    );
    settle(cx, [2, 1]);
    online.store(true, Ordering::Release);
    pump(cx, "East back", &|app, cx| {
        live(app, "East") && app.remote_hosts.shortcut_target(cx).is_some()
    });
    assert_eq!(shown(cx), Some(east_reloaded), "the reconnected table");
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(reloaded[1]))
    );
    let float_label = label(float);
    pump(cx, "East's floating pane shortcut", &|app, _| {
        app.shortcut_for_action("toggle_floating_pane") == Some(float_label.as_str())
    });
    let floating = || {
        let view = remote(0, "workspace.view", json!({"workspace_id": workspace[0]}));
        view["tabs"][0]["floating"].as_array().map(Vec::len)
    };
    press(cx, &[keys[0], float]);
    pump(cx, "East's float chord lifting a pane", &|_, _| {
        floating() == Some(1)
    });
    settle(cx, [2, 1]);
    assert_eq!(floating(), Some(1), "East's float chord ran once");

    let locals = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            app.read(cx)
                .workspaces
                .iter()
                .map(|workspace| workspace.id)
                .collect::<Vec<_>>()
        })
    };
    let before = locals(cx);
    let close = cx
        .update(|_, cx| cx.get_menus())
        .unwrap()
        .into_iter()
        .flat_map(|menu| menu.items)
        .find_map(|item| match item {
            gpui::MenuItem::Action { name, action, .. } if name.starts_with("Close Workspace") => {
                Some(action)
            }
            _ => None,
        })
        .unwrap();
    let auxiliary = cx
        .application_handle()
        .open_window(
            gpui::WindowOptions {
                focus: false,
                ..crate::frame_policy::paced_window_options()
            },
            |_, cx| cx.new(|_| gpui::EmptyView),
        )
        .unwrap();
    cx.update(|_, cx| {
        auxiliary
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
    });
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        assert_eq!(cx.active_window(), Some(auxiliary.into()));
        cx.dispatch_action(close.as_ref());
    });
    cx.run_until_parked_with_frame();
    assert_eq!(
        cx.update(|_, cx| cx.active_window()),
        Some(auxiliary.into()),
        "the workspace menu fallback activated the main window"
    );
    assert_eq!(
        remote(0, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "the menu closed East's workspace from an auxiliary window"
    );
    assert_eq!(
        locals(cx),
        before,
        "the menu closed a local workspace from an auxiliary window"
    );
    assert!(cx.update(|_, cx| app.read(cx).remote_hosts.active()));
    cx.update(|window, cx| {
        auxiliary
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        window.activate_window();
    });
    select(cx, 0);
    cx.update(|window, cx| window.dispatch_action(close, cx));
    pump(cx, "East closing its workspace", &|app, _| {
        !app.remote_hosts.active()
    });
    assert!(
        remote(0, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .is_empty(),
        "the menu closed another workspace than East's"
    );
    assert_eq!(
        locals(cx),
        before,
        "the menu closed a hidden local workspace"
    );
    assert_eq!(shown(cx), Some(local_label.clone()), "local again");
    assert_eq!(
        menu(cx, "Close Workspace"),
        item("Close Workspace", Some(local_closer))
    );
    select(cx, 1);
    let target = |app: &PaneFlowApp, cx: &gpui::App| {
        let target = app.remote_hosts.shortcut_target(cx);
        target.map(|target| target.surface)
    };
    let first_tab = cx.update(|_, cx| target(app.read(cx), cx));
    cx.update(|window, cx| {
        app.update(cx, |app, _| app.tab_strip.close_sidebar());
        window.refresh();
        window.draw(cx);
    });
    let new_tab = cx
        .debug_bounds("tab-strip-new-tab")
        .expect("the tab button");
    cx.simulate_click(new_tab.center(), gpui::Modifiers::none());
    pump(cx, "a second tab on West", &|_, _| {
        remote(1, "workspace.view", json!({"workspace_id": workspace[1]}))["tabs"]
            .as_array()
            .is_some_and(|tabs| tabs.len() == 2)
    });
    pump(cx, "the focus of West's second tab", &|app, cx| {
        let shown = target(app, cx);
        shown.is_some() && shown != first_tab
    });
    assert_eq!(
        cx.update(|_, cx| app.read(cx).workspaces[0].tabs().len()),
        1,
        "the tab button leaves the local workspace alone"
    );
    press(cx, &[closers[1]]);
    pump(cx, "West closing its workspace", &|app, _| {
        !app.remote_hosts.active()
    });
    assert!(
        remote(1, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .is_empty(),
        "West's close_workspace chord left its workspace"
    );
    assert_eq!(locals(cx), before, "West's chord closed a local workspace");
    for server in servers {
        server.stop();
    }
    worker.stop();
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(&home));
    match original {
        Some(bytes) => std::fs::write(path, bytes).unwrap(),
        None => std::fs::remove_file(path).unwrap(),
    }
}
