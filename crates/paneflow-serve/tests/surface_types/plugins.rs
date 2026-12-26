use std::path::{Path, PathBuf};
use std::process::Command;

use paneflow_serve::surface_types::Restored;

use super::*;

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
    let mut request = |by| {
        refused(
            &mut client,
            "surface.call",
            json!({
                "surface_id": surface,
                "method": "add",
                "args": {"by": by}
            }),
        )
    };
    assert_eq!(
        request(-1)["message"],
        "out_of_range: the counter only goes up"
    );
    assert_eq!(
        request(-2)["message"],
        "the plugin did not answer before the deadline"
    );
    let state = home.path().join("plugins/counter/state");
    assert_eq!(fixture_text(&state.join("canceled")), "abandoned");
    assert_eq!(request(-3)["message"], "the counter retired");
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
