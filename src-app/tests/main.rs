#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../crates/test_support/child.rs"]
mod child;
#[path = "support/server.rs"]
mod support;

mod agents_act_on_any_pane;
mod caller_identity;
mod cli_api;
mod cli_controller;
mod cli_delivery;
mod cli_do;
mod cli_events;
mod cli_headless;
mod cli_integrations_skill;
mod cli_mcp_tombstone;
mod cli_read_scope;
mod cli_relay;
mod dependency_source_policy;
mod server_adoption;
mod vendored_wgsl_shaders;
mod worker_executable_lock;
mod worker_layout;
