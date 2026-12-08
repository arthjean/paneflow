use std::fmt;
use std::path::Path;

use paneflow_resume_handoff::LAUNCHER_STEM;

pub(crate) fn diagnose(message: fmt::Arguments<'_>) {
    let Some(log_path) = std::env::var_os(paneflow_ipc_client::hook_log::HOOK_LOG_ENV) else {
        return;
    };
    let line = format!("{LAUNCHER_STEM}: {message}\n");
    let _ = paneflow_ipc_client::hook_log::append(Path::new(&log_path), &line);
}
