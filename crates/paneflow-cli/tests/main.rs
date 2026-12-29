#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(windows)]
#[path = "../../test_support/administrator_files.rs"]
mod administrator_files;
#[path = "../../test_support/child.rs"]
mod child;
mod install;
#[path = "support/server.rs"]
mod support;

mod agents_act_on_any_pane;
mod caller_identity;
mod cli_api;
mod cli_app;
mod cli_completion;
mod cli_controller;
mod cli_delivery;
mod cli_discovery;
mod cli_do;
mod cli_events;
mod cli_execution;
mod cli_headless;
mod cli_hosts_patch;
mod cli_input_scope;
mod cli_integrations_skill;
mod cli_keymap;
mod cli_layout_options;
mod cli_mcp_tombstone;
mod cli_navigation;
mod cli_pair;
mod cli_ports;
mod cli_prompt_source;
mod cli_read_scope;
mod cli_refused_home;
mod cli_relay;
mod cli_terminfo;
mod cli_terminfo_profile;
mod remote_install;
mod remote_surface;
mod server_adoption;
mod server_options;
mod server_service;
mod ssh_beside_a_pane;
mod ssh_questions;
mod targets;
mod worker_executable_lock;

fn ssh_fixture_executable() -> std::path::PathBuf {
    env!("CARGO_BIN_EXE_paneflow-ssh-fixture").into()
}

fn paneflow_executable() -> &'static str {
    static INSTALLED: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        install::as_paneflow(std::path::Path::new(env!("CARGO_BIN_EXE_paneflow-cli")))
            .into_os_string()
            .into_string()
            .expect("a UTF-8 target directory")
    });
    &INSTALLED
}
