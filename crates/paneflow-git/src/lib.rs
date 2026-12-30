#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod command;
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
#[cfg(test)]
mod moments;
#[cfg(test)]
#[path = "../../test_support/mounted_folder.rs"]
mod mounted_folder;
mod paths;
mod pointers;
mod raw_diff;
mod reference_tables;
pub mod repo;
mod saved_files;
pub mod shares;
mod snapshot;
pub mod status;
pub mod submodules;
mod unsaved;
#[cfg(test)]
mod user_actions_tests;
pub mod user_open;
pub mod worktree;
mod worktree_content;
pub mod worktree_diff;
pub mod worktree_plan;
