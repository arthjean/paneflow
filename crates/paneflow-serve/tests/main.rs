#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(windows)]
#[path = "../../test_support/administrator_files.rs"]
mod administrator_files;
#[path = "../../test_support/child.rs"]
mod child;
mod common;
#[allow(clippy::unwrap_in_result)]
#[path = "../../test_support/cutting_link.rs"]
mod cutting_link;
mod pane;
mod support;

mod agent_callers;
#[cfg(windows)]
mod config_watch_release;
mod drawn_surfaces;
mod events_conformance;
mod file_open;
mod layout_authority;
mod legacy_mcp_upgrade;
mod pane_authorization;
mod prompt_conformance;
mod prompt_tokens;
mod revision_translation;
mod sandbox_inheritance;
mod sandboxed_pane_endpoint;
mod state_store;
mod surface_files;
mod surface_streams;
mod surface_types;
mod terminal_files;
mod tunnel_surfaces;
mod viewer_surfaces;
mod worker_agent_actions;
mod worker_agent_prompts;
mod worker_agent_status;
mod worker_batch_launch;
mod worker_config;
mod worker_follow;
mod worker_launch;
mod worker_lifecycle;
mod worker_push;
mod worker_registry;
mod worker_structural;
mod worker_sweep;
mod worker_usage;
mod worker_usage_probe;
mod worker_worktrees;
