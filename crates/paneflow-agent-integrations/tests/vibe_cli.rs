#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_agent_integrations::{list_integrations, run_integrations_cli, IntegrationState};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn state(slug: &str) -> IntegrationState {
    list_integrations()
        .into_iter()
        .find(|status| status.slug == slug)
        .unwrap()
        .state
}

#[test]
fn the_integrations_cli_installs_the_vibe_skill_without_the_hook_helpers() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("user");
    let paneflow = root.path().join("paneflow-home");
    unsafe {
        std::env::set_var("HOME", &user);
        std::env::set_var(paneflow_home::HOME_ENV, &paneflow);
        std::env::set_var("PATH", root.path().join("empty-path"));
        for name in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "XDG_CONFIG_HOME"] {
            std::env::remove_var(name);
        }
    }
    let skill = user
        .join(".agents")
        .join("skills")
        .join("paneflow-conductor")
        .join("SKILL.md");
    assert_eq!(state("vibe"), IntegrationState::NotInstalled);

    assert_eq!(run_integrations_cli(&args(&["install", "vibe"]), None), 0);
    assert!(skill.is_file());
    assert!(!paneflow.join("bin").exists());
    assert_eq!(state("vibe"), IntegrationState::Installed);

    assert_eq!(run_integrations_cli(&args(&["remove", "vibe"]), None), 0);
    assert!(!skill.exists());
    assert_eq!(state("vibe"), IntegrationState::NotInstalled);

    assert_eq!(run_integrations_cli(&args(&["install", "codex"]), None), 1);
}
