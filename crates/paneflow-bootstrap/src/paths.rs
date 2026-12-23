use std::path::{Path, PathBuf};

pub fn cache_dir() -> Option<PathBuf> {
    let dir = paneflow_home::cache_dir()?;
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::debug!(
            "paneflow: cache_dir {} is unwritable ({e}); callers will skip caching",
            dir.display()
        );
        return None;
    }
    Some(dir)
}

pub fn data_dir() -> Option<PathBuf> {
    let dir = paneflow_home::paneflow_home()?;
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::debug!(
            "paneflow: data_dir {} is unwritable ({e}); callers will use ephemeral state",
            dir.display()
        );
        return None;
    }
    Some(dir)
}

pub fn retired_bridge_path_in(home: &Path) -> PathBuf {
    helper_binary_path_in(
        home,
        paneflow_agent_integrations::legacy_mcp::LEGACY_BRIDGE_STEM,
    )
}

pub fn ai_hook_binary_path_in(home: &Path) -> PathBuf {
    helper_binary_path_in(home, "paneflow-ai-hook")
}

pub fn resume_binary_path_in(home: &Path) -> PathBuf {
    helper_binary_path_in(home, paneflow_resume_handoff::LAUNCHER_STEM)
}

fn helper_binary_path_in(home: &Path, name: &str) -> PathBuf {
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    home.join("bin").join(format!("{name}{suffix}"))
}

pub fn augment_path_for_gui_launch() {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".bun").join("bin"));
        candidates.push(home.join(".cargo").join("bin"));
        candidates.push(home.join(".local").join("bin"));
    }

    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin"));
        candidates.push(PathBuf::from("/usr/local/bin"));
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(&program_files).join("Git").join("cmd"));
        }
        if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
            candidates.push(PathBuf::from(&program_files_x86).join("Git").join("cmd"));
        }
        if let Some(local) = dirs::data_local_dir() {
            candidates.push(local.join("Programs").join("Git").join("cmd"));
        }
    }

    let current = std::env::var_os("PATH").unwrap_or_default();
    let existing: Vec<PathBuf> = std::env::split_paths(&current).collect();

    let mut to_prepend: Vec<PathBuf> = Vec::new();
    for cand in candidates {
        if !cand.is_dir() {
            continue;
        }
        if existing.iter().any(|p| p == &cand) {
            continue;
        }
        if to_prepend.contains(&cand) {
            continue;
        }
        to_prepend.push(cand);
    }

    if to_prepend.is_empty() {
        return;
    }

    let mut merged: Vec<PathBuf> = to_prepend.clone();
    merged.extend(existing);

    match std::env::join_paths(&merged) {
        Ok(joined) => {
            log::info!(
                "paneflow: augmented PATH with user bin dirs: {}",
                to_prepend
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            unsafe { std::env::set_var("PATH", joined) };
        }
        Err(e) => {
            log::warn!("paneflow: failed to join augmented PATH ({e}); leaving PATH unchanged");
        }
    }
}
