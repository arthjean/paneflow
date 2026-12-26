use std::path::Path;
use std::process::Command;

fn terminfo(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow-cli"));
    command
        .arg("terminfo")
        .env("HOME", home)
        .env("PANEFLOW_HOME", home.join("paneflow"))
        .env_remove("PANEFLOW_TERM")
        .env_remove("PANEFLOW_SERVER");
    command
}

fn checked(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn terminfo_show_prints_the_source_without_opening_a_server() {
    let home = tempfile::tempdir().unwrap();
    let source = checked(terminfo(home.path()).arg("show"));
    assert!(source.starts_with("xterm-paneflow|"), "{source}");
    assert!(source.contains("use=xterm-256color"), "{source}");
}

#[test]
fn terminfo_status_json_explains_the_selected_name() {
    let home = tempfile::tempdir().unwrap();
    let status = checked(terminfo(home.path()).args(["status", "--json"]));
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["term"], "xterm-256color");
    if cfg!(unix) {
        assert_eq!(status["reason"], "entry_missing");
        assert_eq!(status["entry"], "missing");
    } else {
        assert_eq!(status["reason"], "platform");
        assert_eq!(status["entry"], "unsupported");
    }
}

#[test]
#[cfg(unix)]
fn the_terminfo_cli_installs_checks_and_removes_the_user_entry() {
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| checked(terminfo(home.path()).args(args));
    let status = || serde_json::from_str::<serde_json::Value>(&run(&["status", "--json"])).unwrap();
    assert_eq!(status()["term"], "xterm-256color");
    let setup =
        serde_json::from_str::<serde_json::Value>(&run(&["setup", "--entry-only", "--json"]))
            .unwrap();
    assert_eq!(setup["entry"]["status"], "installed");
    assert_eq!(setup["dry_run"], false);
    assert_eq!(status()["term"], "xterm-256color");
    run(&["install"]);
    assert_eq!(status()["term"], "xterm-paneflow");
    let requested = checked(
        terminfo(home.path())
            .env("PANEFLOW_TERM", "vt100")
            .args(["status", "--json"]),
    );
    let requested: serde_json::Value = serde_json::from_str(&requested).unwrap();
    assert_eq!(requested["term"], "vt100");
    assert_eq!(requested["reason"], "override");
    let entry = checked(
        Command::new("infocmp")
            .arg("-A")
            .arg(home.path().join(".terminfo"))
            .arg("xterm-paneflow"),
    );
    assert!(entry.contains("xterm-paneflow|"), "{entry}");
    assert!(run(&["host", "ls"]).is_empty());
    let hosts = serde_json::from_str::<serde_json::Value>(&run(&["host", "ls", "--json"])).unwrap();
    assert_eq!(hosts["hosts"], serde_json::json!([]));
    let remove = serde_json::from_str::<serde_json::Value>(&run(&["remove", "--json"])).unwrap();
    assert_eq!(remove["entry"]["status"], "removed");
    assert_eq!(status()["term"], "xterm-256color");
}

#[test]
#[cfg(unix)]
fn the_terminfo_cli_simulates_changes_without_creating_account_files() {
    let home = tempfile::tempdir().unwrap();
    let plan = |args: &[&str]| {
        serde_json::from_str::<serde_json::Value>(&checked(terminfo(home.path()).args(args)))
            .unwrap()
    };
    for (command, planned) in [("setup", "would_install"), ("remove", "would_remove")] {
        let report = plan(&[command, "--dry-run", "--json"]);
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["scope"], "account");
        assert_eq!(report["entry"]["status"], planned);
        #[cfg(target_os = "linux")]
        {
            let report = plan(&[command, "--system", "--dry-run", "--json"]);
            assert_eq!(report["scope"], "system");
            assert_eq!(report["entry"]["directory"], "/usr/share/terminfo");
            let refused = terminfo(home.path())
                .args([command, "--system"])
                .output()
                .unwrap();
            assert!(!refused.status.success());
        }
    }
    assert!(!home.path().join(".ssh").exists());
    assert!(!home.path().join(".terminfo").exists());
}
