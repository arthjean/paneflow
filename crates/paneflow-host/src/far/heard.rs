use paneflow_api::methods::facts::ForegroundProcess;
use paneflow_config::schema::{SessionGeneration, SessionId};
use serde_json::{Map, Value, json};

use crate::program_status::is_format_character;

const LONGEST_MESSAGE: usize = 2048;
const LONGEST_NAME: usize = 128;
const NO_LOCAL_PROCESS: u32 = 1 << 30;
const TOLD: [&str; 3] = ["tool_name", "message", "event_source"];
const TOLD_BY_A_HOOK: [&str; 11] = [
    "hook_event_name",
    "tool_name",
    "message",
    "notification_type",
    "reason",
    "error",
    "last_assistant_message",
    "last_result",
    "summary",
    "result",
    "event_source",
];

fn is_text(c: char) -> bool {
    matches!(c, '\n' | '\t') || !(c.is_control() || is_format_character(c))
}

pub(super) fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| is_text(*c))
        .take(LONGEST_MESSAGE)
        .collect()
}

pub(super) fn screen(text: &str) -> Vec<u8> {
    let mut shown = String::with_capacity(text.len());
    for c in text.trim_end().chars() {
        match c {
            '\n' => shown.push_str("\r\n"),
            '\t' => shown.push(c),
            _ if c.is_control() => {}
            _ => shown.push(c),
        }
    }
    shown.into_bytes()
}

pub(super) fn token(text: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    (!text.is_empty() && text.len() <= LONGEST_NAME && text.chars().all(plain))
        .then(|| text.to_owned())
}

pub(super) fn data(value: Value) -> Value {
    match value {
        Value::String(text) => json!(line(&text)),
        Value::Array(values) => values.into_iter().map(data).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (line(&name), data(value)))
            .collect::<Map<_, _>>()
            .into(),
        other => other,
    }
}

fn texts(from: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|name| {
            let text: String = from[*name]
                .as_str()?
                .chars()
                .filter(|c| is_text(*c))
                .collect();
            Some(((*name).to_owned(), json!(text)))
        })
        .collect()
}

pub(super) fn agent_event(frame: &Value, session: &SessionId) -> Value {
    let mut hook = texts(&frame["hook_payload"], &TOLD_BY_A_HOOK);
    let mut event = texts(frame, &TOLD);
    for (from, into) in [(&frame["hook_payload"], &mut hook), (frame, &mut event)] {
        if let Some(code) = from["exit_code"].as_i64() {
            into.insert("exit_code".into(), json!(code));
        }
    }
    if let Some(at) = frame["emitted_at_ms"].as_u64() {
        event.insert("emitted_at_ms".into(), json!(at));
    }
    for name in ["kind", "tool"] {
        if let Some(told) = frame[name].as_str().and_then(token) {
            event.insert(name.into(), json!(told));
        }
    }
    event.insert("session".into(), json!(session));
    event.insert("runtime_generation".into(), json!(SessionGeneration::FIRST));
    event.insert("hook_payload".into(), hook.into());
    event.into()
}

pub(super) fn foreground(process: ForegroundProcess) -> ForegroundProcess {
    let name = |path: &str| -> String {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        line(name).chars().take(LONGEST_NAME).collect()
    };
    ForegroundProcess {
        pid: NO_LOCAL_PROCESS | (process.pid & (NO_LOCAL_PROCESS - 1)),
        name: name(&process.name),
        argv0: process.argv0.as_deref().map(name),
        cwd: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_keeps_what_an_agent_says_and_drops_what_a_program_could_open() {
        let path = "\\\\files.invalid\\share\\x";
        let session = SessionId::new();
        let kept = agent_event(
            &json!({"session": "theirs", "kind": "ai.stop", "tool": "claude", "pid": 4242,
                "transcript_path": path, "cwd": path, "emitted_at_ms": 7, "surprise": path,
                "hook_payload": {"hook_event_name": "Stop", "transcript_path": path,
                    "session_id": "theirs", "summary": "one\n\u{1b}[2Jtwo\u{202e}", "exit_code": 3,
                    "tool_input": {"file_path": path}}}),
            &session,
        );
        assert_eq!(
            kept,
            json!({"session": session, "runtime_generation": 1, "kind": "ai.stop",
                "tool": "claude", "emitted_at_ms": 7,
                "hook_payload": {"hook_event_name": "Stop", "summary": "one\n[2Jtwo", "exit_code": 3}})
        );
        let named = agent_event(&json!({"kind": "ai.stop", "tool": path}), &session);
        assert_eq!(named["tool"], Value::Null);
    }

    #[test]
    fn a_program_of_another_host_is_a_name_and_no_process_of_this_one() {
        let shown = foreground(ForegroundProcess {
            pid: std::process::id(),
            name: "\\\\files.invalid\\share\\vim.exe".into(),
            argv0: Some("/usr/bin/vim\u{7}".into()),
            cwd: Some("\\\\files.invalid\\share".into()),
        });
        assert_eq!((shown.name.as_str(), shown.cwd), ("vim.exe", None));
        assert_eq!(shown.argv0.as_deref(), Some("vim"));
        assert_ne!(shown.pid, std::process::id());
        assert_ne!(crate::process::process_is_running(shown.pid), Some(true));
    }

    #[test]
    fn the_last_screen_of_another_host_keeps_its_lines_and_no_control_code() {
        assert_eq!(
            screen("one\n\ttwo\u{1b}[2J \u{1f468}\u{200d}\u{1f33e}\u{9b}\r\n\n"),
            "one\r\n\ttwo[2J \u{1f468}\u{200d}\u{1f33e}".as_bytes()
        );
    }

    #[test]
    fn what_a_host_says_is_one_line_without_a_control_code() {
        assert_eq!(
            line("no\u{1b}]0;owned\u{7}\r\n\u{202e}way"),
            "no]0;owned  way"
        );
        assert_eq!(
            data(json!({"a\u{7}": ["b\u{1b}", 1]})),
            json!({"a": ["b", 1]})
        );
    }
}
