#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use paneflow_api::methods::events::{EventIds, PublishedEvent};
use serde_json::{Value, json};

use crate::support;
use support::{InProcessServer, ServerProcess};

const LINE_WAIT: Duration = Duration::from_secs(30);

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = verb(home, "do");
    command.args(args);
    command
}

fn paneflow(home: &Path, args: &[&str]) -> Output {
    let (verb_name, rest) = args.split_first().expect("a verb");
    let mut command = verb(home, verb_name);
    command.args(rest);
    command.output().expect("paneflow runs")
}

fn verb(home: &Path, verb: &str) -> Command {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .arg(verb)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command
}

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().expect("paneflow do runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

struct Script {
    child: Child,
    out: Receiver<String>,
    err: Receiver<String>,
}

fn lines(pipe: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    receiver
}

impl Script {
    fn spawn(home: &Path, args: &[&str]) -> Self {
        Self::start(command(home, args))
    }

    fn start(mut command: Command) -> Self {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("paneflow do starts");
        let out = lines(child.stdout.take().unwrap());
        let err = lines(child.stderr.take().unwrap());
        Self { child, out, err }
    }

    fn next(receiver: &Receiver<String>, what: &str) -> String {
        match receiver.recv_timeout(LINE_WAIT) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => panic!("paneflow do printed no {what} line"),
            Err(RecvTimeoutError::Disconnected) => panic!("paneflow do closed {what}"),
        }
    }

    fn stdout_line(&self) -> String {
        Self::next(&self.out, "stdout")
    }

    fn stderr_until(&self, needle: &str) -> String {
        loop {
            let line = Self::next(&self.err, "stderr");
            if line.contains(needle) {
                return line;
            }
        }
    }

    fn status(mut self) -> Option<i32> {
        let deadline = std::time::Instant::now() + LINE_WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if std::time::Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("paneflow do did not exit");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn t144_do_all_hears_events_outside_the_inherited_workspace() {
    let home = tempfile::tempdir().unwrap();
    let worker = InProcessServer::start(home.path());
    let script = "paneflow.on('pane.closed', function(ctx)
        print(ctx.workspace_id)
        io.stdout:flush()
        if ctx.workspace_id == 1 then paneflow.stop(0) end
    end) paneflow.log('ready')";
    let start = |args: &[&str]| {
        let mut child = command(home.path(), args);
        child.env("PANEFLOW_WORKSPACE_ID", "1");
        Script::start(child)
    };
    let scoped = start(&["-e", script]);
    let all = start(&["--all", "-e", script]);
    scoped.stderr_until("ready");
    all.stderr_until("ready");
    let mut elsewhere = layout_event("pane.closed", 8);
    elsewhere.ids.workspace_id = Some(2);
    publish(&worker, &[elsewhere, layout_event("pane.closed", 9)]);
    assert_eq!(scoped.stdout_line(), "1");
    assert_eq!(all.stdout_line(), "2");
    assert_eq!(all.stdout_line(), "1");
    assert_eq!(scoped.status(), Some(0));
    assert_eq!(all.status(), Some(0));
}

impl Drop for Script {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn layout_event(kind: &str, pane: u64) -> PublishedEvent {
    PublishedEvent {
        kind: kind.to_string(),
        ids: EventIds {
            workspace_id: Some(1),
            pane_id: Some(pane),
            ..EventIds::default()
        },
        data: match kind {
            "pane.focused" => serde_json::Map::from_iter([("same_slot".into(), false.into())]),
            _ => serde_json::Map::new(),
        },
    }
}

fn publish(server: &InProcessServer, events: &[PublishedEvent]) -> Vec<u64> {
    server
        .worker()
        .worker()
        .append_layout_events(events.to_vec())
}

#[test]
fn a_chunk_prints_its_result_and_errors_and_stops_set_the_exit_status() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        &[
            "-e",
            "return { n = paneflow.args.n * 2, on = paneflow.args.on }",
            "n=21",
            "on=true",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "{\"n\":42,\"on\":true}\n");

    let output = run(home.path(), &["-e", "local x = nil\nreturn x.field"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).starts_with("Error: (command line):2:"),
        "{}",
        stderr(&output)
    );
    assert!(output.stdout.is_empty());

    let output = run(
        home.path(),
        &["-e", "paneflow.stop(3) return 'unreachable'"],
    );
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());

    let output = run(home.path(), &["-e", "local nothing = 1"]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn a_file_and_stdin_run_in_the_cli_process_and_json_indents_the_result() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("helper.lua"),
        "return { twice = function(n) return n * 2 end }",
    )
    .unwrap();
    let script = dir.path().join("main.lua");
    std::fs::write(&script, "local helper = require('helper') return { pid_type = type(paneflow.ctx), value = helper.twice(paneflow.args.n) }").unwrap();
    let output = run(home.path(), &[script.to_str().unwrap(), "n=4", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value, json!({"pid_type": "table", "value": 8}));
    assert!(
        stdout(&output).contains("\n  "),
        "--json indents: {}",
        stdout(&output)
    );

    let mut child = command(home.path(), &["-", "--args", "{\"list\": [1, 2, 3]}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"return #paneflow.args.list")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "3\n");
}

#[test]
fn a_missing_or_broken_file_exits_1_without_contacting_paneflow() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.lua");
    let output = run(home.path(), &[missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains(missing.to_str().unwrap()),
        "{}",
        stderr(&output)
    );

    let broken = dir.path().join("broken.lua");
    std::fs::write(&broken, "local x = 1\nreturn 1 +").unwrap();
    let output = run(home.path(), &[broken.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).starts_with(&format!("Error: {}:2:", broken.display())),
        "{}",
        stderr(&output)
    );
    assert!(!paneflow_home::serve_dir_in(home.path()).exists());

    let output = run(home.path(), &["deploy"]);
    let started = ServerProcess::adopt(home.path());
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("no action named 'deploy'"),
        "an action name starts the server and asks it: {}",
        stderr(&output)
    );
    started.stop();
}

const DEV_LAYOUT: &str = "paneflow.action{ name = 'dev_layout', title = 'Dev layout', args = { file = 'string' },\n\
      run = function(ctx, args) return { file = args.file, origin = ctx.origin, where = WHERE } end }\n\
    paneflow.action{ name = 'broken', title = 'Broken', run = function() error('it broke') end }";

fn wait_loaded(home: &Path) {
    let deadline = std::time::Instant::now() + LINE_WAIT;
    loop {
        let output = paneflow(home, &["actions", "--json"]);
        if output.status.success()
            && serde_json::from_str::<Value>(&stdout(&output)).is_ok_and(|listed| {
                listed["actions"]
                    .as_array()
                    .is_some_and(|actions| !actions.is_empty())
            })
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "init.lua never loaded"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_action_name_runs_the_server_action_and_prints_its_result() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        paneflow_home::init_lua_path_in(home.path()),
        format!("WHERE = 'worker'\n{DEV_LAYOUT}"),
    )
    .unwrap();
    let worker = InProcessServer::start(home.path());
    wait_loaded(home.path());
    let output = run(home.path(), &["dev_layout", "file=app.log"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(
        value,
        json!({"file": "app.log", "origin": "cli", "where": "worker"})
    );

    let output = run(home.path(), &["broken"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("init.lua:4: it broke"),
        "{}",
        stderr(&output)
    );
    assert!(
        !stderr(&output).contains("not reachable"),
        "a worker that answered with an error is reachable: {}",
        stderr(&output)
    );

    let output = run(home.path(), &["nowhere"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("no action named 'nowhere'"),
        "{}",
        stderr(&output)
    );

    let listed = paneflow(home.path(), &["actions"]);
    assert!(listed.status.success());
    assert!(
        stdout(&listed).contains("dev_layout"),
        "{}",
        stdout(&listed)
    );
    assert!(
        stdout(&listed).contains("init.lua:2"),
        "{}",
        stdout(&listed)
    );

    let reloaded = paneflow(home.path(), &["config", "reload"]);
    assert!(reloaded.status.success(), "{}", stderr(&reloaded));
    assert!(
        stdout(&reloaded).contains("2 actions"),
        "{}",
        stdout(&reloaded)
    );
    worker.stop();
}

#[test]
fn action_runs_a_configuration_file_in_the_cli_process_without_the_worker() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("init.lua");
    std::fs::write(&config, format!("WHERE = 'cli'\n{DEV_LAYOUT}")).unwrap();
    let output = run(
        home.path(),
        &[
            config.to_str().unwrap(),
            "--action",
            "dev_layout",
            "file=app.log",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(
        value,
        json!({"file": "app.log", "origin": "cli", "where": "cli"})
    );
    assert!(!paneflow_home::serve_dir_in(home.path()).exists());

    let output = run(
        home.path(),
        &[
            config.to_str().unwrap(),
            "--action",
            "dev_layout",
            "bogus=1",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("no argument named \"bogus\"; the action takes file"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn config_check_prints_problems_with_their_line_and_exits_1_on_an_error() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("init.lua");
    std::fs::write(
        &config,
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }\npaneflow.action{ name = 'Bad', title = 'x', run = function() end }",
    )
    .unwrap();
    let output = paneflow(home.path(), &["config", "check", config.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout(&output).contains("init.lua:2: error:"),
        "{}",
        stdout(&output)
    );
    std::fs::write(
        &config,
        "paneflow.action{ name = 'ok', title = 'Ok', run = function() end }",
    )
    .unwrap();
    let output = paneflow(home.path(), &["config", "check", config.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    let program = std::env::current_exe().unwrap();
    std::fs::write(
        &config,
        format!(
            "paneflow.plugin{{ name = 'kept', command = {{{program:?}}} }}\npaneflow.plugin{{ name = 'left', command = {{'relative'}} }}"
        ),
    )
    .unwrap();
    let output = paneflow(home.path(), &["config", "check", config.to_str().unwrap()]);
    let found = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{found}");
    assert!(found.contains("\nplugins: 1\n  kept: "), "{found}");
    assert!(
        found
            .trim_end()
            .lines()
            .last()
            .unwrap()
            .contains("init.lua:2: warning:"),
        "{found}"
    );
    assert!(!found.contains(": ok"), "{found}");
    assert!(!paneflow_home::serve_dir_in(home.path()).exists());
}

#[test]
fn with_no_server_running_a_script_method_starts_the_server_and_returns_its_result() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        &[
            "-e",
            "local r, message = paneflow.surface.list() return { listed = type(r) == 'table', message = message }",
        ],
    );
    let started = ServerProcess::adopt(home.path());
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value, json!({"listed": true}), "{value}");
    assert!(paneflow_host::bootstrap::read_instance_record(home.path()).is_some());
    started.stop();
}

#[test]
fn a_worker_method_is_served_by_the_server_from_a_script() {
    let home = tempfile::tempdir().unwrap();
    let server = InProcessServer::start(home.path());
    let output = run(
        home.path(),
        &[
            "-e",
            "local status = assert(paneflow.worker.status()) local r, message = paneflow.surface.focus{ surface_id = 1 } return { pid = math.type(status.pid), focus = r == nil, message = message }",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["pid"], "integer", "{value}");
    assert_eq!(value["focus"], true, "{value}");
    server.stop();
}

#[test]
fn handlers_hear_server_events_and_a_server_restart_calls_the_resync_handlers() {
    let home = tempfile::tempdir().unwrap();
    let server = ServerProcess::start(home.path());
    let script = Script::spawn(
        home.path(),
        &[
            "-e",
            "local seen = 0 \
             paneflow.on('events.resync', function() print('resync') io.stdout:flush() end) \
             paneflow.on('workspace.created', function(ctx, ev) seen = seen + 1 print('workspace ' .. seen) io.stdout:flush() \
               if seen == 2 then paneflow.stop(0) end end) \
             paneflow.log('ready')",
        ],
    );
    script.stderr_until("ready");
    let created = |name: &str| {
        let output = paneflow(home.path(), &["new", "--name", name]);
        assert!(output.status.success(), "{}", stderr(&output));
    };
    created("one");
    assert_eq!(script.stdout_line(), "workspace 1");
    server.stop();
    let server = ServerProcess::start(home.path());
    assert_eq!(script.stdout_line(), "resync");
    script.stderr_until("restarted");
    created("two");
    assert_eq!(script.stdout_line(), "workspace 2");
    assert_eq!(script.status(), Some(0));
    server.stop();
}

#[test]
fn wait_returns_a_server_event_and_for_ends_a_listening_script_with_status_zero() {
    let home = tempfile::tempdir().unwrap();
    let worker = InProcessServer::start(home.path());
    let script = Script::spawn(
        home.path(),
        &[
            "-e",
            "paneflow.log('ready') local ev, ctx = paneflow.wait('pane.*', { pane_id = 9 }, 60) return { type = ev.type, pane = ctx.pane_id }",
        ],
    );
    script.stderr_until("ready");
    publish(
        &worker,
        &[
            layout_event("pane.focused", 8),
            layout_event("pane.closed", 9),
        ],
    );
    assert_eq!(
        script.stdout_line(),
        "{\"pane\":9,\"type\":\"pane.closed\"}"
    );
    assert_eq!(script.status(), Some(0));

    let output = run(
        home.path(),
        &[
            "--for",
            "300ms",
            "-e",
            "paneflow.on('pane.created', function() end) return 'listened'",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "\"listened\"\n");
    worker.stop();
}

#[cfg(unix)]
#[test]
fn ctrl_c_stops_a_loop_that_never_yields_with_the_interrupted_status() {
    let home = tempfile::tempdir().unwrap();
    let script = Script::spawn(
        home.path(),
        &["-e", "paneflow.log('ready') while true do end"],
    );
    script.stderr_until("ready");
    let interrupted = Command::new("kill")
        .args(["-INT", &script.child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());
    assert_eq!(script.status(), Some(130));
}

#[test]
fn api_stubs_and_docs_print_from_the_linked_registry_with_nothing_running() {
    let home = tempfile::tempdir().unwrap();
    let stubs = Command::new(crate::paneflow_executable())
        .args(["api", "stubs"])
        .env(paneflow_home::HOME_ENV, home.path())
        .output()
        .unwrap();
    assert!(stubs.status.success(), "{}", stderr(&stubs));
    let checked_in = include_str!("../../../protocol/paneflow.d.lua");
    assert_eq!(stdout(&stubs), checked_in);
    let docs = Command::new(crate::paneflow_executable())
        .args(["api", "docs"])
        .env(paneflow_home::HOME_ENV, home.path())
        .output()
        .unwrap();
    assert!(docs.status.success(), "{}", stderr(&docs));
    assert!(stdout(&docs).contains("## `surface.read`"));
    assert!(stdout(&docs).contains("## `surface_owner_changed`"));
}

#[test]
fn limit_flags_and_fail_fast_are_read_from_the_command_line() {
    let home = tempfile::tempdir().unwrap();
    let grow = "local t = {} for i = 1, 1e8 do t[i] = string.rep('x', 64) .. i end return #t";
    let output = run(home.path(), &["--memory-limit", "8", "-e", grow]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("memory"), "{}", stderr(&output));

    let spin =
        "local ok, message = pcall(function() while true do end end) return tostring(message)";
    let output = run(home.path(), &["--deadline", "0.05", "-e", spin]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("timeout"), "{}", stdout(&output));

    let failing = "paneflow.after(0, function() error('tick failed') end) paneflow.after(0.05, function() print('survived') end)";
    let output = run(home.path(), &["-e", failing]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("running with 2 active timers"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("tick failed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(stdout(&output).lines().collect::<Vec<_>>(), ["survived"]);

    let output = run(home.path(), &["--fail-fast", "-e", failing]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("tick failed"),
        "{}",
        stderr(&output)
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn a_script_prompt_returns_no_client_with_no_window_and_the_answer_of_a_follower() {
    let home = tempfile::tempdir().unwrap();
    let worker = InProcessServer::start(home.path());
    let script = home.path().join("ask.lua");
    std::fs::write(
        &script,
        "local answer, reason = paneflow.ui.input{ title = 'Deploy to?', placeholder = 'staging' }\n\
         return { answer = answer, reason = reason }",
    )
    .unwrap();
    let script_arg = script.display().to_string();
    let output = run(home.path(), &[&script_arg]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value, json!({"reason": "no_client"}));

    let (follower, frames) = paneflow_wire::link::Link::open_with_channel(
        &worker.endpoint(),
        paneflow_wire::link::LinkHello::new("app", "cli-do-prompts", "test"),
    )
    .unwrap();
    follower
        .follow("prompt.follow", json!({"kinds": ["input"]}))
        .unwrap();
    let asking = command(home.path(), &[&script_arg])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let requested = loop {
        match frames
            .recv_timeout(LINE_WAIT)
            .expect("the stream stays open")
        {
            paneflow_wire::link::LinkEvent::Event {
                event_type,
                payload,
            } if event_type == "prompt.follow" && payload["type"] == "requested" => {
                break payload;
            }
            _ => {}
        }
    };
    assert_eq!(requested["spec"]["placeholder"], "staging");
    assert_eq!(
        requested["origin"],
        json!({"kind": "script", "file": "ask.lua"})
    );
    follower
        .call(
            "prompt.reply",
            json!({"id": requested["id"], "answer": "production"}),
            Duration::from_secs(10),
        )
        .unwrap();
    let output = asking.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value, json!({"answer": "production"}));
    worker.stop();
}
