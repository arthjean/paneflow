#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::pane;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::support::Client as HostControl;
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(30);

const INIT_LUA: &str = "paneflow.action{ name = 'deploy', title = 'Deploy', agents = true,\n\
   run = function(ctx) return { origin = ctx.origin } end }\n\
 paneflow.action{ name = 'secret', title = 'Secret', run = function() return 'hidden' end }\n\
 paneflow.action{ name = 'slow', title = 'Slow', agents = true, run = function() paneflow.sleep(0.3) return 'slept' end }\n\
 paneflow.action{ name = 'confirm', title = 'Confirm', agents = true, run = function()\n\
   local answer, reason = paneflow.ui.input{ title = 'Type yes' }\n\
   return answer or reason end }\n";

fn agent_named_copy(dir: &Path) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    #[cfg(windows)]
    {
        let copy = dir.join("claude.exe");
        std::fs::copy(&me, &copy).unwrap();
        copy
    }
    #[cfg(unix)]
    {
        let link = dir.join("claude");
        std::os::unix::fs::symlink(&me, &link).unwrap();
        link
    }
}

fn act_as_caller(home: &Path) {
    let mut control = pane::connect(home, "agent-caller");
    for (label, name) in [("secret", "secret"), ("deploy", "deploy")] {
        let answer = pane::worker_call(
            &mut control,
            "action.invoke",
            json!({"name": name, "ctx": {"origin": "cli"}}),
        );
        pane::report(label, &answer);
    }
    let asked = pane::worker_call(
        &mut control,
        "prompt.request",
        json!({"kind": "input", "title": "Ship it?", "wait_ms": 0, "origin": {"kind": "script", "file": "ship.lua"}}),
    );
    pane::report("prompt", &asked);
    let confirm = pane::worker_call(
        &mut control,
        "action.invoke",
        json!({"name": "confirm", "wait_ms": 100, "ctx": {"origin": "cli"}}),
    );
    pane::report("confirm", &confirm);
}

fn run_as_agent(home: &Path, mode: &str) {
    let dir = tempfile::tempdir().unwrap();
    let agent = agent_named_copy(dir.path());
    let done = dir.path().join("done");
    let status = std::process::Command::new(&agent)
        .args([
            crate::child::name(pane_client),
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(pane::MODE_ENV, mode)
        .env(pane::HOME_ENV, home)
        .env("PANEFLOW_TEST_AGENT_DONE", &done)
        .status()
        .unwrap();
    assert!(status.success(), "the agent-named child failed: {status}");
    assert!(done.is_file(), "the agent-named child did not run {mode}");
}

fn wait_on_own_run(home: &Path) {
    let start = |control: &mut HostControl| {
        pane::worker_call(
            control,
            "action.invoke",
            json!({"name": "slow", "wait_ms": 50, "ctx": {"origin": "cli"}}),
        )
    };
    let mut control = pane::connect(home, "agent-runs");
    let first = start(&mut control);
    pane::report("started", &first);
    let run_id = first.unwrap()["run_id"].clone();
    let mut again = pane::connect(home, "agent-runs-again");
    let done = pane::worker_call(
        &mut again,
        "action.wait",
        json!({"run_id": run_id, "wait_ms": 25_000}),
    );
    pane::report("done", &done);
    let taken = pane::worker_call(&mut again, "action.wait", json!({"run_id": run_id}));
    pane::report("taken", &taken);
    let left = start(&mut control);
    pane::report("left", &left);
    let asked = pane::worker_call(
        &mut control,
        "prompt.request",
        json!({"kind": "input", "title": "Later?", "wait_ms": 0}),
    );
    pane::report("asked", &asked);
}

fn publish(home: &Path, name: &str, value: &Value) {
    let draft = home.join(format!("{name}.draft"));
    std::fs::write(&draft, value.to_string()).unwrap();
    std::fs::rename(&draft, home.join(name)).unwrap();
}

fn await_published(home: &Path, name: &str) -> Value {
    let path = home.join(name);
    let deadline = Instant::now() + PATIENCE;
    while !path.is_file() {
        assert!(Instant::now() < deadline, "{name} was never published");
        std::thread::sleep(Duration::from_millis(5));
    }
    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
}

fn wait_on(control: &mut HostControl, id: &Value, wait_ms: u64) -> Result<Value, Value> {
    pane::worker_call(
        control,
        "prompt.wait",
        json!({"id": id, "wait_ms": wait_ms}),
    )
}

fn ask_without_a_session(home: &Path) {
    let mut control = pane::connect(home, "asking-pane");
    let mut ids = Vec::new();
    for params in [
        json!({"kind": "input", "title": "No session", "wait_ms": 0, "origin": {"kind": "script", "file": "ship.lua"}}),
        json!({"kind": "input", "title": "No origin", "wait_ms": 0}),
    ] {
        let asked = pane::worker_call(&mut control, "prompt.request", params).unwrap();
        assert_eq!(asked["status"], "pending", "{asked}");
        ids.push(asked["id"].clone());
    }
    publish(home, "asked-in-pane", &json!(ids));
    await_published(home, "tried-after");
    for (label, id) in ["no-session", "no-origin"].iter().zip(&ids) {
        pane::report(label, &wait_on(&mut control, id, 0));
    }
}

fn wait_on_questions_of_others(home: &Path) {
    let mut control = pane::connect(home, "other-pane");
    let ids = await_published(home, "asked");
    for (moment, published) in [("before", "tried-before"), ("after", "tried-after")] {
        if moment == "after" {
            await_published(home, "answered");
        }
        for (name, id) in ids.as_object().unwrap() {
            for wait_ms in [0, 25_001] {
                pane::report(
                    &format!("{moment}-{name}-{wait_ms}"),
                    &wait_on(&mut control, id, wait_ms),
                );
            }
        }
        publish(home, published, &json!(true));
    }
}

#[test]
#[ignore = "helper subprocess"]
fn pane_client() {
    let Some((mode, home)) = pane::pane_mode() else {
        return;
    };
    match mode.as_str() {
        "through-agent" => run_as_agent(&home, "caller"),
        "own-runs" => run_as_agent(&home, "agent-runs"),
        "caller" | "agent-runs" => {
            if mode == "caller" {
                act_as_caller(&home);
            } else {
                wait_on_own_run(&home);
            }
            std::fs::write(std::env::var_os("PANEFLOW_TEST_AGENT_DONE").unwrap(), b"").unwrap();
            return;
        }
        mode if mode.starts_with("wait:") => {
            let (run_id, prompt_id) = mode["wait:".len()..].split_once(':').unwrap();
            let mut control = pane::connect(&home, "other-pane");
            let run = pane::worker_call(
                &mut control,
                "action.wait",
                json!({"run_id": run_id, "wait_ms": 0}),
            );
            pane::report("run", &run);
            let prompt = pane::worker_call(
                &mut control,
                "prompt.wait",
                json!({"id": prompt_id.parse::<u64>().unwrap(), "wait_ms": 0}),
            );
            pane::report("prompt", &prompt);
        }
        "typed" => act_as_caller(&home),
        "typed-before-the-disk-has-the-shell" => {
            let session = std::env::var("PANEFLOW_SESSION_ID").unwrap();
            let session = paneflow_config::schema::SessionId::parse(&session).unwrap();
            std::fs::remove_file(paneflow_host::manifest::manifest_path(&home, &session)).unwrap();
            act_as_caller(&home);
        }
        "asks" => ask_without_a_session(&home),
        "reads-others" => wait_on_questions_of_others(&home),
        _ => panic!("unknown pane client mode {mode}"),
    }
    pane::finish(&home);
}

fn loaded(home: &Path) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = pane::worker_call(
            &mut pane::connect(home, "agent-callers-status"),
            "config.status",
            json!({}),
        )
        .unwrap();
        if status["loaded_at_ms"].is_u64() {
            assert_eq!(status["problems"], json!([]), "{status}");
            return;
        }
        assert!(Instant::now() < deadline, "init.lua never loaded: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn window(home: &Path) -> HostControl {
    let mut follower =
        HostControl::connect(&paneflow_home::host_endpoint_path(home), "window").unwrap();
    let header = follower
        .request("prompt.follow", json!({"kinds": ["input", "pick"]}))
        .unwrap();
    assert_eq!(header["type"], "following");
    follower
}

fn next_requested(follower: &mut HostControl) -> Value {
    loop {
        let frame = follower.frame(PATIENCE).expect("a follow event arrives");
        if frame["type"] == "requested" {
            return frame;
        }
    }
}

fn wait_until_ended(follower: &mut HostControl, id: u64) {
    loop {
        let frame = follower.frame(PATIENCE).expect("a follow event arrives");
        if frame["type"] == "ended" && frame["id"] == id {
            return;
        }
    }
}

fn dismiss(home: &Path, shown: &Value) {
    pane::worker_call(
        &mut pane::connect(home, "window-reply"),
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "cancel": true}),
    )
    .unwrap();
}

fn instance() -> pane::Instance {
    let instance = pane::Instance::start(&json!({"shell_integration": false}), Some(INIT_LUA));
    loaded(instance.home());
    instance
}

#[test]
fn a_process_whose_parent_is_an_agent_acts_as_that_agent_without_any_hook() {
    let instance = instance();
    let mut follower = window(instance.home());
    let lines = instance.run_in_pane(pane_client, "through-agent");
    let secret = pane::labelled(&lines, "secret");
    assert!(
        secret["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no action named 'secret'"),
        "an agent never reaches an unmarked action, whatever origin it claims: {secret}"
    );
    let deploy = pane::labelled(&lines, "deploy");
    assert_eq!(deploy["ok"]["result"]["origin"], "agent", "{deploy}");
    let prompt = pane::labelled(&lines, "prompt");
    assert_eq!(prompt["ok"]["status"], "pending", "{prompt}");
    let shown = next_requested(&mut follower);
    assert_eq!(shown["origin"]["kind"], "agent", "{shown}");
    assert_eq!(shown["origin"]["agent"], "Claude Code", "{shown}");
    dismiss(instance.home(), &shown);
    let confirm = pane::labelled(&lines, "confirm");
    assert_eq!(confirm["ok"]["status"], "running", "{confirm}");
    let asked_by_run = next_requested(&mut follower);
    assert_eq!(asked_by_run["origin"]["kind"], "action", "{asked_by_run}");
    assert_eq!(
        asked_by_run["origin"]["agent"], "Claude Code",
        "the prompt of a run the agent started names it: {asked_by_run}"
    );
    dismiss(instance.home(), &asked_by_run);
    instance.release_panes();
}

#[test]
fn a_command_the_user_types_in_the_pane_shell_runs_every_action_as_before() {
    let instance = instance();
    let mut follower = window(instance.home());
    let lines = instance.run_in_pane(pane_client, "typed");
    assert_eq!(
        pane::labelled(&lines, "secret")["ok"]["result"],
        "hidden",
        "{lines:?}"
    );
    let deploy = pane::labelled(&lines, "deploy");
    assert_eq!(deploy["ok"]["result"]["origin"], "cli", "{deploy}");
    let shown = next_requested(&mut follower);
    assert_eq!(shown["origin"]["kind"], "script", "{shown}");
    dismiss(instance.home(), &shown);
    let asked_by_run = next_requested(&mut follower);
    assert_eq!(asked_by_run["origin"]["kind"], "action", "{asked_by_run}");
    assert!(asked_by_run["origin"]["agent"].is_null(), "{asked_by_run}");
    dismiss(instance.home(), &asked_by_run);
}

#[test]
fn a_command_the_user_types_before_the_disk_has_the_shell_is_still_the_user() {
    let instance = instance();
    let lines = instance.run_in_pane(pane_client, "typed-before-the-disk-has-the-shell");
    let secret = pane::labelled(&lines, "secret");
    assert_eq!(secret["ok"]["result"], "hidden", "{secret}");
    let deploy = pane::labelled(&lines, "deploy");
    assert_eq!(deploy["ok"]["result"]["origin"], "cli", "{deploy}");
}

#[test]
fn only_the_agent_that_started_a_run_or_asked_a_prompt_reads_its_outcome() {
    let instance = instance();
    let mut follower = window(instance.home());
    let lines = instance.run_in_pane(pane_client, "own-runs");
    let started = pane::labelled(&lines, "started");
    assert_eq!(started["ok"]["status"], "running", "{started}");
    assert_eq!(
        pane::labelled(&lines, "done")["ok"],
        json!({"result": "slept", "status": "done"}),
        "the asker resumes its run from a new connection"
    );
    let taken = pane::labelled(&lines, "taken");
    assert!(
        taken["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("no action run"),
        "{taken}"
    );
    let left = pane::labelled(&lines, "left")["ok"]["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let asked = pane::labelled(&lines, "asked")["ok"]["id"]
        .as_u64()
        .unwrap();
    let shown = next_requested(&mut follower);
    assert_eq!(shown["id"], asked);
    let _cancelled_or_already_ended = pane::worker_call(
        &mut pane::connect(instance.home(), "window-reply"),
        "prompt.reply",
        json!({"id": shown["id"], "token": shown["token"], "cancel": true}),
    );
    wait_until_ended(&mut follower, asked);
    let outside = pane::worker_call(
        &mut pane::connect(instance.home(), "outside"),
        "action.wait",
        json!({"run_id": left, "wait_ms": 0}),
    )
    .unwrap_err();
    assert!(
        outside["message"]
            .as_str()
            .unwrap()
            .starts_with("no action run"),
        "a caller with no pane session is not the asker: {outside}"
    );
    let lines = instance.run_in_pane(pane_client, &format!("wait:{left}:{asked}"));
    let run = pane::labelled(&lines, "run");
    assert!(
        run["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("no action run"),
        "another pane is refused even with the right run_id: {run}"
    );
    let prompt = pane::labelled(&lines, "prompt");
    assert!(
        prompt["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("no prompt with id"),
        "another pane cannot read an ended agent prompt: {prompt}"
    );
}

#[test]
fn a_question_asked_with_no_session_is_answered_to_its_asker_and_reads_as_unknown_to_a_pane() {
    const UNKNOWN_ID: u64 = 999_999;
    let instance = instance();
    let home = instance.home();
    let mut follower = window(home);
    let mut outside = pane::connect(home, "outside");
    std::thread::scope(|scope| {
        let other = scope.spawn(|| instance.run_in_pane(pane_client, "reads-others"));
        let asker = scope.spawn(|| instance.run_in_pane(pane_client, "asks"));
        let in_pane = await_published(home, "asked-in-pane");
        let by_outside = pane::worker_call(
            &mut outside,
            "prompt.request",
            json!({"kind": "input", "title": "Outside", "wait_ms": 0}),
        )
        .unwrap()["id"]
            .clone();
        let lua = scope.spawn(|| {
            pane::worker_call(
                &mut pane::connect(home, "runs-lua"),
                "action.invoke",
                json!({"name": "confirm", "ctx": {"origin": "key"}}),
            )
        });
        let shown: Vec<Value> = (0..4).map(|_| next_requested(&mut follower)).collect();
        let by_lua = &shown[3];
        assert_eq!(by_lua["origin"]["kind"], "action", "{by_lua}");
        assert_eq!(shown[0]["origin"]["kind"], "script", "{shown:?}");
        assert!(shown[0]["origin"]["session"].is_null(), "{shown:?}");
        assert!(shown[1]["origin"].is_null(), "{shown:?}");
        let asked = json!({
            "no-session": in_pane[0],
            "no-origin": in_pane[1],
            "outside": by_outside,
            "lua": by_lua["id"],
            "unknown": UNKNOWN_ID,
        });
        publish(home, "asked", &asked);
        await_published(home, "tried-before");
        for question in &shown {
            pane::worker_call(
                &mut outside,
                "prompt.reply",
                json!({"id": question["id"], "token": question["token"], "answer": "yes"}),
            )
            .unwrap();
        }
        publish(home, "answered", &json!(true));
        let refusals = other.join().unwrap();
        for moment in ["before", "after"] {
            for wait_ms in [0, 25_001] {
                let refusal_of = |name: &str| {
                    let answer = pane::labelled(&refusals, &format!("{moment}-{name}-{wait_ms}"));
                    assert!(
                        answer["error"].is_object(),
                        "another pane read it: {answer}"
                    );
                    answer["error"]
                        .to_string()
                        .replace(&format!("id {}", asked[name]), "id N")
                };
                for name in ["no-session", "no-origin", "outside", "lua"] {
                    assert_eq!(
                        refusal_of(name),
                        refusal_of("unknown"),
                        "{name} {moment} its answer"
                    );
                }
            }
        }
        let answers = asker.join().unwrap();
        for label in ["no-session", "no-origin"] {
            let answer = pane::labelled(&answers, label);
            assert_eq!(answer["ok"]["status"], "answered", "{answer}");
            assert_eq!(answer["ok"]["answer"], "yes", "{answer}");
        }
        let answer = wait_on(&mut outside, &asked["outside"], 0).unwrap();
        assert_eq!(answer["answer"], "yes", "{answer}");
        assert_eq!(lua.join().unwrap().unwrap()["result"], "yes");
    });
}
