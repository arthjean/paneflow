#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

pub mod action_runs;
pub mod activity;
#[cfg(all(test, windows))]
#[path = "../../test_support/administrator_files.rs"]
mod administrator_files;
pub mod agent_asks;
pub mod agent_caller;
pub mod agent_prompts;
mod authority;
pub mod bootstrap;
pub mod canvas;
pub mod client_scripts;
mod closed_worktrees;
pub mod config_runtime;
pub mod control_follow;
pub mod control_lane;
pub mod controller;
mod conversations;
pub mod core;
pub mod core_link;
mod departure;
pub mod event_log;
mod focus_history;
pub mod handles;
pub mod integrations;
pub mod launcher;
pub mod layout_authority;
mod navigation;
pub mod notifications;
mod plugins;
mod program_feeds;
pub mod prompts;
pub mod protocol;
pub mod registry;
pub mod script_backend;
mod script_surfaces;
pub mod server;
pub mod server_copy;
mod session_import;
mod session_reports;
pub mod snapshot_digest;
mod ssh_reconnect;
mod standalone_worker;
pub mod state;
pub mod state_store;
pub mod structural;
pub mod surface_states;
pub mod surface_types;
pub mod sweep;
#[cfg(test)]
mod test_host;
mod threads;
pub mod typing;
pub mod usage;
pub mod worker;
pub mod workspace_views;
mod worktrees;

pub use bootstrap::{DRAIN_WAIT, ensure_worker_running};
pub use controller::Bootstrap;
pub use paneflow_layout::Limits;
pub use protocol::{RESTART_RECOMMENDED, WORKER_PROTOCOL_VERSION, advertised_capabilities};
pub use state::ActivitySource;
pub use worker::{Launching, WorkerError, open_with};
