#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

fn integrations(home: &Path, args: &[&str]) -> Output {
    integrations_in(home, home, args)
}

fn integrations_in(home: &Path, project: &Path, args: &[&str]) -> Output {
    paneflow(home, project, "integrations", args)
}

fn paneflow(home: &Path, project: &Path, verb: &str, args: &[&str]) -> Output {
    let mut command = Command::new(crate::paneflow_executable());
    command
        .current_dir(project)
        .arg(verb)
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
fn the_agent_guide_names_the_workspace_only_with_the_requested_option() {
    let isolated = tempfile::tempdir().unwrap();
    let home = isolated.path();
    let run = |args: &[&str]| {
        let output = paneflow(home, home, "api", args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let normal = run(&["guide"]);
    let enabled = run(&["guide", "--session-naming"]);
    assert!(!normal.contains("## Name the workspace"));
    let naming = enabled.split_once("## Name the workspace").unwrap().1;
    assert!(naming.contains("paneflow resolve --kind workspace --json"));
    assert!(naming.contains("paneflow session rename workspace:ID"));
}

#[cfg(windows)]
#[test]
fn a_project_state_read_during_a_removal_waits_for_it_to_finish() {
    use paneflow_home::held::Folder;
    use std::ffi::OsStr;
    use std::time::Duration;

    for args in [
        &["list", "--project", "--json"][..],
        &["install", "codex", "--project", "--dry-run", "--json"],
    ] {
        let isolated = tempfile::tempdir().unwrap();
        let home = isolated.path().canonicalize().unwrap();
        let project = home.join("project");
        let skills = project
            .join(".agents")
            .join("skills")
            .join("paneflow-conductor");
        std::fs::create_dir_all(&skills).unwrap();
        let paneflow_home = home.join(".paneflow-dev");
        let record = paneflow_home.join("integrations");
        let removing = paneflow_agent_config::lock_config_in(&paneflow_home, &record).unwrap();
        let folder = Folder::at(&skills).unwrap();
        let skill = folder
            .new_private_file_holding(OsStr::new("SKILL.md"), b"skill")
            .unwrap();
        folder.discard(&skill).unwrap();
        let refused = folder.file(OsStr::new("SKILL.md")).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        let removal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            drop(skill);
            drop(removing);
        });

        let output = integrations_in(&home, &project, args);

        removal.join().unwrap();
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        let shown = String::from_utf8(output.stdout).unwrap();
        assert!(shown.contains("not installed"), "{args:?}: {shown}");
    }
}

#[test]
fn project_integrations_share_the_skill_without_removing_modified_project_files() {
    let isolated = tempfile::tempdir().unwrap();
    let home = isolated.path();
    let project = home.join("project");
    std::fs::create_dir(&project).unwrap();
    let skill = project.join(".agents/skills/paneflow-conductor/SKILL.md");
    let run = |args: &[&str]| {
        let output = integrations_in(home, &project, args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };

    let status = run(&["list", "--project", "--json"]);
    assert!(
        status["integrations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["slug"] == "codex" && row["state"] == "not installed" })
    );
    run(&["install", "codex", "--project", "--dry-run", "--json"]);
    assert!(std::fs::read_dir(&project).unwrap().next().is_none());
    assert!(!home.join(".paneflow-dev").exists());

    run(&[
        "install",
        "codex",
        "--project",
        "--session-naming",
        "--json",
    ]);
    let named = std::fs::read_to_string(&skill).unwrap();
    assert!(named.contains("paneflow api guide --session-naming"));
    run(&["install", "codex", "--project", "--json"]);
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), named);
    run(&["install", "vibe", "--project", "--json"]);
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), named);
    run(&["remove", "codex", "--project", "--json"]);
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), named);
    run(&["remove", "vibe", "--project", "--json"]);
    assert!(!skill.exists());

    run(&[
        "install",
        "codex",
        "--project",
        "--session-naming=false",
        "--json",
    ]);
    let default = std::fs::read_to_string(&skill).unwrap();
    assert!(!default.contains("--session-naming"));
    std::fs::write(&skill, format!("{default}\nProject instructions\n")).unwrap();
    let modified = std::fs::read_to_string(&skill).unwrap();
    run(&["install", "codex", "--project", "--json"]);
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), modified);
    run(&["remove", "codex", "--project", "--json"]);
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), modified);
    assert!(!home.join(".codex").exists());
    assert!(!home.join(".agents").exists());
}

#[test]
fn a_project_skill_install_can_be_retried_after_the_profile_cannot_record_it() {
    let isolated = tempfile::tempdir().unwrap();
    let home = isolated.path();
    let project = home.join("project");
    std::fs::create_dir(&project).unwrap();
    let skill = project.join(".agents/skills/paneflow-conductor/SKILL.md");
    let installed = integrations_in(home, &project, &["install", "codex", "--project"]);
    assert!(installed.status.success(), "{}", stderr(&installed));
    let original = std::fs::read(&skill).unwrap();

    let records = home.join(".paneflow-dev/integrations/projects");
    let record = std::fs::read_dir(records)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    if let Some(committed) = saved.get("pending") {
        std::fs::write(&record, serde_json::to_vec(committed).unwrap()).unwrap();
    }
    let mut backup = record.as_os_str().to_owned();
    backup.push(".bak");
    std::fs::create_dir(&backup).unwrap();
    let args = ["install", "codex", "--project", "--session-naming"];
    let failed = integrations_in(home, &project, &args);
    assert!(!failed.status.success());
    assert!(stderr(&failed).contains("backup"), "{}", stderr(&failed));
    assert_eq!(std::fs::read(&skill).unwrap(), original);

    std::fs::remove_dir(&backup).unwrap();
    let retry = integrations_in(home, &project, &args);
    assert!(retry.status.success(), "{}", stderr(&retry));
    assert!(
        std::fs::read_to_string(&skill)
            .unwrap()
            .contains("paneflow api guide --session-naming")
    );

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ: u32 = 1;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&skill)
            .unwrap();
        let disable = ["install", "codex", "--project", "--session-naming=false"];
        let interrupted = integrations_in(home, &project, &disable);
        assert!(!interrupted.status.success());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(saved["pending"]["session_naming"], false);
        drop(held);
        let mut modified = std::fs::read(&skill).unwrap();
        modified.extend_from_slice(b"\nProject notes written after the interrupted update.\n");
        std::fs::write(&skill, &modified).unwrap();
        let retry = integrations_in(home, &project, &disable);
        assert!(retry.status.success(), "{}", stderr(&retry));
        assert!(stderr(&retry).contains("contains changes"));
        assert_eq!(std::fs::read(&skill).unwrap(), modified);
    }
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
