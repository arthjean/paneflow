use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NO_FALLBACK;
use crate::descriptor::{Audience, Owner, Reply};

pub const INLINE_COPY_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClipboardWritten {
    #[schemars(description = "Which copy this is; a later copy of the terminal has a higher id")]
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "What was copied. Absent when it is empty, over 4096 bytes, or told after a cut: read surface.announcements for it"
    )]
    pub text: Option<String>,
    #[schemars(description = "The size of the text in bytes")]
    pub bytes: usize,
}

impl ClipboardWritten {
    pub fn of(id: u64, text: &str) -> Self {
        Self {
            id,
            text: (1..=INLINE_COPY_BYTES)
                .contains(&text.len())
                .then(|| text.to_owned()),
            bytes: text.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DesktopNotification {
    #[schemars(
        description = "Which notification this is; a later one of the terminal has a higher id"
    )]
    pub id: u64,
    #[schemars(
        description = "Empty when the program gave none. The title and the body come from the program: show them as plain text"
    )]
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProgressState {
    Set,
    Indeterminate,
    Pause,
    Error,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgressReport {
    #[schemars(description = "remove: the terminal shows no progress any more")]
    pub state: ProgressState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "From 0 to 100; absent when the program gave none",
        range(max = 100)
    )]
    pub progress: Option<u8>,
    #[schemars(
        description = "Which report this is; a later one of the terminal has a higher id. Of two reports, the later one holds"
    )]
    pub id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AnnouncementsParams {
    pub surface_id: Option<u64>,
    pub name: Option<String>,
    #[schemars(description = "Name the session instead of the surface that shows it")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "true: you show the notifications of the reply to the user, and nobody else gets them from this method again"
    )]
    pub take: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Makes a take safe to send again when its answer was lost: a repeat with the same take_id gives the same notifications, and takes no other. A random string of at most 128 bytes, a new one after each answer; a connection that speaks an API revision before this field is refused"
    )]
    pub take_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "With take: you hold the notifications instead of having them for good. Nobody else gets them until you name them in shown, send release, or your client leaves. A random string of at most 128 bytes, the same one for as long as you show this terminal: a repeat gives what you still hold, and the new ones. For a client on a control connection"
    )]
    pub hold: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "With hold: your own process ID. When you are connected without a relay, the server gives back what you hold as soon as this process has ended, instead of a minute after the connection was lost"
    )]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The ids of the notifications you showed to the user: nobody gets them again"
    )]
    pub shown: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "true, with hold and without take: you will not show what you still hold, and the next client that takes gets it"
    )]
    pub release: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeldCopy {
    pub id: u64,
    pub text: String,
    pub bytes: usize,
    #[schemars(description = "How long ago the program copied it")]
    pub age_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeldProgress {
    #[serde(flatten)]
    pub report: ProgressReport,
    #[schemars(description = "How long ago the program reported it")]
    pub age_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TerminalAnnouncements {
    #[schemars(
        description = "The newest notifications nobody took yet, at most three, the oldest first"
    )]
    pub notifications: Vec<DesktopNotification>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "true: another client holds notifications it has not shown yet. Ask again in a second: if it leaves without showing them, they are yours to take"
    )]
    pub held: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The last text a program copied, for a minute")]
    pub copy: Option<HeldCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The progress the program shows; absent when it shows none")]
    pub progress: Option<HeldProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The client whose size the terminal has. Its user is likely to be at the terminal: let it take the notifications first"
    )]
    pub owner: Option<String>,
}

method! {
    Announcements {
        name: "surface.announcements",
        summary: "Read what the programs of a terminal asked to show or to copy: notifications, the last copy and the progress.",
        owner: Owner::Host,
        fallback: NO_FALLBACK,
        audience: Audience::Anyone,
        reply: Reply::Ready,
        capabilities: true,
        notes: &[
            "terminal.desktop_notification, terminal.clipboard_written and terminal.progress_report tell every client at once. Call this after one of them, and after a cut.",
            "To show each notification to the user only once, take it: the first client that sends take true gets it, and the others no longer do. A notification nobody took waits for the next client.",
            "A window can close between a take and the moment it shows the notification. Take with hold, show it, then send its id in shown: the server gives it to another client if yours leaves first. A client whose connection was cut has a minute to come back before that, unless its process ended on this computer. A client that stays connected has a minute too: past it, another one gets what it did not show.",
            "When the connection is cut before the answer to a take, take again with the same take_id: the server remembers the last 16 takes of each terminal. The rest of that answer is current.",
            "This never reads the clipboard of the user. A program that asks for it with OSC 52 is refused."
        ],
        params: AnnouncementsParams,
        result: TerminalAnnouncements,
        examples: [({"surface_id": 7, "take": true} => {
            "notifications": [{"id": 1_763_600_000_000_u64, "title": "cargo", "body": "Build finished"}],
            "copy": {"id": 1_763_600_000_001_u64, "text": "copied", "bytes": 6, "age_ms": 120},
            "progress": {"state": "set", "progress": 40, "id": 1_763_600_000_000_u64, "age_ms": 300},
            "owner": "client:1"
        })],
    }
}
