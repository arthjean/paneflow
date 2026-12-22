use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use crate::process::ProcessIdentity;

pub const PROCESS_IDENTITY_KEY: &str = "process_identity";

pub const HOST_COUNTERS: &[&str] = &[
    "process_listings",
    "foreground_observations",
    "viewport_scans",
    "agent_bus_session_broadcasts",
    "agent_bus_session_removed_broadcasts",
    "agent_bus_event_broadcasts",
    "agent_bus_snapshot_broadcasts",
    "own_process_connections",
    "session_attach_requests",
    "session_output_requests",
];

pub const WORKER_COUNTERS: &[&str] = &[
    "snapshot_broadcasts",
    "projection_broadcasts",
    "sweeps",
    "usage_probes",
];

pub const DESKTOP_COUNTERS: &[&str] = &[
    "root_renders",
    "sidebar_renders",
    "host_agent_snapshots_applied",
    "session_list_calls",
    "git_spawns.total",
    "git_spawns.probe",
    "git_spawns.user_action",
    "git_spawns.by_subcommand.config",
    "git_spawns.by_subcommand.status",
    "git_spawns.by_subcommand.diff",
    "git_spawns.by_subcommand.diff-index",
    "git_spawns.by_subcommand.cat-file",
    "process_spawns",
];

#[derive(Debug, Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub fn increment(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub static PROCESS_LISTINGS: Counter = Counter::new();

pub static FOREGROUND_OBSERVATIONS: Counter = Counter::new();

pub static OWN_PROCESS_CONNECTIONS: Counter = Counter::new();

pub fn process_identity() -> ProcessIdentity {
    static IDENTITY: OnceLock<ProcessIdentity> = OnceLock::new();
    *IDENTITY.get_or_init(|| ProcessIdentity::capture(std::process::id()))
}

pub fn counters_value(mut counters: Map<String, Value>) -> Value {
    counters.insert(PROCESS_IDENTITY_KEY.to_string(), json!(process_identity()));
    Value::Object(counters)
}
