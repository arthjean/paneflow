#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_agent_integrations::{
    list_integrations, run_integrations_cli, IntegrationBinaries, IntegrationState,
};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

fn state() -> IntegrationState {
    list_integrations()
        .into_iter()
        .find(|status| status.slug == "antigravity")
        .unwrap()
        .state
}

#[test]
fn the_integrations_cli_installs_and_removes_the_antigravity_hook_entry() {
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
    let hook_binary = paneflow.join("bin").join("paneflow-ai-hook");
    std::fs::create_dir_all(hook_binary.parent().unwrap()).unwrap();
    std::fs::write(&hook_binary, "hook").unwrap();
    let resume_binary = paneflow.join("bin").join("paneflow-resume");
    std::fs::write(&resume_binary, "resume").unwrap();
    let binaries = || {
        Some(IntegrationBinaries {
            hook_binary: hook_binary.clone(),
        })
    };
    assert_eq!(state(), IntegrationState::NotInstalled);

    assert_eq!(
        run_integrations_cli(&args(&["install", "antigravity"]), binaries()),
        0
    );
    let hooks = user.join(".gemini").join("config").join("hooks.json");
    let root_value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&hooks).unwrap()).unwrap();
    let command = format!("{} program-resume antigravity", resume_binary.display());
    for event in ["SessionStart", "PreInvocation"] {
        assert_eq!(
            root_value["paneflow"][event],
            serde_json::json!([{"type": "command", "command": command, "timeout": 5}]),
            "{event}"
        );
    }
    assert!(resume_binary.is_file());
    assert_eq!(state(), IntegrationState::Installed);

    assert_eq!(
        run_integrations_cli(&args(&["remove", "antigravity"]), binaries()),
        0
    );
    let root_value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&hooks).unwrap()).unwrap();
    assert_eq!(root_value, serde_json::json!({}));
    assert_eq!(state(), IntegrationState::NotInstalled);
}
