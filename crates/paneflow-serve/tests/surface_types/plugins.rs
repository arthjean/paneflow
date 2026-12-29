use std::path::{Path, PathBuf};
use std::process::Command;

use paneflow_serve::surface_types::Restored;

use super::*;

#[path = "plugin_examples.rs"]
mod examples;

const FIXTURE: &str = include_str!("plugin_fixture.py");

fn python() -> PathBuf {
    let candidate = which::which("python3")
        .or_else(|_| which::which("python"))
        .unwrap();
    let result = Command::new(candidate)
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(result.status.success());
    PathBuf::from(String::from_utf8(result.stdout).unwrap().trim())
}

fn config(name: &str, path: &Path, fixture: &Path, revision: u32) -> String {
    format!(
        "paneflow.plugin{{ name = {name:?}, command = {{{path:?}, {fixture:?}, {revision:?}}}, settings = {{ test = true }}, env = {{ PANEFLOW_PLUGIN_FIXTURE = \"counter\" }} }}\n",
        path = path.to_str().unwrap(),
        fixture = fixture.to_str().unwrap(),
        revision = revision.to_string(),
    )
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let home = saved::new_home();
    let fixture = home.path().join("counter.py");
    std::fs::write(&fixture, FIXTURE).unwrap();
    (home, python(), fixture)
}

fn fixture_text(path: &Path) -> String {
    let until = Instant::now() + WAIT;
    loop {
        if let Ok(value) = std::fs::read_to_string(path)
            && !value.is_empty()
        {
            return value;
        }
        assert!(Instant::now() < until, "fixture did not write {path:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn loaded(client: &mut Client) -> Value {
    let until = Instant::now() + WAIT;
    loop {
        let status = ok(client, "config.status", json!({}));
        if status["found"] == true {
            return status;
        }
        assert!(Instant::now() < until, "config never loaded: {status}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_program_plugin_creates_calls_publishes_and_restores_through_the_server() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let (workspace, terminal) = saved::terminal(home.path(), &mut client);
    let mut events = saved::client(home.path());
    ok(&mut events, "events.follow", json!({}));
    let catalog = ok(&mut client, "surface_type.list", json!({}));
    assert_eq!(
        described(&catalog, "plugin_counter")["variants"][0]["name"],
        "plain"
    );
    let kind = described(&catalog, "plugin_counter");
    assert_eq!(kind["plugin"], "counter");
    assert_eq!(kind["description"], "Adds numbers.");
    let flavor = &kind["variants"][0];
    assert_eq!(flavor["description"], "A counter with no display.");
    assert_eq!(flavor["drag"], json!(["file"]));
    assert_eq!(flavor["drop"], json!(["file"]));
    let state = home.path().join("plugins/counter/state");
    let hello: Value = serde_json::from_str(&fixture_text(&state.join("hello"))).unwrap();
    assert_eq!(hello["host_id"], catalog["host_id"]);
    let made = ok(
        &mut client,
        "surface.create",
        json!({
            "variant": "plugin_counter",
            "surface_id": terminal,
            "options": {"from": 4}
        }),
    );
    let surface = made["surface_id"].as_u64().unwrap();
    let created = next(&mut events, |event| {
        about(event, "surface.created", surface)
    });
    assert_eq!(created["surface_id"], surface);
    ok(
        &mut client,
        "surface.event",
        json!({
            "workspace_id": workspace,
            "surface_id": surface,
            "event": {"type": "focus", "payload": {"action": "in"}}
        }),
    );
    assert_eq!(fixture_text(&state.join("focused")), surface.to_string());
    assert_eq!(count(&mut client, surface, 2), 6);
    let counted = next(&mut events, |event| {
        about(event, "surface.emitted", surface)
    });
    assert_eq!(counted["workspace_id"], workspace);
    assert_eq!(counted["data"]["payload"], json!({"count": 6}));
    drop(events);
    drop(client);
    server.stop();
    assert_eq!(
        std::fs::read_to_string(home.path().join("plugins/counter/state/stopped")).unwrap(),
        "yes"
    );

    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 0),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    server
        .worker()
        .restore_sessions(Restored::Everything, || ());
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    assert_eq!(count(&mut client, surface, 3), 9);
    let mut events = saved::client(home.path());
    ok(&mut events, "events.follow", json!({}));
    close(&mut client, surface);
    let closed = next(&mut events, |event| about(event, "surface.closed", surface));
    assert_eq!(closed["surface_id"], surface);
    assert_eq!(fixture_text(&state.join("closed")), surface.to_string());
    drop(events);
    drop(client);
    server.stop();
}

#[test]
fn config_identifies_the_lines_for_invalid_declarations_and_incompatible_revisions() {
    let (home, executable, fixture) = setup();
    let missing = home.path().join("no-program");
    let body = config("relative", Path::new("relative"), &fixture, 1)
        + &config("missing", &missing, &fixture, 1)
        + &config("counter", &executable, &fixture, 1)
        + &config("counter", &executable, &fixture, 1)
        + &config("future", &executable, &fixture, 99)
        + &config("disabled", &executable, &fixture, 1)
            .replace("settings =", "enabled = false, settings =");
    std::fs::write(home.path().join("init.lua"), body).unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    let status = loaded(&mut client);
    let problems = status["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 4, "{status}");
    assert!(!home.path().join("plugins/disabled").exists());
    assert_eq!(
        refused(
            &mut client,
            "server.plugin_restart",
            json!({"name": "unknown"})
        )["code"],
        "not_found"
    );
    assert_eq!(
        refused(
            &mut client,
            "server.plugin_restart",
            json!({"name": "disabled"})
        )["code"],
        "conflict"
    );
    for (line, text) in [
        (1, "absolute"),
        (2, "regular file"),
        (4, "already declared"),
        (5, "outside the server"),
    ] {
        assert!(
            problems.iter().any(|problem| {
                problem["line"] == line
                    && problem["file"]
                        .as_str()
                        .is_some_and(|file| file.ends_with("init.lua"))
                    && problem["message"]
                        .as_str()
                        .is_some_and(|message| message.contains(text))
            }),
            "{status}"
        );
    }
    let catalog = ok(&mut client, "surface_type.list", json!({}));
    assert_eq!(
        catalog["types"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|ty| ty["name"] == "plugin_counter")
            .count(),
        1
    );
    drop(client);
    server.stop();
}

#[test]
fn the_plugin_protocol_reports_an_error_cancels_a_request_and_reports_a_departure() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let (_, terminal) = saved::terminal(home.path(), &mut client);
    let surface = ok(
        &mut client,
        "surface.create",
        json!({"variant": "plugin_counter", "surface_id": terminal}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    let request = |client: &mut Client, by| {
        refused(
            client,
            "surface.call",
            json!({
                "surface_id": surface, "method": "add", "args": {"by": by}
            }),
        )
    };
    assert_eq!(
        request(&mut client, -1)["message"],
        "out_of_range: the counter only goes up"
    );
    assert_eq!(
        request(&mut client, -2)["message"],
        "the plugin did not answer before the deadline"
    );
    let state = home.path().join("plugins/counter/state");
    assert_eq!(fixture_text(&state.join("canceled")), "abandoned");
    ok(
        &mut client,
        "server.plugin_restart",
        json!({"name": "counter"}),
    );
    until("the explicitly restarted plugin is ready", || {
        can_call(&mut client, surface)
    });
    assert_eq!(request(&mut client, -3)["message"], "the counter retired");
    until("the voluntary departure is reported", || {
        plugin_status(&mut client, "counter")["availability"]["reason"] == "plugin_stopped"
    });
    let stopped = plugin_status(&mut client, "counter");
    assert!(stopped["availability"]["retry_at"].is_null());
    assert!(stopped["pid"].is_null());
    drop(client);
    server.stop();
}

#[cfg(windows)]
struct FixtureProcess(std::os::windows::io::OwnedHandle);

#[cfg(target_os = "linux")]
struct FixtureProcess(u32);

#[cfg(any(windows, target_os = "linux"))]
impl FixtureProcess {
    fn named(file: &Path) -> Self {
        let until = Instant::now() + WAIT;
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(file)
                && let Ok(pid) = pid.parse::<u32>()
            {
                break pid;
            }
            assert!(
                Instant::now() < until,
                "fixture reports its PID at {file:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let process = Self::at(pid);
        assert!(
            process.running(),
            "fixture process {pid} must still be running"
        );
        process
    }

    #[cfg(windows)]
    fn at(pid: u32) -> Self {
        use std::os::windows::io::FromRawHandle as _;

        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!handle.is_null(), "fixture process {pid} exists");
        Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) })
    }

    #[cfg(target_os = "linux")]
    fn at(pid: u32) -> Self {
        Self(pid)
    }

    #[cfg(windows)]
    fn running(&self) -> bool {
        use std::os::windows::io::AsRawHandle as _;

        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    #[cfg(target_os = "linux")]
    fn running(&self) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", self.0))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                    .map(str::to_owned)
            })
            .is_some_and(|state| !matches!(state.as_str(), "Z" | "X"))
    }

    fn wait_until_stopped(&self) {
        let until = Instant::now() + WAIT;
        while self.running() {
            assert!(Instant::now() < until, "fixture process is still running");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn the_worker_ends_a_plugin_and_its_child_when_the_plugin_ignores_shutdown() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("stubborn", &executable, &fixture, 1),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let state = home.path().join("plugins/stubborn/state");
    let processes = [
        FixtureProcess::named(&state.join("process")),
        FixtureProcess::named(&state.join("descendant")),
    ];
    drop(client);
    server.stop();
    for process in &processes {
        process.wait_until_stopped();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn shutdown_cancels_a_plugin_that_has_not_finished_its_handshake() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("starting", &executable, &fixture, 1),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let worker = Arc::clone(server.worker());
    let process = FixtureProcess::named(&home.path().join("plugins/starting/state/process"));
    let mut client = saved::client(home.path());
    let starting = plugin_status(&mut client, "starting");
    assert_eq!(starting["availability"]["state"], "starting");
    assert_eq!(starting["availability"]["reason"], "plugin_starting");
    drop(client);
    server.stop();
    process.wait_until_stopped();
    let status = worker.config.status();
    assert!(
        status.problems.iter().any(|problem| {
            problem
                .message
                .contains("the server stopped while the plugin started")
        }),
        "{status:?}"
    );
}

#[cfg(any(windows, target_os = "linux"))]
struct CrashFixture {
    server: std::process::Child,
    marker: PathBuf,
}

#[cfg(any(windows, target_os = "linux"))]
impl Drop for CrashFixture {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.marker, "");
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn the_plugin_and_its_child_stop_when_the_worker_is_killed() {
    const TEST_HOME: &str = "PANEFLOW_PLUGIN_CRASH_CHECK_HOME";
    if let Some(home) = std::env::var_os(TEST_HOME) {
        let _server = support::open(Path::new(&home)).unwrap();
        loop {
            std::thread::park();
        }
    }

    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("crash-check", &executable, &fixture, 1),
    )
    .unwrap();
    let state = home.path().join("plugins/crash-check/state");
    let mut test = CrashFixture {
        server: Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                crate::child::name(the_plugin_and_its_child_stop_when_the_worker_is_killed),
            ])
            .env(TEST_HOME, home.path())
            .spawn()
            .unwrap(),
        marker: state.join("end-fixture"),
    };
    let processes = [
        FixtureProcess::named(&state.join("process")),
        FixtureProcess::named(&state.join("descendant")),
    ];
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    drop(client);
    test.server.kill().unwrap();
    test.server.wait().unwrap();
    for process in &processes {
        process.wait_until_stopped();
    }
}

fn plugin_status(client: &mut Client, name: &str) -> Value {
    let status = ok(client, "server.status", json!({}));
    status["plugins"]
        .as_array()
        .and_then(|plugins| plugins.iter().find(|plugin| plugin["name"] == name))
        .cloned()
        .unwrap_or(Value::Null)
}

fn until(message: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn can_call(client: &mut Client, surface: u64) -> bool {
    client
        .call(
            "surface.call",
            json!({"surface_id": surface, "method": "add", "args": {"by": 0}}),
            WAIT,
        )
        .is_ok()
}

fn configured(home: &Path) -> (support::Server, Client, u64, u64) {
    let server = support::open(home).unwrap();
    let mut client = saved::client(home);
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    let (_, terminal) = saved::terminal(home, &mut client);
    let surface = ok(
        &mut client,
        "surface.create",
        json!({"variant": "plugin_counter", "surface_id": terminal}),
    )["surface_id"]
        .as_u64()
        .unwrap();
    (server, client, terminal, surface)
}

#[test]
fn a_stopping_server_asks_a_plugin_again_only_when_its_storage_failed() {
    for (code, kept) in [("storage_error", 6), ("plugin_error", 4)] {
        let (home, executable, fixture) = setup();
        std::fs::write(
            home.path().join("init.lua"),
            config("counter", &executable, &fixture, 1),
        )
        .unwrap();
        let (server, mut client, _, surface) = configured(home.path());
        let state = home.path().join("plugins/counter/state");
        let (unsaved, asked) = (state.join("unsaved"), state.join("asked"));
        assert_eq!(count(&mut client, surface, 4), 4);
        until("the first count is saved", || {
            !saved::files_of(home.path(), surface).is_empty()
        });
        std::fs::write(&unsaved, code).unwrap();
        assert_eq!(count(&mut client, surface, 2), 6);
        fixture_text(&asked);
        until("the request is over", || {
            std::fs::remove_file(&asked).is_ok()
        });
        drop(client);
        let freed = std::thread::spawn(move || {
            fixture_text(&asked);
            until("the storage works again", || {
                std::fs::remove_file(&unsaved).is_ok()
            });
        });
        server.stop();
        freed.join().unwrap();

        let server = support::open(home.path()).unwrap();
        server
            .worker()
            .restore_sessions(Restored::Everything, || ());
        let mut client = saved::client(home.path());
        assert_eq!(loaded(&mut client)["problems"], json!([]));
        assert_eq!(count(&mut client, surface, 0), kept, "{code}");
        drop(client);
        server.stop();
    }
}

#[test]
fn a_crashed_plugin_reports_its_retry_and_restores_its_surface() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let (server, mut client, _, surface) = configured(home.path());
    assert_eq!(count(&mut client, surface, 14), 14);
    until("the checkpoint is saved", || {
        !saved::files_of(home.path(), surface).is_empty()
    });
    let first = plugin_status(&mut client, "counter");
    assert_eq!(first["version"], "fixture-v1");
    assert_eq!(first["creators"], json!(["plugin_counter"]));
    let mut events = saved::client(home.path());
    ok(&mut events, "events.follow", json!({}));
    refused(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "add", "args": {"by": -10}}),
    );
    let event = next(&mut events, |event| event["type"] == "plugins_changed");
    assert!(event["data"]["generation"].as_u64().unwrap() > 0);
    let crashed = plugin_status(&mut client, "counter");
    assert_eq!(crashed["availability"]["reason"], "plugin_crashed");
    assert!(crashed["availability"]["retry_at"].is_string());
    let shown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    assert_eq!(shown["surface"]["availability"]["reason"], "plugin_crashed");
    until("the same surface runs from its checkpoint", || {
        ok(
            &mut client,
            "surface.describe",
            json!({"surface_id": surface}),
        )["surface"]["live"]
            == true
    });
    let started = plugin_status(&mut client, "counter");
    assert_eq!(started["restarts"], 1);
    assert_ne!(started["pid"], first["pid"]);
    assert!(started["last_error"]["at"].is_string());
    assert_eq!(count(&mut client, surface, 1), 15);
    drop(client);
    drop(events);
    server.stop();
}

#[test]
fn reload_keeps_a_working_plugin_until_a_replacement_can_run_and_removes_its_types() {
    let (home, executable, fixture) = setup();
    let init = home.path().join("init.lua");
    std::fs::write(&init, config("counter", &executable, &fixture, 1)).unwrap();
    let (server, mut client, _, surface) = configured(home.path());
    let original = plugin_status(&mut client, "counter");
    assert_eq!(count(&mut client, surface, 4), 4);

    std::fs::write(&init, config("counter", &executable, &fixture, 99)).unwrap();
    let report = ok(&mut client, "config.reload", json!({}));
    assert!(report["problems"].as_array().unwrap().iter().any(|entry| {
        entry["message"]
            .as_str()
            .unwrap_or_default()
            .contains("outside the server")
    }));
    assert_eq!(
        plugin_status(&mut client, "counter")["pid"],
        original["pid"]
    );
    assert_eq!(count(&mut client, surface, 5), 9);

    std::fs::write(&init, config("counter", &executable, &fixture, 0)).unwrap();
    assert_eq!(
        ok(&mut client, "config.reload", json!({}))["problems"],
        json!([])
    );
    let replaced = plugin_status(&mut client, "counter");
    assert_ne!(replaced["pid"], original["pid"]);
    assert_eq!(replaced["restarts"], 1);
    assert_eq!(count(&mut client, surface, 1), 10);

    ok(
        &mut client,
        "server.plugin_restart",
        json!({"name": "counter"}),
    );
    assert_ne!(
        plugin_status(&mut client, "counter")["pid"],
        replaced["pid"]
    );
    assert_eq!(count(&mut client, surface, 1), 11);

    std::fs::write(&init, "").unwrap();
    assert_eq!(
        ok(&mut client, "config.reload", json!({}))["problems"],
        json!([])
    );
    assert!(plugin_status(&mut client, "counter").is_null());
    let shown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    assert_eq!(shown["surface"]["availability"]["reason"], "type_missing");
    drop(client);
    server.stop();
}

#[test]
fn a_plugin_that_does_not_start_says_why_in_its_own_words() {
    const SILENT: &str = "import sys; sys.exit('a private detail')";
    const LEAVING: &str = "import json, sys; sys.stdin.readline(); print(json.dumps({'type': 'bye', 'reason': 'the shop needs a key'}), flush=True)";
    let home = saved::new_home();
    let program = python();
    let declared = |name: &str, script: &str| {
        format!(
            "paneflow.plugin{{ name = {name:?}, command = {{{:?}, \"-c\", {script:?}}} }}\n",
            program.to_str().unwrap()
        )
    };
    std::fs::write(
        home.path().join("init.lua"),
        declared("leaving", LEAVING) + &declared("silent", SILENT),
    )
    .unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    let report = loaded(&mut client);
    let problems = report["problems"].to_string();
    assert!(problems.contains("the shop needs a key"), "{report}");
    let leaving = plugin_status(&mut client, "leaving");
    assert_eq!(
        leaving["last_error"]["message"],
        "The plugin refused to start."
    );
    assert_eq!(
        leaving["last_error"]["plugin_message"],
        "the shop needs a key"
    );
    let silent = plugin_status(&mut client, "silent");
    assert_eq!(
        silent["last_error"]["message"],
        "The plugin could not start."
    );
    assert!(silent["last_error"].get("plugin_message").is_none());
    drop(client);
    server.stop();
}

#[test]
fn a_stalled_surface_is_reported_without_holding_the_terminal_and_its_plugin_recovers() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let (server, mut client, terminal, surface) = configured(home.path());
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    std::thread::scope(|scope| {
        let hung = scope.spawn(|| {
            let mut asks = Client::connect(&endpoint, "hung").unwrap();
            refused(
                &mut asks,
                "surface.call",
                json!({"surface_id": surface, "method": "add", "args": {"by": -11}}),
            )
        });
        until("the stalled surface is visible before a restart", || {
            ok(
                &mut client,
                "surface.describe",
                json!({"surface_id": surface}),
            )["surface"]["availability"]["reason"]
                == "plugin_unresponsive"
        });
        let terminal = ok(
            &mut client,
            "surface.describe",
            json!({"surface_id": terminal}),
        );
        assert_eq!(terminal["surface"]["live"], true);
        let _ = hung.join().unwrap();
    });
    until("the plugin restarted and lost its stall", || {
        plugin_status(&mut client, "counter")["restarts"] == 1 && can_call(&mut client, surface)
    });
    assert_eq!(count(&mut client, surface, 1), 1);
    drop(client);
    server.stop();
}

#[test]
fn the_sixth_crash_leaves_the_plugin_stopped_until_a_local_restart() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let (server, mut client, _, surface) = configured(home.path());
    for restarted in 1..=6 {
        let _ = refused(
            &mut client,
            "surface.call",
            json!({
                "surface_id": surface, "method": "add", "args": {"by": -10}
            }),
        );
        if restarted < 6 {
            until("the plugin recovered again", || {
                plugin_status(&mut client, "counter")["restarts"] == restarted
                    && client
                        .call(
                            "surface.call",
                            json!({
                                "surface_id": surface, "method": "add", "args": {"by": 0}
                            }),
                            WAIT,
                        )
                        .is_ok()
            });
        }
    }
    until("the retry budget has been exhausted", || {
        plugin_status(&mut client, "counter")["availability"]["reason"] == "plugin_failed"
    });
    let failed = plugin_status(&mut client, "counter");
    assert_eq!(failed["restarts"], 5);
    assert!(failed["availability"]["retry_at"].is_null());
    let shown = ok(
        &mut client,
        "surface.describe",
        json!({"surface_id": surface}),
    );
    assert_eq!(shown["surface"]["availability"]["reason"], "plugin_failed");
    ok(
        &mut client,
        "server.plugin_restart",
        json!({"name": "counter"}),
    );
    assert_eq!(plugin_status(&mut client, "counter")["restarts"], 6);
    assert_eq!(count(&mut client, surface, 1), 1);
    drop(client);
    server.stop();
}

#[test]
fn the_local_init_script_can_request_a_plugin_restart() {
    let (home, executable, fixture) = setup();
    let body = config("counter", &executable, &fixture, 1)
        + "paneflow.after(0.25, function() assert(paneflow.plugin.restart('counter')) end)\n";
    std::fs::write(home.path().join("init.lua"), body).unwrap();
    let server = support::open(home.path()).unwrap();
    let mut client = saved::client(home.path());
    assert_eq!(loaded(&mut client)["problems"], json!([]));
    until("the init timer restarted the local plugin", || {
        let problems = ok(&mut client, "config.status", json!({}));
        assert_eq!(problems["timer_errors"], 0, "{problems}");
        plugin_status(&mut client, "counter")["restarts"] == 1
    });
    drop(client);
    server.stop();
}

#[test]
fn a_block_fault_reports_its_stack_and_keeps_the_other_block_running() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let (server, mut client, terminal, surface) = configured(home.path());
    let other = ok(
        &mut client,
        "surface.create",
        json!({
            "variant": "plugin_counter", "surface_id": terminal,
        }),
    )["surface_id"]
        .as_u64()
        .unwrap();
    let first = plugin_status(&mut client, "counter");
    assert_eq!(count(&mut client, other, 2), 2);
    refused(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "add", "args": {"by": -12}}),
    );
    until("the fault is shown on its surface", || {
        ok(
            &mut client,
            "surface.describe",
            json!({"surface_id": surface}),
        )["surface"]["availability"]["reason"]
            == "plugin_block_failed"
    });
    let plugin = plugin_status(&mut client, "counter");
    assert_eq!(plugin["pid"], first["pid"]);
    assert_eq!(
        plugin["last_error"]["plugin_message"],
        "the counter stopped count:1"
    );
    assert_eq!(count(&mut client, other, 1), 3);
    ok(
        &mut client,
        "server.plugin_restart",
        json!({"name": "counter"}),
    );
    until("manual restart tried the failed block again", || {
        can_call(&mut client, surface)
    });
    drop(client);
    server.stop();
}

#[test]
fn an_excess_of_unsupported_plugin_frames_counts_as_a_crash() {
    let (home, executable, fixture) = setup();
    std::fs::write(
        home.path().join("init.lua"),
        config("counter", &executable, &fixture, 1),
    )
    .unwrap();
    let (server, mut client, _, surface) = configured(home.path());
    refused(
        &mut client,
        "surface.call",
        json!({"surface_id": surface, "method": "add", "args": {"by": -13}}),
    );
    until("the plugin's failure reason is reported", || {
        plugin_status(&mut client, "counter")["last_error"]["message"]
            == "the plugin sent too many unsupported control messages"
    });
    until("the plugin recovered from the failed run", || {
        plugin_status(&mut client, "counter")["restarts"] == 1 && can_call(&mut client, surface)
    });
    drop(client);
    server.stop();
}
