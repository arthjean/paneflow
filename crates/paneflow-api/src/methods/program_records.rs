use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::facts::ProcessRef;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramStatusRecord {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(
        description = "The id the program gave this status, as a path such as build/test; absent for its root status"
    )]
    pub id: String,
    #[schemars(description = "idle, working, done, blocked or error")]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What a blocked program waits for: permission, question or auth")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Percent done, while working or blocked")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(description = "The app this status named itself; absent when it named none")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(description = "Its own app, or the app of its nearest ancestor that names one")]
    pub effective_app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, rename = "msg", skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[schemars(description = "When the server received the report, by its own clock")]
    pub updated_at_ms: u64,
    #[schemars(
        description = "Stays the same while the program reports this id again. A higher number is a new status: the one you knew under this id was removed first, even if no event said so"
    )]
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The foreground process when the report arrived; absent when unknown"
    )]
    pub owner: Option<ProcessRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordChangeReason {
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "clear: the program cleared the id or one of its ancestors. child_exited: the terminal's program ended, which drops working and blocked statuses. reset: the terminal was reset, or runs a new program. prompt: the shell shows its prompt again, which drops working and blocked statuses. foreground: another process took the foreground, which drops working and blocked statuses it does not own. evicted: a new id arrived while the terminal held as many statuses as it may, and this one had gone the longest without a report. A server that no longer remembers the reason, after hundreds of later removals, says clear."
)]
pub enum RecordRemovalReason {
    Clear,
    ChildExited,
    Reset,
    Prompt,
    Foreground,
    Evicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramRecordChanged {
    #[schemars(description = "The id of the status, empty for the program's root status")]
    pub id: String,
    pub record: ProgramStatusRecord,
    pub reason: RecordChangeReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramRecordRemoved {
    #[schemars(description = "The removed ids, sorted, never none; empty text is the root status")]
    pub ids: Vec<String>,
    pub reason: RecordRemovalReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordNews {
    Changed(Box<ProgramRecordChanged>),
    Removed(ProgramRecordRemoved),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramRecordsParams {
    #[schemars(description = "The session id")]
    pub session: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramRecordsResult {
    #[schemars(description = "Sorted by id")]
    pub records: Vec<ProgramStatusRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResumeSource {
    Report,
    Detected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramResumeSummary {
    #[schemars(description = "The record's number in its session")]
    pub record: u64,
    #[schemars(description = "The process the record restarts")]
    pub owner: ProcessRef,
    #[schemars(description = "The program's name, without its folder")]
    pub program: String,
    pub cwd: String,
    #[schemars(description = "When the server recorded it, in Unix milliseconds")]
    pub reported_at: u64,
    #[schemars(
        description = "report when the program reported itself, detected when a rule with detect found it running"
    )]
    pub source: ResumeSource,
    #[schemars(
        description = "Whether a restart would use this record; true for one at most. It is the program in front, or the one that was when the terminal ended; with none in front, the newest report"
    )]
    pub chosen: bool,
    #[schemars(description = "Whether a rule lets it restart without asking")]
    pub trusted: bool,
    #[schemars(description = "The rule that decided")]
    pub rule: Option<String>,
    #[schemars(
        description = "Why it is not trusted, such as no_rule, wrapped, extra_argument, program_not_found or program_in_dir; treat a reason you do not know as not trusted"
    )]
    pub untrusted_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeRecordRow {
    #[schemars(description = "The session id")]
    pub session: String,
    #[serde(flatten)]
    pub summary: ProgramResumeSummary,
    #[schemars(description = "The file a restart runs; null unless trusted")]
    pub program_path: Option<String>,
    #[schemars(
        description = "What a restart runs, element by element; only the program's name when a rule refused it. It can hold a secret"
    )]
    pub command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "What the program reported, element by element; absent when command is the same"
    )]
    pub reported_command: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The variables a restart sets, as NAME=value sorted by name: those the rule keeps, read from the environment the program started with. Absent for a record that is not trusted, for a detected one, and when none comes back. A value can hold a secret"
    )]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when a restart sets variables this caller may not read: a sandboxed pane, a paired device or an unidentified caller"
    )]
    pub env_withheld: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResumeRecordsResult {
    #[schemars(description = "Newest first within each session")]
    pub records: Vec<ResumeRecordRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "report: a program reported, or a restart used a record. clear: a program or the user removed a record. rejected: a report failed its checks and took its record away. owner_exited: a record's program ended. rules_changed: other resume rules apply. detected: a rule with detect found a program. foreground: another program came to the front, and a restart would now use another record."
)]
pub enum ResumeChangeReason {
    Report,
    Clear,
    Rejected,
    OwnerExited,
    RulesChanged,
    Detected,
    Foreground,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgramResumeChanged {
    #[schemars(
        description = "The whole list, newest first: replace the one you hold. Commands and variables are left out, since they can hold secrets; session.resume_records lists them"
    )]
    pub records: Vec<ProgramResumeSummary>,
    pub reason: ResumeChangeReason,
}
