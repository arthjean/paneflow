#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use paneflow_host::protocol::ClientHello;
use paneflow_host::{CreateSession, HostClient, SessionId};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);
const FIXTURE_NAME: &str = "paneflow-session-fixture-of-the-user";
const KEPT_VARIABLE: &str = "FIXTURE_CONFIG_DIR";
const SECRET: &str = "hunter2-of-the-pane";
const CHANGED: &str = "terminal.program_record_changed";
const REMOVED: &str = "terminal.program_record_removed";
const FOREGROUND: &str = "terminal.foreground_changed";
const RESUME: &str = "terminal.program_resume_changed";
const STORM: u64 = 20_000;

fn wait_for<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rules(named: bool) -> String {
    let rule = json!({
        "again": {
            "command": [FIXTURE_NAME, "argv-dump", "again"],
            "env": {KEPT_VARIABLE: "keep"},
        },
        "found": {"command": [FIXTURE_NAME, "idle"], "detect": true}
    });
    let rules = if named { rule } else { json!({}) };
    json!({"terminal": {"program_resume": {"accept_elevated": true, "rules": rules}}}).to_string()
}

struct Follower {
    link: Link,
    events: Receiver<LinkEvent>,
    header: Value,
    seen: Vec<Value>,
}

impl Follower {
    fn next(&mut self, what: &str) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(LinkEvent::Event { payload, .. }) if payload["seq"].is_u64() => {
                    self.seen.push(payload.clone());
                    return payload;
                }
                Ok(_) => {}
                Err(error) => panic!("{what}: {error}; {:#?}", self.seen),
            }
        }
    }

    fn until(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let event = self.next(what);
            if wanted(&event) {
                return event;
            }
        }
    }

    fn next_of(&mut self, session: &SessionId, kind: &str) -> Value {
        self.until(kind, |event| {
            event["session"] == session.as_str()
                && [CHANGED, REMOVED].contains(&event["type"].as_str().unwrap())
        })
    }

    fn changed(&mut self, session: &SessionId) -> Value {
        let event = self.next_of(session, CHANGED);
        assert_eq!(event["type"], CHANGED, "{event}");
        assert_eq!(event["data"]["reason"], "report", "{event}");
        event["data"]["record"].clone()
    }

    fn removed(&mut self, session: &SessionId) -> Value {
        let event = self.next_of(session, REMOVED);
        assert_eq!(event["type"], REMOVED, "{event}");
        event["data"].clone()
    }

    fn resume(&mut self, session: &SessionId) -> Value {
        self.until("a resume list", |event| {
            event["session"] == session.as_str() && event["type"] == RESUME
        })["data"]
            .clone()
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.link.close();
    }
}

struct Server {
    child: Child,
    home: tempfile::TempDir,
    tools: tempfile::TempDir,
    work: tempfile::TempDir,
    endpoint: PathBuf,
}

fn serve(home: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_paneflow-server"))
        .arg("--home")
        .arg(home)
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

impl Server {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("paneflow.json"), rules(true)).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_paneflow-session-fixture"),
            tools
                .path()
                .join(format!("{FIXTURE_NAME}{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        Self {
            child: serve(home.path()),
            endpoint: paneflow_home::host_endpoint_path(home.path()),
            home,
            tools,
            work: tempfile::tempdir().unwrap(),
        }
    }

    fn is_killed_and_started_again(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.child = serve(self.home.path());
    }

    fn client(&self) -> HostClient {
        wait_for("the server's answer", || {
            HostClient::connect(&self.endpoint, &ClientHello::local("program-events")).ok()
        })
    }

    fn fixture(&self) -> PathBuf {
        self.tools
            .path()
            .join(format!("{FIXTURE_NAME}{}", std::env::consts::EXE_SUFFIX))
    }

    fn follow(&self, params: Value) -> Follower {
        let (link, events) = wait_for("a link", || {
            Link::open_with_channel(&self.endpoint, LinkHello::new("cli", "program-events", "0"))
                .ok()
        });
        let header = link.follow("events.follow", params).unwrap();
        Follower {
            link,
            events,
            header,
            seen: Vec::new(),
        }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.client()
            .call(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn create(&self, shell: &Path, args: &[&str]) -> SessionId {
        let system = if cfg!(windows) {
            format!("{}\\System32", std::env::var("SystemRoot").unwrap())
        } else {
            "/usr/bin".to_owned()
        };
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            [self.tools.path().to_path_buf(), PathBuf::from(system)]
                .into_iter()
                .chain(std::env::split_paths(&inherited)),
        )
        .unwrap();
        self.client()
            .create(&CreateSession {
                shell: Some(shell.display().to_string()),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                cwd: Some(self.work.path().display().to_string()),
                env: BTreeMap::from([
                    ("PATH".to_owned(), path.to_str().unwrap().to_owned()),
                    (KEPT_VARIABLE.to_owned(), SECRET.to_owned()),
                ]),
                cols: Some(200),
                rows: Some(50),
                ..CreateSession::default()
            })
            .unwrap()
            .manifest
            .session
    }

    fn emit(&self, reports: &[&str]) -> SessionId {
        let args: Vec<&str> = std::iter::once("emit")
            .chain(reports.iter().copied())
            .collect();
        self.create(&self.fixture(), &args)
    }

    fn shell(&self) -> SessionId {
        if cfg!(windows) {
            self.create(Path::new("cmd.exe"), &["/Q", "/D"])
        } else {
            let rcfile = self.home.path().join("empty-bashrc");
            std::fs::write(&rcfile, "").unwrap();
            self.create(
                Path::new("/bin/bash"),
                &["--rcfile", rcfile.to_str().unwrap()],
            )
        }
    }

    fn type_line(&self, session: &SessionId, line: &str) {
        let mut client = self.client();
        let generation = client.inspect(session).unwrap().manifest.generation;
        client
            .input(session, generation, format!("{line}\r").as_bytes())
            .unwrap();
    }

    fn records(&self, session: &SessionId) -> Vec<Value> {
        self.call("session.program_records", json!({"session": session}))["records"]
            .as_array()
            .unwrap()
            .clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(mut client) =
            HostClient::connect(&self.endpoint, &ClientHello::local("program-events"))
        {
            let _ = client.shut_down(json!({"force": true}));
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn nested_tasks_tell_every_change_and_each_of_the_six_removal_reasons() {
    let server = Server::start();
    let mut follower = server.follow(json!({"types": ["terminal.*"]}));
    let session = server.emit(&[
        "7501;state=working:id=build:app=cargo:title=QnVpbGQh",
        "7501;state=working:id=build/test:progress=10",
    ]);

    let build = follower.changed(&session);
    assert_eq!(build["id"], "build");
    assert_eq!(build["state"], "working");
    assert_eq!(build["app"], "cargo");
    assert_eq!(build["title"], "Build!");
    assert!(build["updated_at_ms"].as_u64().is_some_and(|at| at > 0));
    let test = follower.changed(&session);
    assert_eq!(test["id"], "build/test");
    assert_eq!(test["progress"], 10);
    assert!(test.get("app").is_none(), "{test}");
    assert_eq!(test["effective_app"], "cargo");
    assert_eq!(test["owner"]["pid"], build["owner"]["pid"]);
    assert!(test["owner"]["pid"].is_u64(), "{test}");
    let first_generation = build["generation"].as_u64().expect("a generation");
    assert_ne!(test["generation"], build["generation"]);

    for (report, field, expected) in [
        (
            "7501;state=working:id=build/test:progress=60",
            "progress",
            json!(60),
        ),
        (
            "7501;state=blocked:id=build/test:kind=question",
            "kind",
            json!("question"),
        ),
        (
            "7501;state=working:id=build:msg=YWdhaW4=",
            "msg",
            json!("again"),
        ),
    ] {
        server.type_line(&session, report);
        assert_eq!(follower.changed(&session)[field], expected, "{report}");
    }
    let listed = server.records(&session);
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[0]["msg"], "again");
    assert_eq!(listed[1]["state"], "blocked");
    assert_eq!(listed[0]["generation"], first_generation);
    assert_eq!(listed[1]["generation"], test["generation"]);

    server.type_line(&session, "7501;state=clear:id=build");
    assert_eq!(
        follower.removed(&session),
        json!({"ids": ["build", "build/test"], "reason": "clear"})
    );
    server.type_line(&session, "7501;state=done:id=build");
    let again = follower.changed(&session);
    assert!(again["generation"].as_u64().unwrap() > first_generation);
    server.type_line(&session, "7501;state=clear:id=build");
    follower.removed(&session);

    server.type_line(&session, "7501;state=working:id=deploy");
    server.type_line(&session, "7501;state=done:id=deploy/plan");
    follower.changed(&session);
    follower.changed(&session);
    server.type_line(&session, "133;A");
    assert_eq!(
        follower.removed(&session),
        json!({"ids": ["deploy"], "reason": "prompt"})
    );

    server.type_line(&session, "ris");
    assert_eq!(
        follower.removed(&session),
        json!({"ids": ["deploy/plan"], "reason": "reset"})
    );

    server.type_line(&session, "ids 257");
    let evicted = follower.until("an eviction", |event| event["type"] == REMOVED);
    assert_eq!(
        evicted["data"],
        json!({"ids": ["job0"], "reason": "evicted"})
    );
    wait_for("the last of 257 records", || {
        let listed = server.records(&session);
        (listed.len() == 256 && listed.iter().any(|record| record["id"] == "job256")).then_some(())
    });

    server.type_line(&session, "7501;state=done:id=job1");
    server.type_line(&session, "exit");
    let mut gone = Vec::new();
    while gone.len() < 255 {
        let event = follower.until("the removals of the exit", |event| event["type"] == REMOVED);
        assert_eq!(event["data"]["reason"], "child_exited", "{event}");
        gone.extend(event["data"]["ids"].as_array().unwrap().clone());
    }
    assert!(!gone.contains(&json!("job1")), "{gone:?}");
    follower.until("the exit", |event| {
        event["type"] == "terminal.exited" && event["session"] == session.as_str()
    });
    let left = server.records(&session);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["id"], "job1");

    let shell = server.shell();
    let program = server.fixture().display().to_string();
    if cfg!(windows) {
        server.type_line(
            &shell,
            &format!("start /b \"\" \"{program}\" emit \"7501;state=working:id=moved\" <nul"),
        );
    } else {
        server.type_line(
            &shell,
            &format!("'{program}' emit '7501;state=working:id=moved' </dev/null &"),
        );
    }
    assert_eq!(follower.changed(&shell)["id"], "moved");
    let next = if cfg!(windows) {
        format!("\"{program}\" idle")
    } else {
        "sleep 600".to_owned()
    };
    server.type_line(&shell, &next);
    assert_eq!(
        follower.removed(&shell),
        json!({"ids": ["moved"], "reason": "foreground"})
    );
}

#[test]
fn a_program_that_floods_its_status_costs_no_other_pane_an_event_and_ends_on_its_last_state() {
    let server = Server::start();
    let mut live = server.follow(json!({"types": ["terminal.*"]}));
    let start = live.header["seq"].as_u64().unwrap();
    let epoch = live.header["epoch"].clone();
    let quiet = server.emit(&["7501;state=working:id=quiet:progress=7"]);
    assert_eq!(live.changed(&quiet)["progress"], 7);

    let noisy = server.emit(&[]);
    server.type_line(&noisy, &format!("storm {STORM}"));
    let last = live.until("the last state of the storm", |event| {
        event["type"] == CHANGED && event["data"]["record"]["state"] == "done"
    });
    assert_eq!(last["session"], noisy.as_str());
    assert_eq!(last["data"]["record"]["title"], "last");
    let told = live
        .seen
        .iter()
        .filter(|event| event["type"] == CHANGED && event["session"] == noisy.as_str())
        .count() as u64;
    assert!(
        told < STORM / 2,
        "{told} events for {STORM} reports: nothing was merged"
    );
    assert_eq!(server.records(&noisy).len(), 1);
    assert_eq!(server.records(&noisy)[0]["title"], "last");

    server.type_line(&quiet, "7501;state=done:id=quiet");
    assert_eq!(live.changed(&quiet)["state"], "done");
    let mut resumed =
        server.follow(json!({"types": ["terminal.*"], "since": start, "epoch": epoch}));
    assert_eq!(resumed.changed(&quiet)["progress"], 7);
    assert_eq!(resumed.changed(&quiet)["state"], "done");
}

#[test]
fn hostile_status_texts_are_told_bounded_and_without_control_characters() {
    let server = Server::start();
    let mut follower = server.follow(json!({"types": ["terminal.*"]}));
    let too_long = format!("7501;state=working:id=long:title={}", "QUFB".repeat(80));
    let session = server.emit(&[
        "7501;state=working:id=a/../b",
        "7501;state=working:id=x:title=G10wO3B3bmVkBw==",
        "7501;state=working:id=y:title=YeKArmI=",
        "7501;state=working:id=y:progress=999",
        &too_long,
        "7501;state=nonsense:id=z",
        "7501;state=done:id=end",
    ]);
    follower.until("the last report", |event| {
        event["type"] == CHANGED && event["data"]["id"] == "end"
    });
    for event in follower
        .seen
        .iter()
        .filter(|event| event["session"] == session.as_str() && event["type"] == CHANGED)
    {
        let record = &event["data"]["record"];
        for field in ["id", "app", "effective_app", "title", "msg"] {
            let text = record[field].as_str().unwrap_or_default();
            assert!(text.len() <= 2048, "{event}");
            assert!(
                !text.contains(|c: char| c.is_control() || c == '\u{202E}'),
                "{event}"
            );
        }
        assert!(record["progress"].as_u64().unwrap_or(0) <= 100, "{event}");
        assert_ne!(event["data"]["id"], "z", "{event}");
    }
    assert!(server.records(&session).len() <= 6);
}

#[test]
fn the_resume_list_is_told_with_its_reason_and_never_its_command_or_variables() {
    let server = Server::start();
    let mut follower = server.follow(json!({"types": [RESUME]}));
    let session = server.shell();
    let work = server.work.path().display().to_string();
    let quote = |arg: &str| {
        if cfg!(windows) {
            format!("\"{arg}\"")
        } else {
            format!("'{arg}'")
        }
    };
    let report = format!("report:{FIXTURE_NAME},argv-dump,again");
    let steps: Vec<String> = [
        format!("cwd:{work}"),
        report.clone(),
        "await".into(),
        "clear".into(),
        "await".into(),
        report.clone(),
        "await".into(),
        "forged:nvim".into(),
        "await".into(),
        "report:".into(),
        "await".into(),
        report.clone(),
        "await".into(),
        "exit".into(),
    ]
    .iter()
    .map(|step| quote(step))
    .collect();
    server.type_line(
        &session,
        &format!("{FIXTURE_NAME} resume-report {}", steps.join(" ")),
    );

    let told = follower.resume(&session);
    assert_eq!(told["reason"], "report", "{told}");
    let record = &told["records"][0];
    assert_eq!(record["source"], "report", "{told}");
    assert_eq!(record["trusted"], true, "{told}");
    assert_eq!(record["rule"], "again", "{told}");
    assert_eq!(record["chosen"], true, "{told}");
    assert!(record["owner"]["pid"].is_u64(), "{told}");
    assert!(record["owner"]["name"].is_string(), "{told}");
    assert!(record["reported_at"].is_u64(), "{told}");
    assert!(record["cwd"].is_string(), "{told}");

    let listed = server.call("session.resume_records", json!({"session": session}));
    let row = &listed["records"][0];
    assert_eq!(
        row["env"],
        json!([format!("{KEPT_VARIABLE}={SECRET}")]),
        "{listed}"
    );
    assert!(row["program_path"].is_string(), "{listed}");
    let mut inspected = server.call("session.inspect", json!({"session": session}));
    assert!(
        inspected.pointer_mut("/launch/env").is_some_and(|env| {
            env.take();
            true
        }),
        "{inspected}"
    );
    assert!(!inspected.to_string().contains(SECRET), "{inspected}");

    let config = server.home.path().join("paneflow.json");
    std::fs::write(&config, rules(false)).unwrap();
    let told = follower.resume(&session);
    assert_eq!(told["reason"], "rules_changed", "{told}");
    assert_eq!(told["records"][0]["trusted"], false, "{told}");
    assert_eq!(told["records"][0]["untrusted_reason"], "no_rule", "{told}");
    std::fs::write(&config, rules(true)).unwrap();
    let told = follower.resume(&session);
    assert_eq!(told["reason"], "rules_changed", "{told}");
    assert_eq!(told["records"][0]["trusted"], true, "{told}");

    server.type_line(&session, "");
    assert_eq!(
        follower.resume(&session),
        json!({"records": [], "reason": "clear"})
    );
    server.type_line(&session, "");
    assert_eq!(follower.resume(&session)["reason"], "report");
    server.type_line(&session, "");
    server.type_line(&session, "");
    assert_eq!(
        follower.resume(&session),
        json!({"records": [], "reason": "rejected"})
    );
    server.type_line(&session, "");
    assert_eq!(follower.resume(&session)["reason"], "report");
    server.type_line(&session, "");
    assert_eq!(
        follower.resume(&session),
        json!({"records": [], "reason": "owner_exited"})
    );
    server.type_line(&session, &format!("{FIXTURE_NAME} idle"));
    let told = follower.resume(&session);
    assert_eq!(told["reason"], "detected", "{told}");
    assert_eq!(told["records"][0]["source"], "detected", "{told}");

    for event in &follower.seen {
        assert!(!event.to_string().contains(SECRET), "{event}");
        for record in event["data"]["records"].as_array().unwrap() {
            for withheld in ["command", "reported_command", "env", "program_path"] {
                assert!(record.get(withheld).is_none(), "{event}");
            }
        }
    }
}

#[test]
fn a_restart_chooses_the_agent_a_wrapper_ran_in_front_and_never_runs_another_instead() {
    let mut server = Server::start();
    let session = server.shell();
    let later = format!(
        "{FIXTURE_NAME} await-file go {} {FIXTURE_NAME} resume-report report:{FIXTURE_NAME},idle",
        if cfg!(windows) { "&" } else { ";" }
    );
    let background = if cfg!(windows) {
        format!("start /b \"\" cmd /d /c \"{later}\" <nul")
    } else {
        format!("({later}) </dev/null &")
    };
    server.type_line(&session, &background);
    let agent = format!(
        "alias.agent=!{FIXTURE_NAME} resume-report report:{FIXTURE_NAME},argv-dump,again await"
    );
    let quote = if cfg!(windows) { '"' } else { '\'' };
    server.type_line(&session, &format!("git -c {quote}{agent}{quote} agent"));
    let resumes = || {
        server.call("session.resume_records", json!({"session": session}))["records"]
            .as_array()
            .unwrap()
            .clone()
    };
    let reported = wait_for("the agent's report", || resumes().first().cloned());
    let owner = reported["owner"]["pid"].clone();
    wait_for("the agent in front", || {
        let shown = server.call("session.inspect", json!({"session": session}));
        (shown["facts"]["foreground"]["pid"] == owner).then_some(())
    });
    std::fs::write(server.work.path().join("go"), "").unwrap();
    let both = wait_for("the later report", || {
        let records = resumes();
        (records.len() == 2).then_some(records)
    });
    for record in &both {
        assert_eq!(
            record["chosen"],
            record["owner"]["pid"] == owner,
            "{both:#?}"
        );
    }

    server.is_killed_and_started_again();
    let candidate = wait_for("the program to resume", || {
        server.client().inspect(&session).ok()?.resume_candidate
    });
    assert_eq!(u64::from(candidate.owner_pid), owner.as_u64().unwrap());
    let resumed = server
        .client()
        .restart_resuming(
            &session,
            None,
            &paneflow_host::host::ResumeRequest {
                record: Some(candidate.record),
            },
        )
        .unwrap();
    let attempt = resumed.resume_attempt.unwrap();
    assert_eq!(attempt.record, Some(candidate.record));
    assert_eq!(attempt.reason.as_deref(), Some("wrapped"));
    assert_eq!(attempt.pid, None);
    let shown = server.call("session.inspect", json!({"session": session}));
    assert_eq!(shown["live"], true, "{shown}");
}

fn git_itself() -> PathBuf {
    if !cfg!(target_os = "macos") {
        return "git".into();
    }
    let asked = std::process::Command::new("git")
        .arg("--exec-path")
        .output()
        .unwrap();
    let programs = String::from_utf8(asked.stdout).unwrap();
    let git = Path::new(programs.trim()).join("git");
    assert!(git.is_file(), "{git:?}");
    git
}

#[test]
fn a_wrapper_that_starts_a_command_many_times_a_second_tells_one_foreground() {
    let server = Server::start();
    let mut follower = server.follow(json!({"types": ["terminal.*"]}));
    let builds = format!(
        "alias.build=!for unit in $(seq 1 40); do printf '\\033]2;unit %s\\007' $unit; {FIXTURE_NAME} delayed-exit 20 0; done; {FIXTURE_NAME} emit '7501;state=done:id=built'"
    );
    let session = server.create(&git_itself(), &["-c", &builds, "build"]);
    follower.until("the end of the build", |event| {
        event["type"] == CHANGED && event["data"]["id"] == "built"
    });
    let fronts: Vec<&Value> = follower
        .seen
        .iter()
        .filter(|event| event["session"] == session.as_str() && event["type"] == FOREGROUND)
        .collect();
    assert!(
        fronts.len() <= 3,
        "{} foreground events: {fronts:#?}",
        fronts.len()
    );
}
