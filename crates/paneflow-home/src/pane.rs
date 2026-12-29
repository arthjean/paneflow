use std::path::Path;

const SESSION_DIR_ENV: &str = "PANEFLOW_SESSION_DIR";

pub(crate) fn was_given_the_home(home: &Path) -> bool {
    std::env::var_os(SESSION_DIR_ENV)
        .is_some_and(|session| Path::new(&session).starts_with(crate::host_dir_in(home)))
}

pub const PANE_CONTEXT_ENV: &[&str] = &[
    "PANEFLOW_SURFACE_ID",
    "PANEFLOW_WORKSPACE_ID",
    "PANEFLOW_WORKSPACE_UUID",
    "PANEFLOW_SESSION_ID",
    SESSION_DIR_ENV,
    "PANEFLOW_HOST_ENDPOINT",
    crate::endpoint::SERVER_ENV,
    "PANEFLOW_RUNTIME_GENERATION",
    "PANEFLOW_BIN_DIR",
    "PANEFLOW_AI_TOOL",
    "PANEFLOW_AI_PID",
    "PANEFLOW_TMUX_TEAM",
];
