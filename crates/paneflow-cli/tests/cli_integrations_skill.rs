#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

fn integrations(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .arg("integrations")
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env(paneflow_home::HOME_ENV, home.join(".paneflow-dev"))
        .env_remove("PANEFLOW_SOCKET_PATH");
    for key in paneflow_host::env::PANE_CONTEXT_ENV {
        command.env_remove(key);
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn integration_help_lists_commands_and_shows_only_their_options_without_creating_a_profile() {
    let isolated = tempfile::tempdir().unwrap();
    let home = isolated.path();
    let help = |args: &[&str]| {
        let output = integrations(home, args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        String::from_utf8(output.stdout).unwrap()
    };

    let install = help(&["install", "--help"]);
    assert!(install.contains("Usage: paneflow integrations install <runtime>"));
    assert!(install.contains("--force"));
    assert!(install.contains("--dry-run"));
    assert!(install.contains("--json"));
    assert_eq!(install, help(&["install", "claude-code", "-h"]));

    let remove = help(&["remove", "--help"]);
    assert!(remove.contains("Usage: paneflow integrations remove <runtime>"));
    assert!(remove.contains("--dry-run"));
    assert!(remove.contains("--json"));
    assert!(!remove.contains("--force"));

    let list = help(&["list", "--help"]);
    assert!(list.contains("Usage: paneflow integrations list"));
    assert!(list.contains("--json"));
    assert!(!list.contains("--force"));
    assert!(!list.contains("--dry-run"));

    let commands = help(&["--help"]);
    for action in ["list", "install", "remove"] {
        assert!(commands.contains(&format!("\n  {action}  ")));
    }
    assert!(std::fs::read_dir(home).unwrap().next().is_none());
}

#[test]
fn integration_status_and_preview_report_without_creating_a_profile() {
    let isolated = tempfile::tempdir().unwrap();
    let home = isolated.path();
    let run = |args: &[&str]| {
        let output = integrations(home, args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let status = run(&["list", "--json"]);
    assert!(
        status["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["slug"] == "claude-code" && row["state"] == "not installed")
    );
    for action in ["install", "remove"] {
        let preview = run(&[action, "claude-code", "--dry-run", "--json"]);
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["operation"], action);
        assert_eq!(preview["integration"]["slug"], "claude-code");
        assert_eq!(preview["integration"]["state"], "not installed");
    }
    let forced = run(&["install", "claude-code", "--force", "--dry-run", "--json"]);
    assert_eq!(forced["force"], true);
    assert_eq!(run(&["list", "--json"]), status);
    assert!(std::fs::read_dir(home).unwrap().next().is_none());
}

#[test]
#[cfg(unix)]
fn installing_codex_puts_the_conductor_skill_where_codex_and_gemini_read_skills() {
    let home = tempfile::tempdir().unwrap();
    let skill = home
        .path()
        .join(".agents")
        .join("skills")
        .join("paneflow-conductor")
        .join("SKILL.md");

    let installed = integrations(home.path(), &["install", "codex", "--json"]);
    assert!(installed.status.success(), "{}", stderr(&installed));
    let report: serde_json::Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert_eq!(report["integration"]["state"], "installed");
    let text = std::fs::read_to_string(&skill).expect("the Codex copy of the skill");
    let frontmatter = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .expect("frontmatter")
        .0;
    assert!(
        frontmatter.contains(&format!(
            "paneflow-version: \"{}\"",
            env!("CARGO_PKG_VERSION")
        )),
        "{frontmatter}"
    );
    assert!(text.contains("paneflow api guide"), "{text}");

    std::fs::write(&skill, "my own notes\n").unwrap();
    let refreshed = integrations(home.path(), &["install", "codex"]);
    assert!(refreshed.status.success(), "{}", stderr(&refreshed));
    assert!(
        stderr(&refreshed).contains("kept your modified paneflow-conductor skill"),
        "{}",
        stderr(&refreshed)
    );
    let removed = integrations(home.path(), &["remove", "codex", "--json"]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    let report: serde_json::Value = serde_json::from_slice(&removed.stdout).unwrap();
    assert_eq!(report["integration"]["state"], "not installed");
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), "my own notes\n");

    std::fs::remove_file(&skill).unwrap();
    let reinstalled = integrations(home.path(), &["install", "codex"]);
    assert!(reinstalled.status.success(), "{}", stderr(&reinstalled));
    assert!(skill.is_file());
    let removed = integrations(home.path(), &["remove", "codex"]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    assert!(
        !skill.exists(),
        "an unmodified copy is removed with the integration"
    );
}
