#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../crates/test_support/child.rs"]
mod child;
#[path = "../../crates/paneflow-cli/tests/support/server.rs"]
mod support;

#[path = "../../crates/paneflow-cli/tests/agents_act_on_any_pane.rs"]
mod agents_act_on_any_pane;
#[path = "../../crates/paneflow-cli/tests/caller_identity.rs"]
mod caller_identity;
#[path = "../../crates/paneflow-cli/tests/cli_api.rs"]
mod cli_api;
#[path = "../../crates/paneflow-cli/tests/cli_controller.rs"]
mod cli_controller;
#[path = "../../crates/paneflow-cli/tests/cli_delivery.rs"]
mod cli_delivery;
#[path = "../../crates/paneflow-cli/tests/cli_do.rs"]
mod cli_do;
#[path = "../../crates/paneflow-cli/tests/cli_events.rs"]
mod cli_events;
#[path = "../../crates/paneflow-cli/tests/cli_headless.rs"]
mod cli_headless;
#[path = "../../crates/paneflow-cli/tests/cli_integrations_skill.rs"]
mod cli_integrations_skill;
#[path = "../../crates/paneflow-cli/tests/cli_mcp_tombstone.rs"]
mod cli_mcp_tombstone;
#[path = "../../crates/paneflow-cli/tests/cli_read_scope.rs"]
mod cli_read_scope;
#[path = "../../crates/paneflow-cli/tests/cli_refused_home.rs"]
mod cli_refused_home;
#[path = "../../crates/paneflow-cli/tests/cli_relay.rs"]
mod cli_relay;
#[path = "../../crates/paneflow-cli/tests/cli_terminfo_profile.rs"]
mod cli_terminfo_profile;
#[path = "../../crates/paneflow-cli/tests/server_adoption.rs"]
mod server_adoption;
#[path = "../../crates/paneflow-cli/tests/worker_executable_lock.rs"]
mod worker_executable_lock;

#[cfg(target_os = "linux")]
mod dbus_newer_messages;
mod dependency_source_policy;
#[cfg(target_os = "linux")]
mod missing_release_file;
mod refused_home_exit_codes;
mod vendored_wgsl_shaders;
mod worker_layout;

fn ssh_fixture_executable() -> std::path::PathBuf {
    env!("CARGO_BIN_EXE_paneflow-app-ssh-fixture").into()
}

fn paneflow_executable() -> &'static str {
    env!("CARGO_BIN_EXE_paneflow")
}
