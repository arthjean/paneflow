#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use paneflow_host::HostClient;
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
    let mut answers = [project.path(), home.path()].into_iter().map(|folder| {
        let file = folder.join("mine.lua");
        std::fs::write(&file, "").unwrap();
        command(home.path(), &["config", "check"])
            .env("PANEFLOW_CONFIG", &file)
            .output()
            .unwrap()
    });
    let refused = answers.next().unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        said(&refused).contains("sandboxed pane"),
        "{}",
        said(&refused)
    );
    let accepted = answers.next().unwrap();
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
    for (value, warned) in [("false", false), ("off", true)] {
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
    let started = command(home, &["ls"])
        .env("PANEFLOW_AUTOSTART", "true")
        .output()
        .unwrap();
    assert!(started.status.success(), "{}", said(&started));
    assert!(runs(home));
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
    use std::path::PathBuf;

    const ADMINISTRATORS: &str = "*S-1-5-32-544";
    const SYSTEM: &str = "*S-1-5-18";
    const CREATOR: &str = "*S-1-3-0";
    const USERS: &str = "*S-1-5-32-545";

    fn icacls(path: &Path, changes: &[String]) {
        let changed = Command::new("icacls.exe")
            .arg(path)
            .args(changes)
            .output()
            .unwrap();
        assert!(changed.status.success(), "{changed:?}");
    }

    struct Home {
        folder: tempfile::TempDir,
    }

    impl Home {
        fn on_a_server_drive() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let home = Self { folder };
            let folders = [
                home.path(),
                paneflow_home::host_dir_in(&home.path()),
                paneflow_home::server_dir_in(&home.path()),
            ];
            for made in folders {
                std::fs::create_dir(&made).unwrap();
                icacls(
                    &made,
                    &[
                        "/inheritance:r".into(),
                        "/grant".into(),
                        format!("{ADMINISTRATORS}:(OI)(CI)F"),
                        format!("{SYSTEM}:(OI)(CI)F"),
                        format!("{CREATOR}:(OI)(CI)(IO)F"),
                        format!("{USERS}:(OI)(CI)RX"),
                        format!("{USERS}:(CI)(AD,WD)"),
                    ],
                );
            }
            home
        }

        fn path(&self) -> PathBuf {
            self.folder.path().join("home")
        }

        fn made_by_another(&self, name: &str, granted: &[String]) -> PathBuf {
            let file = self.path().join(name);
            std::fs::write(&file, b"").unwrap();
            let access = ["/inheritance:r".into(), "/grant".into()];
            icacls(&file, &[&access, granted].concat());
            file
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = Command::new("icacls.exe")
                .arg(self.path())
                .args(["/reset", "/T", "/C", "/Q"])
                .output();
        }
    }

    #[test]
    fn opens_for_a_server_without_administrator_rights() {
        let home = Home::on_a_server_drive();
        for lock in [
            "host/owner.lock",
            "host/bootstrap.lock",
            "server/publish.lock",
        ] {
            home.made_by_another(
                lock,
                &[
                    format!("{ADMINISTRATORS}:F"),
                    format!("{SYSTEM}:F"),
                    format!("{USERS}:RX"),
                ],
            );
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
    fn names_the_file_that_stays_refused() {
        let home = Home::on_a_server_drive();
        let refused = home.made_by_another("host\\owner.lock", &[format!("{SYSTEM}:F")]);
        let mut server = Command::new(
            Path::new(crate::paneflow_executable()).with_file_name("paneflow-server.exe"),
        );
        let answer = server
            .arg("--home")
            .arg(home.path())
            .arg("serve")
            .output()
            .unwrap();
        assert_eq!(answer.status.code(), Some(1), "{answer:?}");
        assert!(
            said(&answer).contains(&refused.display().to_string()),
            "{}",
            said(&answer)
        );
    }
}
