use gpui::Platform as _;
use gpui::TestBackgroundExecutorExt as _;
use std::path::{Path, PathBuf};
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

const INIT_LUA: &str = "local last = {}\n\
paneflow.action{ name = 'new_branch', title = 'New branch', run = function(ctx)\n\
  local name, reason = paneflow.ui.input{ title = 'New branch', value = 'feature/' }\n\
  last = { name = name, reason = reason, surface = ctx.surface_id }\n\
  if name then paneflow.surface.send_text{ text = 'git switch -c ' .. name, submit = true } end\n\
end }\n\
paneflow.action{ name = 'choose', title = 'Choose', run = function()\n\
  local picked, reason = paneflow.ui.pick{ title = 'Projects', multiple = true, items = {\n\
    'api', { id = 'web', title = 'Website', subtitle = 'Next.js', icon = 'globe', selected = true },\n\
    { id = 'docs', icon = 'rocket' } } }\n\
  last = { picked = picked, reason = reason }\n\
end }\n\
paneflow.action{ name = 'last', title = 'Last', run = function() return last end }\n\
paneflow.bind('ctrl-alt-shift-b', 'new_branch')\n";

fn endpoint(home: &Path) -> PathBuf {
    paneflow_home::host_endpoint_path(home)
}

fn call(home: &Path, method: &str, params: Value) -> Value {
    crate::test_server::call(&endpoint(home), method, params, Duration::from_secs(120))
}

fn last(home: &Path) -> Value {
    call(home, "action.invoke", json!({"name": "last"}))["result"].clone()
}

fn invoke_later(home: &Path, name: &str, ctx: Value) -> std::thread::JoinHandle<Value> {
    let home = home.to_path_buf();
    let params = json!({"name": name, "ctx": ctx});
    std::thread::spawn(move || call(&home, "action.invoke", params))
}

fn mount(cx: &mut TestAppContext) -> (Entity<PaneFlowApp>, VisualTestContext) {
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

fn pump(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.process_lua_config_frames(cx);
            app.process_prompt_frames(cx);
        })
    });
    cx.run_until_parked_with_frame();
    cx.update(|window, cx| window.draw(cx));
    cx.run_until_parked_with_frame();
}

fn pump_until(
    app: &Entity<PaneFlowApp>,
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&PaneFlowApp, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        pump(app, cx);
        if cx.update(|_, cx| done(app.read(cx), cx)) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn start(
    cx: &mut TestAppContext,
) -> (
    Entity<PaneFlowApp>,
    VisualTestContext,
    PathBuf,
    crate::test_server::TestServer,
) {
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(paneflow_home::init_lua_path_in(&home), INIT_LUA).expect("init.lua");
    let (app, mut cx) = mount(cx);
    let worker = crate::test_server::TestServer::start(&home);
    cx.update(|_, cx| {
        app.update(cx, |app, _| {
            app.start_lua_config_stream();
            app.start_prompt_stream();
        })
    });
    pump_until(
        &app,
        &mut cx,
        "the actions reaching the window",
        |app, _| app.lua_config.actions.len() == 3,
    );
    let mut trial = Value::Null;
    pump_until(&app, &mut cx, "the window following prompts", |_, _| {
        trial = call(
            &home,
            "prompt.request",
            json!({"kind": "input", "title": "Trial"}),
        );
        trial["status"] == "pending"
    });
    call(
        &home,
        "prompt.reply",
        json!({"id": trial["id"], "cancel": true}),
    );
    pump_until(&app, &mut cx, "the trial prompt leaving", |app, _| {
        app.prompts.shown.is_none() && app.prompts.pending.is_empty()
    });
    (app, cx, home, worker)
}

fn finish(cx: &mut VisualTestContext, worker: crate::test_server::TestServer, home: &Path) {
    worker.stop();
    cx.run_until_parked_with_frame();
    let _ = std::fs::remove_file(paneflow_home::init_lua_path_in(home));
    if let Some(session) = paneflow_config::loader::session_path() {
        let _ = std::fs::remove_file(session);
    }
}

fn shown(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) -> Option<(String, String)> {
    cx.update(|_, cx| app.read(cx).shown_prompt_title(cx))
}

fn rows(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| app.read(cx).shown_prompt_rows())
}

fn typed(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| app.read(cx).prompt_input.read(cx).value())
}

fn type_into_prompt(app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext, text: &str) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let text = text.to_string();
            app.prompt_input
                .update(cx, |input, cx| input.set_value(text, cx));
        })
    });
    pump(app, cx);
}

#[gpui::test]
fn pin_a_key_bound_action_asks_in_the_window_and_runs_with_the_typed_text(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(
        pin_a_key_bound_action_asks_in_the_window_and_runs_with_the_typed_text,
    ) {
        return;
    }
    let (app, mut cx, home, worker) = start(cx);
    let cx = &mut cx;
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_focus_workspaces_sidebar(&crate::FocusWorkspacesSidebar, window, cx)
        })
    });
    let surface = cx.update(|window, cx| {
        app.read(cx)
            .focused_invoke_context("key", window, cx)
            .surface_id
    });
    cx.simulate_keystrokes("ctrl-alt-shift-b");
    pump_until(&app, cx, "the prompt opening", |app, _| {
        app.prompts.shown.is_some()
    });
    assert_eq!(
        shown(&app, cx),
        Some((
            "New branch".to_string(),
            "Asked by the action New branch".to_string()
        ))
    );
    assert_eq!(typed(&app, cx), "feature/");
    assert_eq!(rows(&app, cx), ["Use \u{201c}feature/\u{201d}"]);
    let input_focused = cx.update(|window, cx| {
        app.read(cx)
            .prompt_input
            .read(cx)
            .focus_handle
            .is_focused(window)
    });
    assert!(input_focused, "the field takes the keyboard");
    let attention = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.attention_items(cx)
                .into_iter()
                .filter(|item| item.surface_id == surface)
                .count()
        })
    });
    assert_eq!(attention, 1, "the waiting prompt is in the attention queue");

    type_into_prompt(&app, cx, "fix/login");
    assert_eq!(rows(&app, cx), ["Use \u{201c}fix/login\u{201d}"]);
    cx.simulate_keystrokes("enter");
    pump_until(&app, cx, "the prompt closing", |app, _| {
        app.prompts.shown.is_none()
    });
    let deadline = Instant::now() + PATIENCE;
    while last(&home)["name"] != "fix/login" {
        pump(&app, cx);
        assert!(Instant::now() < deadline, "the action never got the answer");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(last(&home)["surface"], json!(surface));
    let attention = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.attention_items(cx)
                .into_iter()
                .filter(|item| item.surface_id == surface)
                .count()
        })
    });
    assert_eq!(attention, 0, "an answered prompt leaves the queue");

    cx.update(|window, cx| app.update(cx, |app, cx| app.open_command_palette(window, cx)));
    let asking = invoke_later(&home, "new_branch", json!({"origin": "api"}));
    pump_until(&app, cx, "the api prompt reaching the window", |app, _| {
        !app.prompts.pending.is_empty()
    });
    pump(&app, cx);
    assert!(
        shown(&app, cx).is_none(),
        "a prompt never replaces the open palette"
    );
    assert!(cx.update(|_, cx| app.read(cx).command_palette_is_open()));
    cx.update(|window, cx| app.update(cx, |app, cx| app.close_command_palette(window, cx)));
    pump_until(&app, cx, "the prompt after the palette closed", |app, _| {
        app.prompts.shown.is_some()
    });
    cx.simulate_keystrokes("escape");
    asking.join().expect("the cancelled run returns");
    assert_eq!(last(&home)["reason"], "cancelled");
    pump(&app, cx);
    assert!(shown(&app, cx).is_none());

    let asking = invoke_later(&home, "new_branch", json!({"origin": "api"}));
    pump_until(&app, cx, "the prompt answered elsewhere", |app, _| {
        app.prompts.shown.is_some()
    });
    let id = cx
        .update(|_, cx| app.read(cx).prompts.shown_id())
        .expect("an id");
    call(
        &home,
        "prompt.reply",
        json!({"id": id, "answer": "from-another-client"}),
    );
    pump_until(&app, cx, "the ended frame closing the prompt", |app, _| {
        app.prompts.shown.is_none() && app.prompts.pending.is_empty()
    });
    asking.join().expect("the run returns");
    assert_eq!(last(&home)["name"], "from-another-client");
    finish(cx, worker, &home);
}

#[gpui::test]
fn pin_a_choice_prompt_filters_off_the_render_thread_and_sends_the_ticked_ids(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_a_choice_prompt_filters_off_the_render_thread_and_sends_the_ticked_ids,
    ) {
        return;
    }
    let (app, mut cx, home, worker) = start(cx);
    let cx = &mut cx;
    let asking = invoke_later(&home, "choose", json!({"origin": "palette"}));
    pump_until(&app, cx, "the choice prompt", |app, _| {
        app.prompts.shown.is_some()
    });
    assert_eq!(rows(&app, cx), ["api", "Website", "docs", "Confirm"]);
    type_into_prompt(&app, cx, "web");
    pump_until(&app, cx, "the filtered rows", |app, _| {
        !app.shown_prompt_filtering() && app.shown_prompt_rows().len() == 2
    });
    assert_eq!(rows(&app, cx), ["Website", "Confirm"]);
    let rest = cx.update(|_, cx| app.read(cx).prompt_input.read(cx).completion_shown());
    assert_eq!(rest.as_deref(), Some("site"));
    cx.simulate_keystrokes("tab");
    pump_until(&app, cx, "the completed choice", |app, _| {
        !app.shown_prompt_filtering()
    });
    assert_eq!(typed(&app, cx), "Website");
    assert!(shown(&app, cx).is_some(), "completing never answers");
    type_into_prompt(&app, cx, "");
    pump_until(&app, cx, "the full list again", |app, _| {
        app.shown_prompt_rows().len() == 4
    });
    cx.update(|_, cx| app.update(cx, |app, cx| app.activate_prompt_row(0, cx)));
    cx.simulate_keystrokes("down down down enter");
    asking.join().expect("the run returns");
    assert_eq!(last(&home)["picked"], json!(["api", "web"]));
    pump(&app, cx);
    assert!(shown(&app, cx).is_none());
    finish(cx, worker, &home);
}

#[gpui::test]
fn pin_activating_a_prompt_from_the_attention_queue_shows_it_before_an_older_one(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_activating_a_prompt_from_the_attention_queue_shows_it_before_an_older_one,
    ) {
        return;
    }
    let (app, mut cx, home, worker) = start(cx);
    let cx = &mut cx;
    let surface = cx
        .update(|window, cx| {
            app.read(cx)
                .focused_invoke_context("key", window, cx)
                .surface_id
        })
        .expect("a focused terminal");
    let older = invoke_later(&home, "choose", json!({"origin": "api"}));
    pump_until(&app, cx, "the older prompt", |app, _| {
        app.prompts.shown.is_some()
    });
    assert_eq!(
        shown(&app, cx).map(|(title, _)| title).as_deref(),
        Some("Projects")
    );
    let newer = invoke_later(
        &home,
        "new_branch",
        json!({"origin": "api", "surface_id": surface}),
    );
    pump_until(&app, cx, "the second prompt arriving", |app, _| {
        app.prompts.pending.len() == 2
    });
    assert_eq!(
        shown(&app, cx).map(|(title, _)| title).as_deref(),
        Some("Projects"),
        "the older prompt stays shown"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.activate_attention_surface(surface, window, cx)
        })
    });
    pump_until(&app, cx, "the activated prompt", |app, cx| {
        app.shown_prompt_title(cx)
            .is_some_and(|(title, _)| title == "New branch")
    });
    cx.simulate_keystrokes("escape");
    newer.join().expect("the newer run returns");
    pump_until(&app, cx, "the older prompt coming back", |app, cx| {
        app.shown_prompt_title(cx)
            .is_some_and(|(title, _)| title == "Projects")
    });
    cx.simulate_keystrokes("escape");
    older.join().expect("the older run returns");
    assert_eq!(last(&home)["reason"], "cancelled");
    finish(cx, worker, &home);
}

fn agent_asks_later(home: &Path, title: &str) -> std::thread::JoinHandle<Value> {
    let home = home.to_path_buf();
    let params = json!({
        "kind": "input",
        "title": title,
        "origin": {"kind": "agent", "agent": "claude", "session": "a9e52660-0000-4000-8000-000000000001"},
        "wait_ms": 25_000
    });
    std::thread::spawn(move || call(&home, "prompt.request", params))
}

#[gpui::test]
fn pin_an_agent_question_is_named_plain_and_waits_behind_the_users_own_prompt(
    cx: &mut TestAppContext,
) {
    if super::ran_in_its_own_home(
        pin_an_agent_question_is_named_plain_and_waits_behind_the_users_own_prompt,
    ) {
        return;
    }
    let (app, mut cx, home, worker) = start(cx);
    let cx = &mut cx;
    let first = agent_asks_later(&home, "Deploy\u{202e}gnp.exe\u{7} to\nproduction?");
    pump_until(&app, cx, "the agent's question", |app, _| {
        app.prompts.shown.is_some()
    });
    assert_eq!(
        shown(&app, cx),
        Some((
            "Deploygnp.exe to\nproduction?".to_string(),
            "Asked by Claude Code".to_string()
        ))
    );
    let second = agent_asks_later(&home, "Second agent question");
    pump_until(&app, cx, "the second agent question", |app, _| {
        app.prompts.pending.len() == 2
    });
    let users = invoke_later(&home, "new_branch", json!({"origin": "api"}));
    pump_until(&app, cx, "the user's own prompt", |app, _| {
        app.prompts.pending.len() == 3
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(
        first.join().expect("the agent waited")["status"],
        "cancelled"
    );
    pump_until(&app, cx, "the user's prompt shown first", |app, cx| {
        app.shown_prompt_title(cx)
            .is_some_and(|(title, _)| title == "New branch")
    });
    let (_, origin) = shown(&app, cx).expect("shown");
    assert_eq!(origin, "Asked by the action New branch");
    cx.simulate_keystrokes("escape");
    users.join().expect("the user's run returns");
    pump_until(&app, cx, "the older agent question last", |app, cx| {
        app.shown_prompt_title(cx)
            .is_some_and(|(title, _)| title == "Second agent question")
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(
        second.join().expect("the agent waited")["status"],
        "cancelled"
    );
    finish(cx, worker, &home);
}

#[gpui::test]
fn pin_an_ssh_question_is_asked_and_masked_in_the_window_that_connects(cx: &mut TestAppContext) {
    use paneflow_host::ssh::{Answer, Asker, Question, QuestionKind, Secret};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    if super::ran_in_its_own_home(
        pin_an_ssh_question_is_asked_and_masked_in_the_window_that_connects,
    ) {
        return;
    }
    const SECRET: &str = "correct horse";
    let (app, mut cx, home, worker) = start(cx);
    let cx = &mut cx;
    let canceled = Arc::new(AtomicBool::new(false));
    let ask = |kind, text: &str, after_a_cut| {
        let window = crate::app::prompts::ssh::InTheWindow::at(endpoint(&home));
        let question = Question {
            kind,
            destination: "dev@lab".into(),
            text: text.into(),
            after_a_cut,
        };
        let canceled = canceled.clone();
        std::thread::spawn(move || window.ask(&question, &|| canceled.load(Ordering::Acquire)))
    };
    let shown_prompt = |app: &Entity<PaneFlowApp>, cx: &mut VisualTestContext| {
        pump_until(app, cx, "the ssh question", |app, _| {
            app.prompts.shown.is_some()
        });
        shown(app, cx).expect("a shown question")
    };

    let password = ask(QuestionKind::Secret, "dev@lab's password:", false);
    assert_eq!(
        shown_prompt(&app, cx),
        (
            "dev@lab's password:".into(),
            "Asked by the action Connect to dev@lab".into()
        )
    );
    cx.simulate_input(SECRET);
    pump(&app, cx);
    assert_eq!(typed(&app, cx), SECRET);
    assert_eq!(rows(&app, cx), ["Connect"]);
    let id = cx
        .update(|_, cx| app.read(cx).prompts.shown_id())
        .expect("an id");
    for (method, params) in [
        ("prompt.wait", json!({"id": id, "wait_ms": 0})),
        ("prompt.reply", json!({"id": id, "answer": "stolen"})),
    ] {
        let refused = crate::test_server::try_call(&endpoint(&home), method, params, PATIENCE);
        assert!(refused.is_err(), "{method} reached a private question");
    }
    cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        gpui::ClipboardItem::new_string("before".into()),
    );
    let masked = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.prompt_input.update(cx, |input, cx| {
                input.select_all_text(cx);
                input.copy_selection(cx);
                input.is_masked()
            })
        })
    });
    assert!(masked, "a password is never drawn");
    assert_eq!(
        cx.platform()
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text()),
        Some("before".into())
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(
        password.join().expect("the question ends"),
        Answer::Given(Secret::new(SECRET.into()))
    );
    pump(&app, cx);
    assert_eq!(typed(&app, cx), "", "the field forgets the password");

    let fingerprint = "ED25519 key fingerprint is SHA256:abc.";
    let trusted = ask(QuestionKind::Confirm, fingerprint, false);
    assert_eq!(
        shown_prompt(&app, cx).0,
        "Continue connecting to dev@lab?".to_string()
    );
    assert_eq!(rows(&app, cx), ["Cancel", "Yes, continue"]);
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        trusted.join().expect("the question ends"),
        Answer::Given(Secret::new("yes".into()))
    );
    pump(&app, cx);

    let refused = ask(QuestionKind::Confirm, fingerprint, false);
    shown_prompt(&app, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(refused.join().expect("the question ends"), Answer::Refused);
    pump(&app, cx);

    let dropped = ask(QuestionKind::Secret, "dev@lab's password:", true);
    shown_prompt(&app, cx);
    let body = cx.update(|_, cx| {
        let shown = app.read(cx).prompts.shown.as_ref();
        shown.and_then(|shown| shown.prompt.spec.body.clone())
    });
    assert_eq!(body.as_deref(), Some(paneflow_host::ssh::CUT));
    cx.simulate_input(SECRET);
    canceled.store(true, Ordering::Release);
    assert_eq!(dropped.join().expect("the question ends"), Answer::Refused);
    pump_until(&app, cx, "the canceled question closing", |app, _| {
        app.prompts.shown.is_none()
    });
    assert_eq!(typed(&app, cx), "");
    finish(cx, worker, &home);
}
