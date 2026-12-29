use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};

use paneflow_api::methods::facts::signed_exit_code;
use paneflow_config::schema::{SessionGeneration, SessionId};
use paneflow_ipc_client::ai_hook::LifecycleEventSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::manifest::{HookRecord, SessionLifecycle};
use crate::work_counters::Counter;

pub const MAX_AGENT_TEXT_BYTES: usize = 4 * 1024;

pub const SUBSCRIBER_QUEUE_SLOTS: usize = 256;

pub use paneflow_ipc_client::ai_hook::AiHookMethod as AgentEventKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEvent {
    pub session: SessionId,
    pub generation: Option<SessionGeneration>,
    pub kind: AgentEventKind,
    pub tool: String,
    pub pid: Option<u32>,
    pub tool_name: Option<String>,
    pub message: Option<String>,
    pub summary: Option<String>,
    pub exit_code: Option<i32>,
    pub emitted_at_ms: Option<u64>,
    pub received_at_ms: Option<u64>,
    pub event_source: Option<LifecycleEventSource>,
    pub payload: Value,
}

pub const ACCOUNT_ENV_KEYS: [&str; 2] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME"];

pub fn account_env(
    env: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    ACCOUNT_ENV_KEYS
        .iter()
        .filter_map(|key| {
            env.get(*key)
                .filter(|value| !value.is_empty())
                .map(|value| ((*key).to_string(), clamp_text(value)))
        })
        .collect()
}

pub const UNIDENTIFIED_TOOL: &str =
    "the event names no tool and the pane runs no recognized agent runtime";

pub fn clamp_text(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len().min(MAX_AGENT_TEXT_BYTES));
    for character in raw.chars().filter(|character| *character != '\0') {
        if text.len() + character.len_utf8() > MAX_AGENT_TEXT_BYTES {
            break;
        }
        text.push(character);
    }
    text
}

fn optional_text(params: &Value, keys: &[&str]) -> Option<String> {
    let payload = params.get("hook_payload");
    keys.iter().find_map(|key| {
        params
            .get(*key)
            .or_else(|| payload.and_then(|payload| payload.get(*key)))
            .and_then(Value::as_str)
            .map(clamp_text)
            .filter(|text| !text.trim().is_empty())
    })
}

impl AgentEvent {
    pub fn from_params(params: &Value) -> Result<Self, String> {
        let raw_session = params
            .get("session")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing session".to_string())?;
        let session = SessionId::parse(raw_session).map_err(|error| error.to_string())?;
        let generation = match params
            .get("runtime_generation")
            .or_else(|| params.get("generation"))
        {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value(value.clone())
                    .map_err(|error| format!("invalid generation: {error}"))?,
            ),
        };
        let raw_kind = params
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing kind".to_string())?;
        let kind = AgentEventKind::parse(raw_kind)
            .ok_or_else(|| format!("unsupported agent event kind: {raw_kind}"))?;
        let tool = params
            .get("tool")
            .and_then(Value::as_str)
            .map(clamp_text)
            .filter(|tool| !tool.is_empty())
            .ok_or_else(|| "missing tool".to_string())?;
        let pid = params
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0);
        let payload = params.get("hook_payload");
        let exit_code = params
            .get("exit_code")
            .or_else(|| payload.and_then(|payload| payload.get("exit_code")))
            .and_then(Value::as_i64)
            .and_then(signed_exit_code);
        if kind == AgentEventKind::Exit && exit_code.is_none() {
            return Err("an exit event needs an exit_code".to_string());
        }
        Ok(Self {
            session,
            generation,
            kind,
            tool,
            pid,
            tool_name: optional_text(params, &["tool_name"]),
            message: optional_text(params, &["message"]),
            summary: optional_text(
                params,
                &["last_assistant_message", "last_result", "summary"],
            ),
            exit_code,
            emitted_at_ms: params.get("emitted_at_ms").and_then(Value::as_u64),
            received_at_ms: None,
            event_source: LifecycleEventSource::from_wire_params(params),
            payload: params
                .get("hook_payload")
                .cloned()
                .unwrap_or_else(|| json!({})),
        })
    }

    pub fn is_interrupt(&self) -> bool {
        self.event_source == Some(LifecycleEventSource::Interrupt)
    }

    pub fn to_frame(&self, generation: SessionGeneration) -> Value {
        json!({
            "type": "event",
            "session": self.session,
            "generation": generation,
            "kind": self.kind.as_str(),
            "tool": self.tool,
            "pid": self.pid,
            "tool_name": self.tool_name,
            "message": self.message,
            "summary": self.summary,
            "exit_code": self.exit_code,
            "emitted_at_ms": self.emitted_at_ms,
            "received_at_ms": self.received_at_ms,
            "event_source": self.event_source.map(LifecycleEventSource::as_str),
            "hook_payload": self.payload,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSignals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<paneflow_api::methods::events::TerminalSizeChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_owner: Option<crate::pane_facts::ProcessRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<crate::pane_facts::ProcessRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSnapshotEntry {
    #[serde(default)]
    pub read_order: u64,
    pub session: SessionId,
    pub generation: SessionGeneration,
    pub launch_shell: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drawn: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub account_env: std::collections::BTreeMap<String, String>,
    pub lifecycle: SessionLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<crate::process::ProcessIdentity>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_another_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<paneflow_config::schema::WorkspaceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook: Option<HookRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_changed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bell_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_status: Option<crate::program_status::DeclaredStatus>,
    #[serde(default)]
    pub program_status_capable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub program_status_reported: bool,
    #[serde(
        default,
        skip_serializing_if = "crate::pane_facts::PaneFacts::is_empty"
    )]
    pub facts: crate::pane_facts::PaneFacts,
    #[serde(default)]
    pub terminal: TerminalSignals,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandboxed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandbox_unix_scope: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_runtime: Option<crate::runtime_observer::RuntimeObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_foreground_runtime_id: Option<String>,
    #[serde(default)]
    pub host_protocol_version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_build_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_feed: Option<Box<crate::host::ProgramFeed>>,
}

pub struct AgentSubscription {
    pub id: u64,
    pub frames: Receiver<Value>,
}

#[derive(Default)]
pub struct AgentBus {
    next_id: AtomicU64,
    subscribers: Mutex<Vec<AgentSubscriber>>,
    broadcasts: BroadcastCounts,
}

#[derive(Debug, Default)]
pub struct BroadcastCounts {
    pub session: Counter,
    pub session_removed: Counter,
    pub snapshot: Counter,
    pub event: Counter,
    pub other: Counter,
}

impl BroadcastCounts {
    fn record(&self, frame: &Value) {
        let counter = match frame.get("type").and_then(Value::as_str) {
            Some("session") => &self.session,
            Some("session_removed") => &self.session_removed,
            Some("snapshot") => &self.snapshot,
            Some("event") => &self.event,
            _ => &self.other,
        };
        counter.increment();
    }
}

struct AgentSubscriber {
    id: u64,
    tx: SyncSender<Value>,
    manifest_changes: bool,
}

fn is_manifest_change(frame: &Value) -> bool {
    matches!(
        frame.get("type").and_then(Value::as_str),
        Some(
            "session"
                | "session_removed"
                | crate::host::PROGRAM_NEWS_FRAME
                | crate::port_watch::PORTS_FRAME
        )
    )
}

impl AgentBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self) -> AgentSubscription {
        self.subscribe_with(false)
    }

    pub fn follow(&self) -> AgentSubscription {
        self.subscribe_with(true)
    }

    fn subscribe_with(&self, manifest_changes: bool) -> AgentSubscription {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, frames) = sync_channel(SUBSCRIBER_QUEUE_SLOTS);
        self.lock().push(AgentSubscriber {
            id,
            tx,
            manifest_changes,
        });
        AgentSubscription { id, frames }
    }

    pub fn unsubscribe(&self, id: u64) {
        self.lock().retain(|subscriber| subscriber.id != id);
    }

    pub fn disconnect_all(&self) {
        self.lock().clear();
    }

    #[cfg(test)]
    pub fn subscriber_count(&self) -> usize {
        self.lock().len()
    }

    pub fn broadcasts(&self) -> &BroadcastCounts {
        &self.broadcasts
    }

    pub fn broadcast(&self, frame: &Value) {
        self.broadcasts.record(frame);
        let manifest_change = is_manifest_change(frame);
        let mut subscribers = self.lock();
        subscribers.retain(|subscriber| {
            if manifest_change && !subscriber.manifest_changes {
                return true;
            }
            match subscriber.tx.try_send(frame.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    log::warn!(
                        "paneflow-host: agent subscriber {} fell behind and was dropped",
                        subscriber.id
                    );
                    false
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<AgentSubscriber>> {
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: AgentEventKind, emitted_at_ms: Option<u64>, pid: Option<u32>) -> AgentEvent {
        AgentEvent {
            session: SessionId::new(),
            generation: None,
            kind,
            tool: "claude".to_string(),
            pid,
            tool_name: None,
            message: None,
            summary: None,
            exit_code: (kind == AgentEventKind::Exit).then_some(0),
            emitted_at_ms,
            received_at_ms: None,
            event_source: None,
            payload: json!({}),
        }
    }

    #[test]
    fn wire_params_are_validated_before_any_state_change() {
        let session = SessionId::new();
        let params = json!({
            "session": session.to_string(),
            "kind": "ai.tool_use",
            "tool": "codex",
            "pid": 42,
            "tool_name": "Edit",
            "emitted_at_ms": 7,
            "hook_payload": {"tool_name": "Edit"},
        });
        let event = AgentEvent::from_params(&params).expect("valid event");
        assert_eq!(event.session, session);
        assert_eq!(event.kind, AgentEventKind::ToolUse);
        assert_eq!(event.tool_name.as_deref(), Some("Edit"));

        let stopped = AgentEvent::from_params(&json!({
            "session": session.to_string(),
            "kind": "ai.stop",
            "tool": "claude",
            "hook_payload": {"summary": "3 files changed"},
        }))
        .expect("valid stop");
        assert_eq!(stopped.summary.as_deref(), Some("3 files changed"));

        let exited = AgentEvent::from_params(&json!({
            "session": session.to_string(),
            "kind": "ai.exit",
            "tool": "claude",
            "hook_payload": {"exit_code": 130},
        }))
        .expect("valid exit");
        assert_eq!(exited.exit_code, Some(130));
        for told in [-1_073_741_819_i64, 0xC000_0005] {
            let crashed = AgentEvent::from_params(&json!({
                "session": SessionId::new(),
                "kind": "ai.exit",
                "tool": "codex",
                "exit_code": told,
            }))
            .unwrap();
            assert_eq!(crashed.exit_code, Some(-1_073_741_819));
            assert_eq!(
                crashed.to_frame(SessionGeneration::FIRST)["exit_code"],
                -1_073_741_819,
                "older servers and windows read the signed form only"
            );
        }

        assert!(AgentEvent::from_params(&json!({"kind": "ai.stop", "tool": "c"})).is_err());
        assert!(
            AgentEvent::from_params(
                &json!({"session": session.to_string(), "kind": "ai.nope", "tool": "c"})
            )
            .is_err()
        );
        assert!(
            AgentEvent::from_params(
                &json!({"session": session.to_string(), "kind": "ai.exit", "tool": "c"})
            )
            .is_err(),
            "an exit without a code is not an outcome"
        );
    }

    #[test]
    fn an_interrupted_stop_keeps_its_marker_and_drops_the_summary() {
        let session = SessionId::new();
        let interrupted = AgentEvent::from_params(&json!({
            "session": session.to_string(),
            "kind": "ai.stop",
            "tool": "claude",
            "event_source": "interrupt",
            "hook_payload": {"last_result": "partial answer"},
        }))
        .expect("valid stop");
        assert!(interrupted.is_interrupt());
        let frame = interrupted.to_frame(SessionGeneration::FIRST);
        assert_eq!(
            frame["event_source"], "interrupt",
            "the controller must see the interrupt to skip its completion flow"
        );

        let natural = AgentEvent::from_params(&json!({
            "session": session.to_string(),
            "kind": "ai.stop",
            "tool": "claude",
            "hook_payload": {"last_result": "done", "event_source": "natural"},
        }))
        .expect("valid stop");
        assert!(!natural.is_interrupt());
        assert!(natural.to_frame(SessionGeneration::FIRST)["event_source"].is_null());
    }

    #[test]
    fn a_broadcast_frame_carries_everything_a_controller_reduces_from() {
        let mut exited = event(AgentEventKind::Exit, Some(9), Some(42));
        exited.exit_code = Some(130);
        exited.tool_name = Some("Edit".to_string());
        exited.payload = json!({"summary": "interrupted"});
        let frame = exited.to_frame(SessionGeneration::FIRST);

        assert_eq!(frame["type"], "event");
        assert_eq!(frame["kind"], "ai.exit");
        assert_eq!(frame["exit_code"], 130);
        assert_eq!(frame["tool_name"], "Edit");
        assert_eq!(frame["pid"], 42);
        assert_eq!(frame["emitted_at_ms"], 9);
        assert_eq!(frame["hook_payload"]["summary"], "interrupted");
        assert!(frame["agent"].is_null());
    }

    #[test]
    fn each_broadcast_counts_exactly_once_under_its_frame_type_even_without_subscribers() {
        let bus = AgentBus::new();
        bus.broadcast(&json!({"type": "session", "entry": {}}));
        let counts = bus.broadcasts();
        assert_eq!(counts.session.get(), 1);
        assert_eq!(counts.snapshot.get(), 0);
        let _subscription = bus.subscribe();
        bus.broadcast(&json!({"type": "snapshot", "sessions": []}));
        bus.broadcast(&json!({"type": "event"}));
        bus.broadcast(&json!({"type": "session_removed"}));
        bus.broadcast(&json!({"kind": "untyped"}));
        let counts = bus.broadcasts();
        assert_eq!(
            [
                counts.session.get(),
                counts.snapshot.get(),
                counts.event.get(),
                counts.session_removed.get(),
                counts.other.get(),
            ],
            [1, 1, 1, 1, 1]
        );
    }

    #[test]
    fn a_subscriber_that_falls_behind_is_dropped_not_blocked() {
        let bus = AgentBus::new();
        let subscription = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 1);
        for _ in 0..SUBSCRIBER_QUEUE_SLOTS + 1 {
            bus.broadcast(&json!({"type": "event"}));
        }
        assert_eq!(bus.subscriber_count(), 0);
        drop(subscription);

        let subscription = bus.subscribe();
        bus.broadcast(&json!({"type": "event"}));
        assert_eq!(
            subscription.frames.try_recv().map(|v| v["type"].clone()),
            Ok(json!("event"))
        );
        bus.unsubscribe(subscription.id);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn clamp_text_cuts_multibyte_input_on_a_character_boundary() {
        let raw = "€".repeat(MAX_AGENT_TEXT_BYTES);
        let clamped = clamp_text(&raw);
        assert_eq!(clamped.len(), MAX_AGENT_TEXT_BYTES / 3 * 3);
        assert!(clamped.chars().all(|character| character == '€'));
    }

    #[test]
    fn clamp_text_drops_a_character_straddling_the_budget() {
        let raw = format!("{}\u{1F600}tail", "a".repeat(MAX_AGENT_TEXT_BYTES - 2));
        let clamped = clamp_text(&raw);
        assert_eq!(clamped.len(), MAX_AGENT_TEXT_BYTES - 2);
        assert!(clamped.bytes().all(|byte| byte == b'a'));
    }

    #[test]
    fn clamp_text_removes_nul_before_applying_the_budget() {
        let raw = format!("{}{}", "\0".repeat(16), "b".repeat(MAX_AGENT_TEXT_BYTES));
        assert_eq!(clamp_text(&raw), "b".repeat(MAX_AGENT_TEXT_BYTES));
        assert_eq!(clamp_text("a\0b\0c"), "abc");
    }

    #[test]
    fn clamp_text_keeps_short_ascii_input_unchanged() {
        let raw = "x".repeat(MAX_AGENT_TEXT_BYTES);
        assert_eq!(clamp_text(&raw), raw);
        assert_eq!(clamp_text("hello"), "hello");
        assert_eq!(clamp_text(""), "");
    }

    #[test]
    fn an_event_with_long_multibyte_text_is_clamped_without_panicking() {
        let params = json!({
            "session": SessionId::new().to_string(),
            "kind": "ai.notification",
            "tool": "claude",
            "message": "é".repeat(MAX_AGENT_TEXT_BYTES),
        });
        let parsed = AgentEvent::from_params(&params).expect("event parses");
        let message = parsed.message.expect("message kept");
        assert!(message.len() <= MAX_AGENT_TEXT_BYTES);
        assert!(message.chars().all(|character| character == 'é'));
    }
}
