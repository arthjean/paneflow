#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../test_support/child.rs"]
mod child;
#[path = "../../test_support/resumed.rs"]
mod resumed;

mod announcements;
#[path = "../../paneflow-host/tests/caller_identity.rs"]
mod caller_identity;
#[path = "../../paneflow-host/tests/claude_hook_real.rs"]
mod claude_hook_real;
mod client_scripts;
#[path = "../../paneflow-host/tests/cmd_program_resume.rs"]
mod cmd_program_resume;
mod cut_clients;
mod data_streams;
#[path = "../../paneflow-host/tests/declared_observation_hold_windows.rs"]
mod declared_observation_hold_windows;
#[path = "../../paneflow-host/tests/detect_program_resume_unix.rs"]
mod detect_program_resume_unix;
#[path = "../../paneflow-host/tests/detect_program_resume_windows.rs"]
mod detect_program_resume_windows;
#[path = "../../paneflow-host/tests/genuine_callers.rs"]
mod genuine_callers;
#[path = "../../paneflow-host/tests/hook_program_resume.rs"]
mod hook_program_resume;
#[path = "../../paneflow-host/tests/hook_program_resume_windows.rs"]
mod hook_program_resume_windows;
mod hostile_scripts;
mod killed_launch_linux;
mod killed_launch_windows;
#[path = "../../paneflow-host/tests/lifecycle.rs"]
mod lifecycle;
#[path = "../../paneflow-host/tests/linux_kernel_matrix.rs"]
mod linux_kernel_matrix;
mod lua_surfaces;
mod machines;
mod mouse_selection;
mod msi_upgrade;
mod network_plugins;
mod one_server;
mod other_account;
mod own_agent_events;
#[path = "../../paneflow-host/tests/ownership_probes.rs"]
mod ownership_probes;
mod paired_servers;
#[path = "../../paneflow-host/tests/pane_authorization.rs"]
mod pane_authorization;
#[path = "../../paneflow-host/tests/pane_facts.rs"]
mod pane_facts;
mod ports;
mod program_events;
#[path = "../../paneflow-host/tests/program_resume.rs"]
mod program_resume;
#[path = "../../paneflow-host/tests/program_resume_launch.rs"]
mod program_resume_launch;
#[path = "../../paneflow-host/tests/program_resume_windows.rs"]
mod program_resume_windows;
mod protocol_listeners;
mod public_api;
mod recorded_client;
mod refused_home;
mod remote_surfaces;
mod restart;
#[path = "../../paneflow-host/tests/restore_burst.rs"]
mod restore_burst;
#[path = "../../paneflow-host/tests/sandboxed_pane.rs"]
mod sandboxed_pane;
mod sandboxed_pane_deletions;
#[path = "../../paneflow-host/tests/sandboxed_pane_macos.rs"]
mod sandboxed_pane_macos;
mod sandboxed_pane_requests;
#[path = "../../paneflow-host/tests/sandboxed_pane_windows.rs"]
mod sandboxed_pane_windows;
#[cfg(windows)]
mod server_rights;
mod server_surfaces;
mod workspace_view;
