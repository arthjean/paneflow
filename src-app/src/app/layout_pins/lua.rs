use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::forget_the_previous_pin;
use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::app::fake_host::FakeHost;
use crate::app::ipc_handler::{IpcReply, promote_response};
use crate::terminal::TerminalView;
use crate::terminal::view::DisplayOnlyTerminals;
use crate::workspace::{Workspace, next_workspace_id_in};

pub(super) const PINS: usize = 6;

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

fn mount(cx: &mut TestAppContext) -> (Entity<PaneFlowApp>, &mut VisualTestContext) {
    forget_the_previous_pin();
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(DisplayOnlyTerminals);
        cx.set_global(FakeHost::default());
    });
    let (app, cx) = cx.add_window_view(|_, cx| PaneFlowApp::start(Startup::Conformance, cx));
    cx.run_until_parked();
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
    cx.run_until_parked();
    (app, cx)
}

fn pump_until(
    app: &Entity<PaneFlowApp>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&PaneFlowApp, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        cx.update(|_, cx| app.update(cx, |app, cx| app.process_lua_config_frames(cx)));
        cx.run_until_parked();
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
        cx.run_until_parked();
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn entries(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) -> Vec<(String, Option<String>)> {
    cx.update(|_, cx| app.read(cx).command_palette_entries(cx))
}

fn open_palette(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext, query: &str) {
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            if !app.command_palette_is_open() {
                app.open_command_palette(window, cx);
            }
            app.command_palette_filter(query, cx);
        })
    });
    cx.run_until_parked();
}

fn close_palette(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| app.update(cx, |app, cx| app.close_command_palette(window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_init_lua_actions_join_the_palette_and_run_from_it(cx: &mut TestAppContext) {
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (app, cx) = mount(cx);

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
        assert_eq!(node.position_in_set(), Some(idx + 1), "{label}");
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
        cx.run_until_parked();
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
    cx.run_until_parked();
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_broken_init_lua_shows_one_toast_with_its_line(cx: &mut TestAppContext) {
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }\nlocal x = = 1\n",
    )
    .expect("init.lua");
    let (app, cx) = mount(cx);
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
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }\n\
         paneflow.action{ name = 'ok', title = 'Ok again', run = function() end }\n",
    )
    .expect("init.lua");
    call(&home, "config.reload", json!({}));
    pump_until(&app, cx, "the warning count toast", |app, _| {
        app.toast_messages()
            .iter()
            .any(|message| message == "init.lua: 1 warning")
    });
    assert_eq!(
        count(&app, cx),
        1,
        "the same error twice queues no second toast"
    );
    worker.stop();
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(&home));
}

fn ipc(
    app: &Entity<PaneFlowApp>,
    cx: &mut VisualTestContext,
    method: &str,
    params: Value,
) -> Value {
    let reply = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.handle_ipc(
                method,
                &params,
                None,
                &paneflow_api::Principal::Window,
                paneflow_api::Gates::CLOSED,
                cx,
            )
        })
    });
    let slot: Rc<RefCell<Option<Value>>> = Rc::default();
    match reply {
        IpcReply::Ready(value) => *slot.borrow_mut() = Some(value),
        IpcReply::Deferred(job) => *slot.borrow_mut() = Some(job()),
        IpcReply::Async(task) => {
            let sink = slot.clone();
            cx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)))
                .detach();
        }
    }
    let answered = slot.clone();
    wait_for(method, cx, move || answered.borrow().is_some());
    let answer = slot.borrow_mut().take().unwrap_or(Value::Null);
    promote_response(answer, Value::from(1))
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_the_window_lists_and_dispatches_its_built_in_actions(cx: &mut TestAppContext) {
    let (app, cx) = mount(cx);
    let tabs = |app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let app = app.read(cx);
            app.workspaces[app.active_idx].tabs().len()
        })
    };

    let listed = ipc(&app, cx, "client.list_actions", json!({}));
    let actions = listed["result"]["actions"]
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
    let reply = ipc(
        &app,
        cx,
        "client.dispatch_action",
        json!({"name": "new_tab"}),
    );
    assert_eq!(
        reply["result"],
        json!({"dispatched": true, "name": "new_tab"})
    );
    cx.run_until_parked();
    assert_eq!(tabs(&app, cx), before + 1, "the built-in action ran");

    let refused = ipc(
        &app,
        cx,
        "client.dispatch_action",
        json!({"name": "no_such_action"}),
    );
    assert_eq!(refused["error"]["code"], -32602, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no_such_action")),
        "{refused}"
    );
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_server_shortcuts_refresh_the_palette_and_a_failed_read_leaves_keys_to_the_terminal(
    cx: &mut TestAppContext,
) {
    let home = paneflow_home::paneflow_home().unwrap();
    let path = paneflow_home::config_path_in(&home);
    let original = std::fs::read(&path).ok();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, cx) = mount(cx);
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
    cx.run_until_parked();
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
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_a_field_keeps_text_and_returns_font_and_settings_shortcuts_once(cx: &mut TestAppContext) {
    let home = paneflow_home::paneflow_home().unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, cx) = mount(cx);
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("open_settings").is_some()
    });
    let terminal = cx.update(|_, cx| app.read(cx).focused_terminal(cx).unwrap());
    open_palette(&app, cx, "");
    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).command_palette_query_seen.clone()),
        "a"
    );
    let second = cx.update(|_, cx| {
        let second = cx.new(|cx| PaneFlowApp::start(Startup::Conformance, cx));
        let window = cx
            .open_window(
                gpui::WindowOptions {
                    focus: false,
                    ..crate::frame_policy::paced_window_options()
                },
                |_, cx| cx.new(|_| gpui::EmptyView),
            )
            .unwrap();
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
    cx.run_until_parked();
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
    cx.run_until_parked();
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
    cx.run_until_parked();
    assert!(cx.update(|_, cx| second.read(cx).settings_section.is_none()));
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected + 1.)
    );
    worker.stop();
}

#[gpui::test]
#[ignore = "run by every_layout_pin_holds_in_an_isolated_home"]
fn pin_detached_terminal_search_routes_font_and_settings_shortcuts(cx: &mut TestAppContext) {
    let home = paneflow_home::paneflow_home().unwrap();
    cx.update(crate::keybindings::register_editing_keys);
    let (app, cx) = mount(cx);
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
    pump_until(&app, cx, "the keymap", |app, _| {
        app.lua_config_reachable() && app.shortcut_for_action("open_settings").is_some()
    });
    let (terminal, detached) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let terminal = app.focused_terminal(cx).unwrap();
            let pane = app.active_workspace().unwrap().collect_panes()[0].clone();
            app.toggle_detached_pane(pane.clone(), window, cx);
            (terminal, pane.read(cx).detached.unwrap().window)
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        detached
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(crate::ToggleSearch), cx)
            })
            .unwrap()
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| terminal.read(cx).search_active()));
    let press = |key: &str, cx: &mut VisualTestContext| {
        let stroke = crate::keybindings::parse_keystroke(key).unwrap();
        cx.update(|_, cx| {
            detached
                .update(cx, |_, window, cx| window.dispatch_keystroke(stroke, cx))
                .unwrap()
        })
    };
    let expected = crate::terminal::element::global_font_size() + 1.;
    assert!(press("secondary-=", cx));
    pump_until(&app, cx, "the detached font", |_, cx| {
        terminal.read(cx).terminal.font_size_override.is_some()
    });
    assert!(press("secondary-,", cx));
    pump_until(&app, cx, "the owner's settings", |app, _| {
        app.settings_section.is_some()
    });
    assert_eq!(
        cx.update(|_, cx| terminal.read(cx).terminal.font_size_override),
        Some(expected)
    );
    worker.stop();
}
