#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use paneflow_agent_integrations::{
    list_integrations, run_integrations_cli, IntegrationBinaries, IntegrationState,
};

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

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    files.sort();
    files
}

#[test]
fn the_integrations_cli_installs_only_the_conductor_skill_for_fx() {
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
    std::fs::write(paneflow.join("bin").join("paneflow-resume"), "resume").unwrap();
    let binaries = || {
        Some(IntegrationBinaries {
            hook_binary: hook_binary.clone(),
        })
    };
    let skill = user
        .join(".agents")
        .join("skills")
        .join("paneflow-conductor")
        .join("SKILL.md");
    assert_eq!(state("fx"), IntegrationState::NotInstalled);

    assert_eq!(
        run_integrations_cli(&args(&["install", "fx"]), binaries()),
        0
    );
    let text = std::fs::read_to_string(&skill).unwrap();
    assert!(
        text.starts_with("---\nname: paneflow-conductor\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "paneflow-version: \"{}\"",
            env!("CARGO_PKG_VERSION")
        )),
        "{text}"
    );
    assert_eq!(state("fx"), IntegrationState::Installed);
    assert_eq!(run_integrations_cli(&args(&["list"]), binaries()), 0);
    assert_eq!(
        files_under(root.path()),
        [
            PathBuf::from("paneflow-home/agent-config.lock"),
            PathBuf::from("paneflow-home/bin/paneflow-ai-hook"),
            PathBuf::from("paneflow-home/bin/paneflow-resume"),
            PathBuf::from("paneflow-home/integrations/fx.json"),
            PathBuf::from("paneflow-home/integrations/fx.paneflow-conductor.json"),
            PathBuf::from("user/.agents/skills/paneflow-conductor/SKILL.md"),
        ]
    );

    assert_eq!(
        run_integrations_cli(&args(&["remove", "fx"]), binaries()),
        0
    );
    assert!(!skill.exists());
    assert_eq!(state("fx"), IntegrationState::NotInstalled);

    assert_eq!(
        run_integrations_cli(&args(&["install", "codex"]), binaries()),
        0
    );
    assert_eq!(
        run_integrations_cli(&args(&["install", "fx"]), binaries()),
        0
    );
    assert_eq!(
        run_integrations_cli(&args(&["remove", "fx"]), binaries()),
        0
    );
    assert!(skill.is_file());
    assert_eq!(state("codex"), IntegrationState::Installed);

    assert_eq!(
        run_integrations_cli(&args(&["remove", "codex"]), binaries()),
        0
    );
    assert!(!skill.exists());

    assert_eq!(
        run_integrations_cli(&args(&["install", "pi"]), binaries()),
        1
    );
}
