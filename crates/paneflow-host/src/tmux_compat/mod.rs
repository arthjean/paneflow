pub mod command;
pub mod teams;

use std::path::{Path, PathBuf};

pub const TEAM_ENV: &str = "PANEFLOW_TMUX_TEAM";
pub const COMPAT_DIR: &str = "tmux-compat";
pub const SHIM_NAME: &str = "tmux";
const TMUX_VALUE: &str = "paneflow-tmux-compat,0,0";
const TRUECOLOR_ENV: &str = "CLAUDE_CODE_TMUX_TRUECOLOR";

pub fn compat_dir_in(home: &Path) -> PathBuf {
    home.join("bin").join(COMPAT_DIR)
}

pub fn compat_dir() -> Option<PathBuf> {
    paneflow_home::paneflow_home().map(|home| compat_dir_in(&home))
}

fn double_quotable(text: &str) -> Option<&str> {
    (!text.contains(['"', '$', '`', '\\', '\n', '\r'])).then_some(text)
}

pub fn env_prefix(dir: &Path, pane: u32) -> Result<String, String> {
    let dir = dir.to_string_lossy();
    let dir = double_quotable(&dir).ok_or_else(|| {
        format!("the Paneflow home path {dir} has characters a shell would expand")
    })?;
    Ok(format!(
        "{TRUECOLOR_ENV}=1 TMUX={TMUX_VALUE} TMUX_PANE=%{pane} PATH=\"{dir}:$PATH\""
    ))
}

pub fn teammate_command(dir: &Path, pane: u32, command: &str) -> Result<String, String> {
    let quoted = command.replace('\'', "'\\''");
    Ok(format!("{} sh -c '{quoted}'", env_prefix(dir, pane)?))
}
