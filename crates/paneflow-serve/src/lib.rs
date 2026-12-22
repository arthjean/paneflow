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
pub mod agent_asks;
pub mod agent_caller;
pub mod agent_prompts;
mod authority;
pub mod bootstrap;
pub mod config_runtime;
pub mod control_follow;
pub mod control_lane;
pub mod controller;
pub mod core;
pub mod core_link;
pub mod event_log;
pub mod grant_methods;
#[cfg(test)]
mod grant_tests;
pub mod handles;
pub mod integrations;
pub mod launcher;
pub mod layout_authority;
pub mod notifications;
pub mod pane_grants;
pub mod prompts;
pub mod protocol;
pub mod registry;
pub mod script_backend;
pub mod server;
pub mod server_copy;
mod session_reports;
pub mod snapshot_digest;
pub mod state;
pub mod structural;
pub mod sweep;
#[cfg(test)]
mod test_host;
pub mod typing;
pub mod usage;
pub mod worker;
pub mod workspace_views;
mod worktrees;

pub use bootstrap::{DRAIN_WAIT, ensure_worker_running};
pub use controller::Bootstrap;
pub use protocol::{RESTART_RECOMMENDED, WORKER_PROTOCOL_VERSION, advertised_capabilities};
pub use state::ActivitySource;
pub use worker::{Launching, WorkerError, open_with};
