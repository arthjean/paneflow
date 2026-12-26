use std::path::Path;
use std::process::Command;

fn terminfo(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paneflow-cli"));
    command
        .arg("terminfo")
        .env("HOME", home)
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
#[cfg(unix)]
fn the_terminfo_cli_installs_checks_and_removes_the_user_entry() {
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| checked(terminfo(home.path()).args(args));
    let status = || serde_json::from_str::<serde_json::Value>(&run(&["status", "--json"])).unwrap();
    assert_eq!(status()["term"], "xterm-256color");
    run(&["setup", "--entry-only"]);
    assert_eq!(status()["term"], "xterm-256color");
    run(&["install"]);
    assert_eq!(status()["term"], "xterm-paneflow");
    let requested = checked(
        terminfo(home.path())
            .env("PANEFLOW_TERM", "vt100")
            .arg("status"),
    );
    assert_eq!(requested.trim(), "vt100");
    let entry = checked(
        Command::new("infocmp")
            .arg("-A")
            .arg(home.path().join(".terminfo"))
            .arg("xterm-paneflow"),
    );
    assert!(entry.contains("xterm-paneflow|"), "{entry}");
    assert!(run(&["host", "ls"]).is_empty());
    run(&["remove"]);
    assert_eq!(status()["term"], "xterm-256color");
}
