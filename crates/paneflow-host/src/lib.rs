#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unwrap_in_result,
        clippy::panic
    )
)]

pub mod agent;
mod agent_socket;
mod announcement_feed;
pub mod bootstrap;
pub mod client;
pub mod client_key;
pub mod cold_text;
#[cfg(windows)]
pub mod console_guard;
pub mod control;
pub mod data_stream;
pub mod drawn;
pub mod endpoint;
pub mod env;
pub mod far;
mod folder_claims;
pub mod genuine;
pub mod helpers;
pub mod host;
mod image_control;
mod image_file;
mod image_ledger;
mod image_names;
mod image_relay;
#[cfg(any(test, feature = "test-support"))]
pub mod input_gate;
pub mod input_mode;
mod input_parts;
mod kept_output;
pub mod keystroke;
pub mod machine;
pub mod maintenance;
#[cfg(windows)]
mod managed_pi;
pub mod manifest;
pub mod owner_facts;
pub mod owner_watch;
#[cfg(any(target_os = "macos", test))]
mod paced_input;
pub mod pairing;
pub mod pane_endpoint;
pub mod pane_facts;
pub mod peer;
pub mod persistence;
pub mod port_watch;
pub mod process;
mod process_info;
mod process_listing;
pub mod program_resume;
pub mod program_status;
pub mod protocol;
pub mod pty;
mod record_feed;
pub mod remote;
pub mod resume_launch;
pub mod resume_rules;
pub mod runtime;
pub mod runtime_observer;
pub mod sandbox;
mod sealed_file;
pub mod server;
pub mod service;
pub mod session_data;
pub mod ssh;
pub mod stream;
mod surface_event;
pub mod tail;
pub mod terminfo;
pub mod timings;
pub mod tmux_compat;
pub mod transfers;
pub mod viewport_scan;
pub mod work_counters;
pub mod worker_lane;
mod wrapped_command;

pub use paneflow_wire::departure;

pub use paneflow_config::schema::{HostInstanceToken, SessionGeneration, SessionId};

pub use bootstrap::{
    BootstrapError, HostLifetime, Probe, ensure_host_running, ensure_host_running_for, probe,
};
pub use client::{HostClient, HostClientError, SessionTextReply};
pub use host::{
    CellSize, CreateSession, HostError, RemovedAfterStop, SessionAppearance, SessionHost,
    SessionReconnection, SessionRow, SessionSummary,
};
pub use manifest::{SessionLifecycle, SessionManifest};
pub use process::{ProcessIdentity, ProcessVerdict};
pub use protocol::{ClientHello, HOST_PROTOCOL_VERSION, InputOrigin};
pub use runtime::Checkpoint;
pub use server::{ServerHandle, end_with_owner, serve};
pub use timings::HostTimings;
