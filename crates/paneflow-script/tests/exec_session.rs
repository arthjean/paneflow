#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use paneflow_api::methods::config::InvokeContext;
use paneflow_script::{CallError, Outcome};
use serde_json::{Value, json};
use support::{FakeBackend, Harness, harness, harness_with, returned};

#[cfg(windows)]
const PROGRAM: &str = "cmd";
#[cfg(unix)]
const PROGRAM: &str = "sh";

const FRAME: usize = 8;

fn terminal(output: &'static str, running_for: usize, last: Value) -> FakeBackend {
    let inspected = AtomicUsize::new(0);
    let stopped = AtomicUsize::new(0);
    FakeBackend::new().answering(move |method, params| match method {
        "surface.status" => Ok(json!({"surface_id": params["surface_id"], "session": "shown"})),
        "session.inspect" if params["session"] == "shown" => {
            Ok(json!({"session": "shown", "cwd": "/start", "current_cwd": "/shown"}))
        }
        "session.create" => Ok(json!({"session": "hidden"})),
        "session.inspect" => {
            let running = inspected.fetch_add(1, Ordering::AcqRel) < running_for
                && stopped.load(Ordering::Acquire) == 0;
            let state = if running {
                json!({"state": "running"})
            } else {
                last.clone()
            };
            Ok(json!({"session": "hidden", "lifecycle": state}))
        }
        "session.text" => {
            let from = usize::try_from(params["from"].as_u64().unwrap()).unwrap();
            let end = output.floor_char_boundary((from + FRAME).min(output.len()));
            Ok(json!({
                "text": &output[from..end], "complete": true,
                "total_bytes": output.len(), "next_offset": end
            }))
        }
        "session.stop" => {
            stopped.fetch_add(1, Ordering::AcqRel);
            Ok(json!({}))
        }
        _ => Ok(json!({})),
    })
}

fn sent(harness: &Harness, method: &str) -> Vec<Value> {
    harness
        .backend
        .calls()
        .into_iter()
        .filter(|(called, _)| called == method)
        .map(|(_, params)| params)
        .collect()
}

#[test]
fn a_program_runs_in_a_hidden_session_that_is_removed_afterwards() {
    let harness = harness(terminal(
        "first line\nsecond é line\n\n",
        2,
        json!({"state": "exited", "code": 4}),
    ));
    let value = returned(harness.run(&format!(
        "return paneflow.exec.session({{ '{PROGRAM}', 'a b' }}, {{ surface_id = 7, env = {{ PAGER = 'less', LEVEL = 2 }} }})"
    )));
    assert_eq!(
        value,
        json!({
            "code": 4, "ok": false, "output": "first line\nsecond é line",
            "timed_out": false, "truncated": false
        })
    );
    let created = &sent(&harness, "session.create")[0];
    assert_eq!(created["cwd"], "/shown");
    assert_eq!(
        created["env"],
        json!({"PAGER": "less", "GIT_PAGER": "cat", "LEVEL": "2"})
    );
    assert_eq!(created["args"].as_array().unwrap().last().unwrap(), "a b");
    assert_eq!(
        sent(&harness, "session.remove"),
        [json!({"session": "hidden"})]
    );
    assert!(sent(&harness, "session.stop").is_empty());
}

#[test]
fn the_folder_given_wins_and_the_output_is_cut_at_a_character() {
    let harness = harness(terminal(
        "123456789\u{e9}",
        0,
        json!({"state": "exited", "code": 0}),
    ));
    let value = returned(harness.run(&format!(
        "return paneflow.exec.session({{ '{PROGRAM}' }}, {{ cwd = '/given', surface_id = 7, max_bytes = 10 }})"
    )));
    assert_eq!(value["output"], "123456789");
    assert_eq!(value["truncated"], true);
    assert_eq!(value["ok"], true);
    assert_eq!(sent(&harness, "session.create")[0]["cwd"], "/given");
    assert!(sent(&harness, "surface.status").is_empty());
}

#[test]
fn a_program_past_its_timeout_is_stopped_and_its_output_kept() {
    let harness = harness(terminal(
        "so far",
        usize::MAX,
        json!({"state": "exited", "code": 1}),
    ));
    let value = returned(harness.run(&format!(
        "return paneflow.exec.session({{ '{PROGRAM}' }}, {{ timeout = 0.05 }})"
    )));
    assert_eq!(
        value,
        json!({"ok": false, "output": "so far", "timed_out": true, "truncated": false})
    );
    assert_eq!(sent(&harness, "session.stop").len(), 1);
    assert_eq!(sent(&harness, "session.remove").len(), 1);
}

#[test]
fn a_session_that_cannot_start_returns_nil_and_the_reason() {
    let harness = harness(FakeBackend::new().answering(|method, _| match method {
        "session.create" => Err(CallError::new("no such folder", -32000)),
        _ => Ok(json!({})),
    }));
    let value = returned(harness.run(&format!(
        "local r, message = paneflow.exec.session({{ '{PROGRAM}' }}) return {{ r = r == nil, message = message }}"
    )));
    assert_eq!(value, json!({"r": true, "message": "no such folder"}));
    assert!(sent(&harness, "session.remove").is_empty());
}

#[cfg(unix)]
#[test]
fn the_login_shell_starts_the_program_and_is_interactive_on_request() {
    for (options, interactive) in [("{}", false), ("{ interactive = true }", true)] {
        let harness = harness(terminal("", 0, json!({"state": "exited", "code": 0})));
        returned(harness.run(&format!(
            "return paneflow.exec.session({{ 'git', 'log' }}, {options})"
        )));
        let created = &sent(&harness, "session.create")[0];
        let args = created["args"].as_array().unwrap();
        assert_eq!(args[0], "-l");
        assert_eq!(args.contains(&json!("-i")), interactive);
        assert_eq!(args[args.len() - 2..], [json!("git"), json!("log")]);
    }
}

#[cfg(windows)]
#[test]
fn interactive_changes_nothing_on_windows_where_no_shell_starts_the_program() {
    let harness = harness(terminal("", 0, json!({"state": "exited", "code": 0})));
    let value = returned(
        harness
            .run("return paneflow.exec.session({ 'cmd', '/C', 'ver' }, { interactive = true }).ok"),
    );
    assert_eq!(value, true);
    let created = &sent(&harness, "session.create")[0];
    assert_eq!(created["args"], json!(["/C", "ver"]));
    let program = created["shell"].as_str().unwrap().to_ascii_lowercase();
    assert!(program.ends_with(r"\cmd.exe"), "{program}");
}

#[test]
fn the_session_is_created_with_the_authority_of_the_caller_and_ends_with_the_action() {
    let backend = terminal("", usize::MAX, json!({"state": "exited", "code": 1}));
    let harness = harness_with(backend, |options| {
        options.serving = true;
        options.clock = Arc::new(paneflow_script::SystemClock::new());
    });
    let chunk = harness
        .runtime
        .compile(
            format!(
                "paneflow.action{{ name = 'hang', title = 'Hang', run = function()\n\
                   paneflow.after(0.2, function() paneflow.stop() end)\n\
                   paneflow.exec.session({{ '{PROGRAM}' }}, {{ timeout = 3600 }}) end }}"
            )
            .as_bytes(),
            "@init.lua",
        )
        .unwrap();
    harness.runtime.attach().unwrap();
    assert!(harness.runtime.load(chunk).ok);
    let outcome = harness.runtime.run_action(
        "hang".into(),
        json!({}),
        InvokeContext {
            surface_id: Some(3),
            grant: Some("acting:caller".into()),
            ..InvokeContext::default()
        },
    );
    assert_eq!(outcome, Outcome::Stopped(0));
    let grants = harness.backend.grants.lock().unwrap().clone();
    assert!(
        grants.contains(&("session.create".into(), Some("acting:caller".into()))),
        "{grants:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while sent(&harness, "session.remove").is_empty() {
        assert!(std::time::Instant::now() < deadline, "the session was kept");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(sent(&harness, "session.stop").len(), 1);
}

#[test]
fn the_login_path_finds_the_programs_of_a_new_terminal() {
    let value = returned(harness(FakeBackend::new()).run(&format!(
        "local path = assert(paneflow.exec.login_path()) \
         local r = assert(paneflow.exec({{ '{PROGRAM}', {} }}, {{ clear_env = false, env = {{ PATH = path }} }})) \
         return {{ found = r.ok, path = #path > 0 }}",
        if cfg!(windows) { "'/C', 'exit 0'" } else { "'-c', 'exit 0'" }
    )));
    assert_eq!(value, json!({"found": true, "path": true}));
}
