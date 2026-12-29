use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn is_zero(count: &u64) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessRef {
    pub pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ForegroundProcess {
    pub pid: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The first argument the process was started with")]
    pub argv0: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramRecord {
    #[schemars(description = "The id the program gave this status, empty for its only one")]
    pub id: String,
    #[schemars(description = "idle, working, done, blocked or error")]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What a blocked program waits for: permission, question or auth")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Percent done")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, rename = "msg", skip_serializing_if = "String::is_empty")]
    pub message: String,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
}

impl ProgramRecord {
    pub fn is_in_progress(&self) -> bool {
        matches!(self.state.as_str(), "working" | "blocked")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The process that set the terminal's title")]
    pub title_owner: Option<ProcessRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<ForegroundProcess>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub program_records: Vec<ProgramRecord>,
}

impl PaneFacts {
    pub fn is_empty(&self) -> bool {
        self.title_owner.is_none() && self.foreground.is_none() && self.program_records.is_empty()
    }

    pub fn release_in_progress(&mut self) {
        self.program_records
            .retain(|record| !record.is_in_progress());
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeclaredStatus {
    #[serde(default)]
    #[schemars(description = "idle, working, done, blocked or error")]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What a blocked program waits for: permission, question or auth")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Percent done")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[schemars(description = "How many times the program started working")]
    pub turns: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[schemars(description = "How many times it reported done")]
    pub finished: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[schemars(description = "How many times it reported an error")]
    pub errors: u64,
}

impl DeclaredStatus {
    pub fn is_in_progress(&self) -> bool {
        matches!(self.state.as_str(), "working" | "blocked")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionLifecycle {
    Starting,
    Running,
    Exited {
        code: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
    Failed {
        reason: String,
    },
    Lost,
    Unverified {
        reason: String,
    },
}

const LOWEST_ORDINARY_CODE: i32 = -0xFFFF;

pub fn signed_exit_code(code: i64) -> Option<i32> {
    i32::try_from(code)
        .ok()
        .or_else(|| u32::try_from(code).ok().map(u32::cast_signed))
}

pub fn is_windows_status(code: i64) -> bool {
    signed_exit_code(code).is_some_and(|code| code < LOWEST_ORDINARY_CODE)
}

const UNKNOWN_EXIT_CODE: i64 = -1;

pub fn exit_closes_surface(
    runtime: std::time::Duration,
    code: i64,
    signal: Option<&str>,
    on_completion: bool,
    quick_exit_threshold_ms: u64,
) -> bool {
    let stopped = signal.is_some() || code == UNKNOWN_EXIT_CODE || is_windows_status(code);
    on_completion
        && !stopped
        && (code == 0 || runtime > std::time::Duration::from_millis(quick_exit_threshold_ms))
}

pub fn exit_code_text(code: i64) -> String {
    match signed_exit_code(code) {
        Some(status) if status < LOWEST_ORDINARY_CODE => {
            format!("0x{:08X}", status.cast_unsigned())
        }
        Some(code) => code.to_string(),
        None => code.to_string(),
    }
}

impl SessionLifecycle {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }

    pub fn holds_ownership(&self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Unverified { .. }
        )
    }

    pub const fn stage(&self) -> LifecycleStage {
        match self {
            Self::Starting => LifecycleStage::Starting,
            Self::Running => LifecycleStage::Running,
            Self::Exited { .. } => LifecycleStage::Exited,
            Self::Failed { .. } => LifecycleStage::Failed,
            Self::Lost => LifecycleStage::Lost,
            Self::Unverified { .. } => LifecycleStage::Unverified,
        }
    }

    pub const fn label(&self) -> &'static str {
        self.stage().label()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStage {
    Starting,
    Running,
    Exited,
    Failed,
    Lost,
    Unverified,
}

impl LifecycleStage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Lost => "lost",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSummary {
    #[schemars(description = "The agent, such as claude or codex")]
    pub tool: String,
    #[schemars(
        description = "What the agent does, such as thinking, waiting_for_input or finished"
    )]
    pub state: String,
    #[schemars(description = "Where the state comes from: terminal or hook")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The agent's own conversation id")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_since_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errored: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RestartRecommendation {
    pub token: String,
    pub required_protocol: u32,
    pub core_protocol: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentRow {
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: String,
    pub generation: u64,
    pub hook_revision: u64,
    pub workspace: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub lifecycle: Option<SessionLifecycle>,
    pub live: bool,
    #[schemars(description = "live, stopped or non_resumable")]
    pub health: String,
    #[schemars(description = "idle, busy, attention or errored")]
    pub status: String,
    #[schemars(description = "Rises with every change of status")]
    pub state_seq: u64,
    pub activity: Option<AgentSummary>,
    #[schemars(description = "declared when the program reports its own status, else none")]
    pub activity_source: String,
    #[schemars(description = "How the last turn ended: completed, or failed with a reason")]
    pub outcome: Option<String>,
    pub runtime_id: Option<String>,
    pub foreground_runtime_id: Option<String>,
    pub declared_status: Option<DeclaredStatus>,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
    pub facts: PaneFacts,
    pub core_protocol: u32,
    pub core_build_id: String,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_recommended: Option<RestartRecommendation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentNotice {
    #[schemars(description = "finished, needs_input or errored")]
    pub kind: String,
    pub runtime_label: String,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionTag {
    #[default]
    Event,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectionFrame {
    #[serde(rename = "type")]
    pub frame: ProjectionTag,
    #[schemars(description = "The terminal session id the host assigned")]
    pub session: String,
    pub title: Option<String>,
    #[schemars(
        description = "The agent event behind this change, such as ai.stop; null when the terminal alone changed"
    )]
    pub kind: Option<String>,
    pub tool: Option<String>,
    pub pid: Option<u32>,
    pub tool_name: Option<String>,
    pub exit_code: Option<i64>,
    pub emitted_at_ms: Option<u64>,
    #[schemars(description = "interrupt when the user stopped the agent")]
    pub event_source: Option<String>,
    #[schemars(description = "What the agent's hook sent, as the agent wrote it")]
    pub hook_payload: Value,
    pub agent: Option<AgentSummary>,
    #[schemars(description = "declared when the program reports its own status, else none")]
    pub activity_source: String,
    #[schemars(description = "idle, busy, attention or errored")]
    pub status: String,
    pub outcome: Option<String>,
    pub runtime_id: Option<String>,
    pub foreground_runtime_id: Option<String>,
    pub declared_status: Option<DeclaredStatus>,
    pub program_status_capable: bool,
    pub program_status_reported: bool,
    pub facts: PaneFacts,
    pub updated_at_ms: u64,
    #[schemars(description = "The notification to show for this change, if any")]
    pub notify: Option<AgentNotice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    Reported,
    NoLimitsReported,
    NoCodexData,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanWindow {
    pub used_percent: f64,
    pub window_secs: u64,
    #[schemars(description = "Seconds since the Unix epoch when the window resets")]
    pub resets_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanUsage {
    #[schemars(description = "The agent runtime slug, such as claude or codex")]
    pub agent: String,
    pub config_dir: String,
    pub label: String,
    pub state: PlanState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<PlanWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<PlanWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImportStatus {
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub files: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Set when only this many days of past activity were read")]
    pub limited_days: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageFrame {
    pub plans: Vec<PlanUsage>,
    #[schemars(description = "Rises when the activity ledger changes: read usage.snapshot")]
    pub ledger_revision: u64,
    pub import: ImportStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_status_is_spelled_as_windows_names_it_and_an_ordinary_code_as_a_number() {
        for (code, text) in [
            (0, "0"),
            (3, "3"),
            (259, "259"),
            (70_000, "70000"),
            (-1, "-1"),
            (0xFFFF_FFFF, "-1"),
            (0xC000_0005, "0xC0000005"),
            (-1_073_741_819, "0xC0000005"),
            (0xC000_013A, "0xC000013A"),
            (0x8000_0003, "0x80000003"),
            (0xE06D_7363, "0xE06D7363"),
            (i64::MAX, "9223372036854775807"),
        ] {
            assert_eq!(exit_code_text(code), text);
            assert_eq!(is_windows_status(code), text.starts_with("0x"), "{text}");
        }
    }

    #[test]
    fn both_spellings_of_one_exit_code_are_the_same_code() {
        assert_eq!(signed_exit_code(0xC000_0005), Some(-1_073_741_819));
        assert_eq!(signed_exit_code(-1_073_741_819), Some(-1_073_741_819));
        assert_eq!(exit_code_text(-1_073_741_819), exit_code_text(0xC000_0005));
        assert_eq!(signed_exit_code(i64::MAX), None);
    }
}
