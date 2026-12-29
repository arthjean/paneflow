#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
use paneflow_host::bootstrap::OWNER_LOCK_FILE_NAME;
use paneflow_host::process::ProcessIdentity;
use paneflow_host::protocol::ClientHello;
use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);

struct Stopped<'a>(&'a Path);

impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        let _ = command(self.0, &["server", "stop", "--yes"]).output();
    }
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .args(args)
        .env(paneflow_home::HOME_ENV, home)
        .env_remove(paneflow_home::SERVER_ENV)
        .env_remove("PANEFLOW_SOCKET_PATH")
        .env_remove("PANEFLOW_SURFACE_ID")
        .env_remove("PANEFLOW_AUTOSTART")
        .stdin(Stdio::null());
    command
}

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args).output().unwrap()
}

fn succeeded(home: &Path, args: &[&str]) -> Output {
    let output = run(home, args);
    assert!(output.status.success(), "{args:?}: {}", said(&output));
    output
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn printed(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn client(home: &Path) -> HostClient {
    HostClient::connect(
        &paneflow_home::host_endpoint_path(home),
        &ClientHello::local("server-options-test"),
    )
    .unwrap()
}

fn runs(home: &Path) -> bool {
    paneflow_host::bootstrap::OwnerLock::acquire(home, Duration::ZERO).is_err()
}

fn shell_running(home: &Path, script: &str) -> Value {
    let (shell, flag) = if cfg!(windows) {
        ("cmd.exe", "/c")
    } else {
        ("/bin/sh", "-c")
    };
    json!({"cwd": home, "shell": shell, "args": [flag, script]})
}

#[test]
fn a_start_passes_variables_and_options_to_a_new_server_only() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let mut start = command(
        home,
        &[
            "host",
            "start",
            "--json",
            "--env",
            "PF_GIVEN=from the flag",
            "--env",
            "PF_KEPT",
            "--",
            "--exit-empty",
        ],
    );
    let started = start.env("PF_KEPT", "from the terminal").output().unwrap();
    assert!(started.status.success(), "{}", said(&started));
    let started: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(started["started"], true, "{started}");
    let mut client = client(home);
    let status = client.call("server.status", json!({})).unwrap();
    assert_eq!(status["exit_empty"], true, "{status}");
    let written = home.join("written.txt");
    let script = if cfg!(windows) {
        "(echo %PF_GIVEN%/%PF_KEPT%)>written.txt"
    } else {
        "echo \"$PF_GIVEN/$PF_KEPT\" > written.txt"
    };
    client
        .call("session.create", shell_running(home, script))
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    while std::fs::read_to_string(&written).unwrap_or_default().trim()
        != "from the flag/from the terminal"
    {
        assert!(
            Instant::now() < deadline,
            "{:?}",
            std::fs::read_to_string(&written)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let again = succeeded(
        home,
        &[
            "host",
            "start",
            "--env",
            "PF_SECRET=hidden",
            "--",
            "--log-level=debug",
        ],
    );
    assert!(
        said(&again).contains("not applied: --env PF_SECRET, --log-level"),
        "{}",
        said(&again)
    );
    assert!(!said(&again).contains("hidden"));
    let unset = run(home, &["host", "start", "--env", "PF_NEVER_SET"]);
    assert!(said(&unset).contains("PF_NEVER_SET is not set"));
}

#[test]
fn server_start_starts_a_server_once_and_leaves_a_running_one_as_it_is() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let start = |options: &[&str]| {
        let args = [&["server", "start"], options].concat();
        command(home, &args)
            .env("PANEFLOW_AUTOSTART", "false")
            .output()
            .unwrap()
    };
    let refused = start(&[
        "--",
        "--extra-listen",
        "tcp://0.0.0.0:0",
        "--allow-anonymous",
    ]);
    assert_eq!(refused.status.code(), Some(1), "{}", said(&refused));
    assert!(
        said(&refused).contains("only loopback addresses are allowed"),
        "{}",
        said(&refused)
    );
    assert!(!runs(home));
    let elsewhere = run(home, &["-S", "lab", "server", "start"]);
    assert_eq!(elsewhere.status.code(), Some(3), "{}", said(&elsewhere));
    assert!(!runs(home));

    let answered = |output: &Output| {
        assert_eq!(output.status.code(), Some(0), "{}", said(output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let first = answered(&start(&["--json", "--", "--exit-empty"]));
    assert_eq!(first["started"], true, "{first}");
    assert_eq!(first["listeners"][0]["primary"], true, "{first}");
    let told = start(&[]);
    assert_eq!(told.status.code(), Some(0), "{}", said(&told));
    let url = paneflow_home::server_url(&paneflow_home::host_endpoint_path(home));
    let pid = &first["pid"];
    assert_eq!(
        printed(&told).trim_end(),
        format!("Paneflow server running at {url} (pid {pid})")
    );
    let again = start(&[
        "--json",
        "--env",
        "PF_SECRET=hidden",
        "--",
        "--log-level=debug",
    ]);
    assert!(
        said(&again).contains("not applied: --env PF_SECRET, --log-level")
            && !said(&again).contains("hidden"),
        "{}",
        said(&again)
    );
    let again = answered(&again);
    assert_eq!(again["started"], false, "{again}");
    assert_eq!(again["instance_id"], first["instance_id"]);
    let status = client(home).call("server.status", json!({})).unwrap();
    assert_eq!(status["exit_empty"], true, "{status}");
}

#[test]
fn a_start_option_the_server_refuses_is_reported_with_its_reason() {
    let home = tempfile::tempdir().unwrap();
    let refused = run(
        home.path(),
        &[
            "host",
            "start",
            "--",
            "--allow-anonymous",
            "--extra-listen",
            "tcp://0.0.0.0:0",
        ],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        said(&refused).contains("only loopback addresses are allowed"),
        "{}",
        said(&refused)
    );
    assert!(!runs(home.path()));
}

#[test]
fn a_start_that_keeps_administrator_rights_needs_them() {
    #[cfg(windows)]
    if paneflow_process::rights::integrity_of_this_process().unwrap()
        > paneflow_process::rights::ORDINARY_INTEGRITY
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    for asked in [
        &["host", "start", "--elevated"][..],
        &["host", "start", "--", "--elevated"],
    ] {
        let refused = run(home.path(), asked);
        assert_eq!(refused.status.code(), Some(1));
        let reason = if cfg!(windows) {
            "--elevated needs a terminal opened with Run as administrator"
        } else {
            "--elevated is only available on Windows"
        };
        assert!(said(&refused).contains(reason), "{}", said(&refused));
        assert!(!runs(home.path()));
    }
}

#[cfg(windows)]
#[test]
fn an_ordinary_program_refused_by_an_administrators_server_reads_why() {
    if paneflow_process::rights::integrity_of_this_process().unwrap()
        > paneflow_process::rights::ORDINARY_INTEGRITY
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let _closed =
        paneflow_host::server::bind_with_sddl(&endpoint, "administrator", "D:P(A;;GA;;;SY)")
            .unwrap();
    for asked in [
        &["ls"][..],
        &["host", "start"],
        &["host", "status"],
        &["server", "status"],
        &["server", "stop", "--yes"],
    ] {
        let answer = run(home, asked);
        let read = said(&answer) + &printed(&answer);
        assert!(
            read.contains("most likely runs with administrator rights")
                && read.contains("Run as administrator"),
            "{asked:?}: {read}"
        );
    }
}

#[test]
fn a_stop_if_idle_leaves_a_used_server_alone_and_a_discard_deletes_what_was_saved() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let state_dir = home.to_str().unwrap();
    let stop = |more: &[&str]| {
        let mut args = vec!["server", "stop", "--state-dir", state_dir];
        args.extend(more);
        run(elsewhere.path(), &args)
    };
    let none = stop(&["--if-idle"]);
    assert!(none.status.success());
    assert!(said(&none).contains("no server was running"));
    succeeded(home, &["host", "start"]);
    let mut client = client(home);
    let created = client
        .call(
            "session.create",
            shell_running(home, if cfg!(windows) { "pause" } else { "read line" }),
        )
        .unwrap();
    let refused = stop(&["--if-idle"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        said(&refused).contains(
            "the server has 1 running program and 1 other client connection, so it was not stopped"
        ),
        "{}",
        said(&refused)
    );
    assert!(runs(home));
    let unconfirmed = stop(&["--if-idle", "--discard"]);
    assert_eq!(unconfirmed.status.code(), Some(1));
    assert!(said(&unconfirmed).contains("--yes"));
    let deadline = Instant::now() + PATIENCE;
    while let Err(error) = client.call("session.stop", json!({"session": created["session"]})) {
        assert!(
            error.to_string().contains("still starting") && Instant::now() < deadline,
            "{error}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(client);
    while !stop(&["--if-idle"]).status.success() {
        assert!(Instant::now() < deadline, "the idle server never stopped");
    }
    assert!(!runs(home), "the command returns once the server has ended");
    let sessions = paneflow_home::host_sessions_dir_in(home);
    assert!(std::fs::read_dir(&sessions).unwrap().next().is_some());
    std::fs::write(home.join("paneflow.json"), "{}").unwrap();
    assert!(home.join("state.db").exists());
    for layout in [
        "session.json",
        "session.json.partial-1",
        "state.db.damaged-1",
        "state.db.bak",
    ] {
        std::fs::write(home.join(layout), "{}").unwrap();
    }
    let discarded = stop(&["--discard", "--yes"]);
    assert!(discarded.status.success(), "{}", said(&discarded));
    assert!(!sessions.exists());
    let layouts: Vec<_> = std::fs::read_dir(home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("session.json") || name.starts_with("state.db"))
        .collect();
    assert_eq!(layouts, ["state.db.bak"], "a copy the user made is kept");
    assert!(home.join("paneflow.json").exists(), "settings are kept");
}

#[test]
fn a_stop_if_idle_finds_a_server_whose_home_was_deleted() {
    stops_the_server_of_a_deleted_home(&["--if-idle"]);
}

#[test]
fn a_discard_finds_a_server_whose_home_was_deleted() {
    stops_the_server_of_a_deleted_home(&["--discard", "--yes"]);
}

struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn no_stop_or_restart_ends_the_server_of_another_home() {
    const ANOTHER_HOME: &str = "belongs to another state home";
    let folder = tempfile::tempdir().unwrap();
    let [home, other] = &["home", "other"].map(|name| folder.path().join(name));
    let saved = paneflow_home::host_sessions_dir_in(home).join("saved");
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::create_dir(other).unwrap();
    let endpoint = paneflow_home::host_endpoint_path(home);
    let server = Command::new(
        Path::new(crate::paneflow_executable())
            .with_file_name(paneflow_host::bootstrap::SERVER_EXECUTABLE_FILE_NAME),
    )
    .arg("--home")
    .arg(other)
    .args(["serve", "--endpoint"])
    .arg(&endpoint)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    let mut server = Killed(server);
    let deadline = Instant::now() + PATIENCE;
    while HostClient::connect(&endpoint, &ClientHello::local("server-options-test")).is_err() {
        assert!(Instant::now() < deadline, "the other server never answered");
        std::thread::sleep(Duration::from_millis(50));
    }

    for (asked, why) in [
        (&["stop", "--if-idle"][..], ANOTHER_HOME),
        (&["stop", "--if-idle", "--discard", "--yes"], ANOTHER_HOME),
        (&["stop", "--discard", "--yes"], ANOTHER_HOME),
        (&["stop", "--yes"], ANOTHER_HOME),
        (&["restart", "--yes"], "instead of"),
    ] {
        let answer = run(home, &[&["server"], asked].concat());
        let ended = server.0.try_wait().unwrap();
        assert!(
            answer.status.code() == Some(1) && said(&answer).contains(why) && ended.is_none(),
            "{asked:?}: {:?}, server {ended:?}: {}",
            answer.status,
            said(&answer)
        );
    }
    assert!(saved.exists(), "the saved sessions are kept");
}

fn stops_the_server_of_a_deleted_home(asked: &[&str]) {
    let folder = tempfile::tempdir().unwrap();
    let home = &folder.path().join("home");
    std::fs::create_dir(home).unwrap();
    let _stopped = Stopped(home);
    succeeded(home, &["host", "start"]);
    let server = ProcessIdentity::capture(client(home).identity().pid);
    std::fs::remove_file(paneflow_home::host_dir_in(home).join(OWNER_LOCK_FILE_NAME)).unwrap();
    if cfg!(unix) {
        std::fs::remove_dir_all(home).unwrap();
    }

    let args = [&["server", "stop"], asked].concat();
    let deadline = Instant::now() + PATIENCE;
    let stopped = loop {
        let stopped = run(home, &args);
        if stopped.status.success() {
            break stopped;
        }
        assert!(
            said(&stopped).contains("other client connection") && Instant::now() < deadline,
            "{asked:?}: {}",
            said(&stopped)
        );
    };
    let ended = !server.is_provably_live();
    assert!(!said(&stopped).contains("no server was running"));
    assert!(ended, "{asked:?} answered while the server ran");

    std::fs::create_dir_all(home).unwrap();
    succeeded(home, &["host", "start"]);
    assert!(!server.is_provably_live() && runs(home));
}

#[test]
fn the_logs_of_the_background_server_are_read_and_followed() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let home = home.path();
    let state_dir = home.to_str().unwrap();
    let logs = |more: &[&str]| {
        let mut args = vec!["server", "logs", "--state-dir", state_dir];
        args.extend(more);
        command(elsewhere.path(), &args)
    };
    let missing = logs(&[]).output().unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(said(&missing).contains("host.log"), "{}", said(&missing));
    {
        let _stopped = Stopped(home);
        succeeded(home, &["host", "start"]);
        let whole = printed(&succeeded(home, &["server", "logs", "--all"]));
        assert!(whole.contains("listening on"), "{whole}");
    }
    let log = home.join("host").join("host.log");
    std::fs::write(&log, "first\nsecond\nthird\n").unwrap();
    assert_eq!(
        printed(&logs(&["--lines", "2"]).output().unwrap()),
        "second\nthird\n"
    );
    assert_eq!(
        printed(&logs(&["--all"]).output().unwrap()),
        "first\nsecond\nthird\n"
    );
    let both = logs(&["--all", "--lines", "2"]).output().unwrap();
    assert!(!both.status.success());
    let mut follower = logs(&["--follow", "--lines", "1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(follower.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "third");
    let mut writer = std::fs::File::options().append(true).open(&log).unwrap();
    writer.write_all(b"fourth\n").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "fourth");
    drop(writer);
    std::fs::write(&log, "after\n").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "after");
    follower.kill().unwrap();
    follower.wait().unwrap();
}

#[test]
fn a_check_of_the_chosen_configuration_refuses_the_file_the_server_would_refuse() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let file = project.path().join("mine.lua");
    std::fs::write(&file, "").unwrap();
    let check = |chosen: &Path| {
        command(home.path(), &["config", "check"])
            .env("PANEFLOW_CONFIG", chosen)
            .output()
            .unwrap()
    };
    let refused = check(project.path());
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        said(&refused).contains("it is not a file"),
        "{}",
        said(&refused)
    );
    let accepted = check(&file);
    assert!(accepted.status.success(), "{}", said(&accepted));
}

#[test]
fn the_status_is_json_unless_a_person_asks() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    succeeded(home, &["host", "start"]);
    for args in [&["server", "status"][..], &["server", "status", "--json"]] {
        let status: Value = serde_json::from_slice(&succeeded(home, args).stdout).unwrap();
        assert_eq!(status["listeners"][0]["primary"], true, "{status}");
    }
    let summary = printed(&succeeded(home, &["server", "status", "--human"]));
    assert!(summary.contains("running programs: 0"), "{summary}");
    assert!(summary.contains("peer_credentials"), "{summary}");
}

#[test]
fn an_idle_program_sleeps_in_a_file_and_answers_when_asked() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let folder = paneflow_home::host_dir_in(home).join("asleep");
    let files = || -> Vec<_> {
        std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    };
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{:032x}.sleep", 7)), "left behind").unwrap();
    std::fs::write(folder.join("mine.txt"), "kept").unwrap();
    succeeded(home, &["host", "start", "--", "--sleep-after", "1"]);
    assert_eq!(files(), [folder.join("mine.txt")]);
    std::fs::remove_file(folder.join("mine.txt")).unwrap();
    let mut client = client(home);
    let script = if cfg!(windows) {
        "echo WITNESS& pause"
    } else {
        "echo WITNESS; read line"
    };
    let created = client
        .call("session.create", shell_running(home, script))
        .unwrap();
    let session = &created["session"];
    let deadline = Instant::now() + PATIENCE;
    loop {
        let shown = client
            .call("session.text", json!({"session": session}))
            .unwrap();
        if shown.to_string().contains("WITNESS") {
            break;
        }
        assert!(Instant::now() < deadline, "{shown}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut until_asleep = || {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let status = client.call("server.status", json!({})).unwrap();
            if status["asleep_count"] == 1 {
                break;
            }
            assert!(Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(50));
        }
        client
            .call("session.text", json!({"session": session}))
            .unwrap()
    };
    let shown = until_asleep();
    assert!(shown.to_string().contains("WITNESS"), "{shown}");
    let shown = until_asleep();
    assert!(shown.to_string().contains("WITNESS"), "{shown}");
    succeeded(home, &["server", "stop", "--yes"]);
    assert!(files().is_empty(), "{:?}", files());
}

#[test]
fn a_command_starts_no_server_when_autostart_is_off() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    for (value, warned) in [
        ("false", false),
        ("0", false),
        ("False", false),
        ("off", true),
    ] {
        let refused = command(home, &["ls"])
            .env("PANEFLOW_AUTOSTART", value)
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(1));
        let said = said(&refused);
        assert!(said.contains("no server is running at"), "{said}");
        assert_eq!(said.contains("is not true or false"), warned, "{said}");
        assert!(!runs(home));
    }
    let _stopped = Stopped(home);
    for value in ["true", "1"] {
        let started = command(home, &["ls"])
            .env("PANEFLOW_AUTOSTART", value)
            .output()
            .unwrap();
        assert!(started.status.success(), "{value}: {}", said(&started));
        assert!(runs(home), "{value}");
        succeeded(home, &["server", "stop", "--yes"]);
    }
}

#[test]
fn the_autostart_flag_overrides_the_environment_for_a_missing_local_server() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let refused = command(home, &["--autostart=false", "ls"])
        .env("PANEFLOW_AUTOSTART", "true")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(said(&refused).contains("--autostart=false"));
    assert!(!runs(home));

    let started = command(home, &["server", "status", "--autostart"])
        .env("PANEFLOW_AUTOSTART", "false")
        .output()
        .unwrap();
    assert!(started.status.success(), "{}", said(&started));
    let status: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert!(status["pid"].is_u64(), "{status}");
    assert!(runs(home));
}

#[test]
fn the_timeout_flag_applies_to_the_handshake_and_a_waiting_request() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("ws://{}", listener.local_addr().unwrap());
    let refused = run(home, &["--timeout", "200ms", "-S", &silent, "whoami"]);
    assert!(!refused.status.success());
    assert!(said(&refused).contains("(timeout)"), "{}", said(&refused));
    assert!(!runs(home));

    let ask = command(home, &["ask", "test question", "--timeout", "1s"])
        .env("PANEFLOW_AUTOSTART", "false")
        .output()
        .unwrap();
    assert_eq!(ask.status.code(), Some(1), "{}", said(&ask));
    assert!(said(&ask).contains("server"), "{}", said(&ask));
    assert!(!runs(home));

    std::fs::write(
        home.join("init.lua"),
        "paneflow.action { name = 'slow_reply', title = 'Slow reply', run = function() paneflow.wait('workspace.created', nil, 12) return 'done' end }",
    ).unwrap();
    let server = crate::support::InProcessServer::start(home);
    succeeded(home, &["config", "reload", "--json"]);
    let tracked = succeeded(home, &["actions", "--json"]);
    assert!(
        printed(&tracked).contains("slow_reply"),
        "{}",
        printed(&tracked)
    );
    let waiting = run(
        home,
        &[
            "--timeout=2s",
            "api",
            "call",
            "action.invoke",
            "--args",
            r#"{"name":"slow_reply"}"#,
        ],
    );
    assert_eq!(waiting.status.code(), Some(4), "{}", said(&waiting));
    assert!(said(&waiting).contains("(timeout)"), "{}", said(&waiting));
    server.stop();
}

#[cfg(windows)]
mod a_home_an_administrator_made {
    use super::*;
    use crate::administrator_files::{
        Restored, folder_on_a_server_drive, inherited_from_an_administrators_folder,
        made_by_an_administrator_for_an_ordinary_server, open_only_to_the_system,
    };
    use paneflow_process::rights::ran_with_ordinary_rights;
    use std::path::PathBuf;

    struct Home {
        folder: tempfile::TempDir,
        name: &'static str,
        _restored: Restored,
    }

    impl Home {
        fn on_a_server_drive() -> Self {
            Self::named("home")
        }

        fn named(name: &'static str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let restored = folder_on_a_server_drive(&folder.path().join(name));
            let home = Self {
                folder,
                name,
                _restored: restored,
            };
            for made in [
                paneflow_home::host_dir_in(&home.path()),
                paneflow_home::server_dir_in(&home.path()),
            ] {
                folder_on_a_server_drive(&made).kept();
            }
            home
        }

        fn path(&self) -> PathBuf {
            self.folder.path().join(self.name)
        }

        fn made_by_an_administrator(&self, name: &str) -> PathBuf {
            let file = self.path().join(name);
            if !file.exists() {
                std::fs::write(&file, b"").unwrap();
            }
            made_by_an_administrator_for_an_ordinary_server(&file).kept();
            file
        }

        fn started_once(&self) {
            succeeded(&self.path(), &["host", "start"]);
            succeeded(&self.path(), &["server", "stop", "--yes"]);
        }
    }

    fn command_given_by(refusal: &str) -> &str {
        let from = refusal.find("icacls \"").unwrap();
        refusal[from..].lines().next().unwrap()
    }

    fn run_in_a_shell(shell: &str, line: &str) {
        use std::os::windows::process::CommandExt;
        let mut started = Command::new(shell);
        if shell == "cmd.exe" {
            started.raw_arg(format!("/d /c {line}"));
        } else {
            started.args(["-NoProfile", "-NonInteractive", "-Command", line]);
        }
        let ran = started.output().unwrap();
        assert!(ran.status.success(), "{line}: {ran:?}");
    }

    #[test]
    fn opens_for_a_server_without_administrator_rights() {
        let home = Home::on_a_server_drive();
        for lock in [
            "host/owner.lock",
            "host/bootstrap.lock",
            "server/publish.lock",
        ] {
            home.made_by_an_administrator(lock);
        }
        let path = home.path();
        let _stopped = Stopped(&path);
        succeeded(&path, &["host", "start"]);
        assert!(runs(&path));
        let mut client = client(&path);
        client
            .call("session.create", shell_running(&path, "exit"))
            .unwrap();
        let again = run(&path, &["host", "start", "--json"]);
        let again: Value = serde_json::from_slice(&again.stdout).unwrap();
        assert_eq!(again["started"], false, "{again}");
    }

    #[test]
    fn opens_panes_when_conpty_was_installed_by_an_administrator() {
        let home = Home::on_a_server_drive();
        let path = home.path();
        let _stopped = Stopped(&path);
        succeeded(&path, &["host", "start"]);
        client(&path)
            .call("session.create", shell_running(&path, "exit"))
            .unwrap();
        succeeded(&path, &["server", "stop", "--yes"]);
        let installed = paneflow_home::cache_dir_in(&path).join("conpty");
        let version = std::fs::read_dir(installed).unwrap().next().unwrap();
        let target = std::fs::read_dir(version.unwrap().path()).unwrap().next();
        for file in std::fs::read_dir(target.unwrap().unwrap().path()).unwrap() {
            made_by_an_administrator_for_an_ordinary_server(&file.unwrap().path()).kept();
        }

        succeeded(&path, &["host", "start"]);
        client(&path)
            .call("session.create", shell_running(&path, "exit"))
            .unwrap();
    }

    #[test]
    fn names_the_file_that_stays_refused() {
        let home = Home::on_a_server_drive();
        let refused = home.path().join("host\\owner.lock");
        std::fs::write(&refused, b"").unwrap();
        open_only_to_the_system(&refused).kept();
        let mut server = Command::new(
            Path::new(crate::paneflow_executable()).with_file_name("paneflow-server.exe"),
        );
        server.arg("--home").arg(home.path()).arg("serve");
        let answer = paneflow_process::run_with_timeout(server, PATIENCE, 1 << 20)
            .expect("the server refuses to start");
        let said = String::from_utf8_lossy(&answer.stderr);
        assert_eq!(answer.status.code(), Some(1), "{said}");
        assert!(said.contains(&refused.display().to_string()), "{said}");
    }

    fn refused_for(home: &Path, file: &Path) -> String {
        let answer = run(home, &["host", "start"]);
        assert!(!answer.status.success(), "{} was used", file.display());
        let said = said(&answer);
        assert!(said.contains(&file.display().to_string()), "{said}");
        said
    }

    #[test]
    fn starts_once_the_command_given_with_the_refused_layout_ran() {
        if ran_with_ordinary_rights(starts_once_the_command_given_with_the_refused_layout_ran)
            .unwrap()
        {
            return;
        }
        let home = Home::on_a_server_drive();
        let path = home.path();
        let _stopped = Stopped(&path);
        home.started_once();
        let layout = path.join("state.db");
        inherited_from_an_administrators_folder(&path, &layout).kept();

        let refusal = refused_for(&path, &layout);
        run_in_a_shell("powershell.exe", command_given_by(&refusal));
        succeeded(&path, &["host", "start"]);
    }

    #[test]
    fn starts_once_the_command_given_with_an_unreadable_file_ran() {
        for (name, shell) in [
            ("state.db", "cmd.exe"),
            ("host\\owner.lock", "powershell.exe"),
        ] {
            let home = Home::on_a_server_drive();
            let path = home.path();
            let _stopped = Stopped(&path);
            home.started_once();
            let unreadable = path.join(name);
            open_only_to_the_system(&unreadable).kept();

            let refusal = refused_for(&path, &unreadable);
            run_in_a_shell(shell, command_given_by(&refusal));
            succeeded(&path, &["host", "start"]);
        }
    }

    #[test]
    fn gives_words_and_no_command_for_a_home_whose_name_a_shell_would_read() {
        if ran_with_ordinary_rights(
            gives_words_and_no_command_for_a_home_whose_name_a_shell_would_read,
        )
        .unwrap()
        {
            return;
        }
        let home = Home::named("a$(1+1)b");
        let path = home.path();
        let _stopped = Stopped(&path);
        home.started_once();
        let layout = home.made_by_an_administrator("state.db");
        inherited_from_an_administrators_folder(&path, &layout).kept();

        let refusal = refused_for(&path, &layout);
        assert!(!refusal.contains("icacls"), "{refusal}");
        assert!(refusal.contains("Security tab"), "{refusal}");
    }

    #[test]
    fn names_the_program_that_holds_a_refused_layout_open() {
        if ran_with_ordinary_rights(names_the_program_that_holds_a_refused_layout_open).unwrap() {
            return;
        }
        let home = Home::on_a_server_drive();
        let path = home.path();
        let _stopped = Stopped(&path);
        home.started_once();
        let layout = home.made_by_an_administrator("state.db");
        let _held = std::fs::File::open(&layout).unwrap();

        let refusal = refused_for(&path, &layout);
        assert!(refusal.contains("A program has"), "{refusal}");
        assert!(refusal.contains("Close that program"), "{refusal}");
    }

    #[test]
    fn names_the_server_record_that_an_administrators_server_left() {
        let home = Home::on_a_server_drive();
        let path = home.path();
        let _stopped = Stopped(&path);
        let record = home.made_by_an_administrator("host\\instance.json");
        refused_for(&path, &record);
    }

    #[test]
    fn keeps_the_reason_of_a_refusal_when_its_log_is_closed() {
        if ran_with_ordinary_rights(keeps_the_reason_of_a_refusal_when_its_log_is_closed).unwrap() {
            return;
        }
        let home = Home::on_a_server_drive();
        let path = home.path();
        let _stopped = Stopped(&path);
        home.started_once();
        home.made_by_an_administrator("host\\host.log");
        let refused = home.made_by_an_administrator("state.db");

        let answer = run(&path, &["host", "start"]);
        assert!(!answer.status.success());
        let refused = refused.display().to_string();
        assert!(said(&answer).contains(&refused), "{}", said(&answer));
        let logged = succeeded(&path, &["server", "logs"]);
        assert!(printed(&logged).contains(&refused), "{}", printed(&logged));
    }
}

#[test]
fn the_server_status_says_how_a_plugin_crashed_while_it_started() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _stopped = Stopped(home);
    let program = if cfg!(windows) {
        format!(
            "{{{:?}, \"/c\", \"exit 3\"}}",
            std::env::var("ComSpec").unwrap()
        )
    } else {
        "{\"/bin/sh\", \"-c\", \"exit 3\"}".into()
    };
    std::fs::write(
        home.join("init.lua"),
        format!("paneflow.plugin{{ name = \"brief\", command = {program} }}\n"),
    )
    .unwrap();
    succeeded(home, &["server", "start"]);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = printed(&succeeded(home, &["server", "status", "--human"]));
        if status.contains("last error: The plugin crashed (exit status 3)") {
            return;
        }
        assert!(Instant::now() < deadline, "{status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
