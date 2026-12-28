#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(test)]
mod access_rights;
mod beside;
pub mod command;
mod config_text;
pub mod confinement;
pub mod counters;
mod deletion;
pub mod directory_env;
#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test fixtures fail the test that calls them"
)]
pub mod fixture;
pub mod hardening;
mod leads;
mod left_out;
mod pointers;
mod private_config;
mod program_text;
mod raw_diff;
mod reference_tables;
pub mod repo;
mod saved_files;
pub mod search_path;
pub mod shares;
mod snapshot;
pub mod status;
pub mod submodules;
mod tracked_names;
mod unsaved;
pub mod user_open;
pub mod work_tree;
pub mod worktree;
mod worktree_content;
pub mod worktree_diff;
pub mod worktree_plan;
