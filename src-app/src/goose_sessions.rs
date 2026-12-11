use serde_json::Value;

use crate::agent_sessions::{SessionAgent, SessionMeta, clean_session_label};

const GOOSE_STDOUT_CAP: u64 = 32 * 1024 * 1024;
const USER_SESSION_TYPE: &str = "user";
const SESSION_LABEL_CHARS: usize = 80;
const LOG_TARGET: &str = "paneflow_app::goose_sessions";

pub(crate) fn read_sessions_for_cwd_with_omitted(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    read_sessions_with_program(agent, "goose", cwd)
}

fn read_sessions_with_program(
    agent: SessionAgent,
    program: &str,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    let Some(stdout) = crate::command_sessions::run_list_command(
        program,
        &["session", "list", "--format", "json"],
        None,
        GOOSE_STDOUT_CAP,
        agent.label(),
    ) else {
        return (Vec::new(), 0);
    };
    parse_sessions(agent, &stdout, cwd)
}

fn parse_sessions(agent: SessionAgent, stdout: &[u8], cwd: &str) -> (Vec<SessionMeta>, usize) {
    let records = match serde_json::from_slice::<Value>(stdout) {
        Ok(Value::Array(records)) => records,
        Ok(_) => {
            log::warn!(
                target: LOG_TARGET,
                "goose session list printed JSON that is not an array; goose sessions will be empty"
            );
            return (Vec::new(), 0);
        }
        Err(error) => {
            log::warn!(
                target: LOG_TARGET,
                "goose session list printed invalid JSON ({error}); goose sessions will be empty"
            );
            return (Vec::new(), 0);
        }
    };
    let sessions = records
        .iter()
        .filter_map(|record| record_to_session(agent, record, cwd));
    crate::agent_sessions::collect_recent_sessions(
        sessions,
        crate::agent_sessions::SIDEBAR_SESSION_RETAINED_PER_SOURCE,
    )
}

fn record_to_session(agent: SessionAgent, record: &Value, cwd: &str) -> Option<SessionMeta> {
    if text_field(record, "session_type") != Some(USER_SESSION_TYPE) {
        return None;
    }
    if record
        .get("archived_at")
        .is_some_and(|value| !value.is_null())
    {
        return None;
    }
    let record_cwd = text_field(record, "working_dir")?;
    if !crate::agent_sessions::cwd_matches(record_cwd, cwd) {
        return None;
    }
    let session_id = text_field(record, "id")?;
    if !crate::agent_resume::accepts_session_id(agent.terminal_agent(), session_id) {
        log::warn!(
            target: LOG_TARGET,
            "skipped the goose session {session_id:?}: its id is outside goose's session_id_pattern"
        );
        return None;
    }
    let timestamp = text_field(record, "last_message_at")
        .or_else(|| text_field(record, "updated_at"))
        .unwrap_or_default()
        .to_string();
    let summary =
        text_field(record, "name").and_then(|name| clean_session_label(name, SESSION_LABEL_CHARS));
    Some(SessionMeta {
        agent,
        session_id: session_id.to_string(),
        timestamp,
        cwd: record_cwd.to_string(),
        summary,
    })
}

fn text_field<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/goose-session-list.json");

    fn goose() -> SessionAgent {
        crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Goose)
    }

    fn ids(sessions: &[SessionMeta]) -> Vec<&str> {
        sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect()
    }

    #[test]
    fn the_listing_keeps_the_user_sessions_of_the_workspace_folder_with_their_names() {
        let (sessions, omitted) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work/demo");
        assert_eq!(omitted, 0);
        assert_eq!(ids(&sessions), ["20261203_2", "20261202_1", "20261201_1"]);
        let parser = &sessions[2];
        assert_eq!(parser.agent, goose());
        assert_eq!(parser.cwd, "/work/demo");
        assert_eq!(parser.summary.as_deref(), Some("Fix the parser"));
        assert_eq!(parser.timestamp, "2026-12-01T10:00:05Z");
    }

    #[test]
    fn sessions_are_ordered_by_their_last_message_and_else_their_last_update() {
        let (sessions, _) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work/demo");
        let stamps = sessions
            .iter()
            .map(|session| (session.session_id.as_str(), session.timestamp.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            stamps,
            [
                ("20261203_2", "2026-12-03T08:00:00Z"),
                ("20261202_1", "2026-12-02T09:00:00Z"),
                ("20261201_1", "2026-12-01T10:00:05Z"),
            ]
        );
    }

    #[test]
    fn scheduled_archived_subfolder_and_foreign_sessions_are_left_out() {
        let (sessions, _) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work/demo");
        for left_out in ["20261204_1", "20261205_1", "20261204_2", "20261204_3"] {
            assert!(!ids(&sessions).contains(&left_out), "{left_out}");
        }
        let (subfolder, _) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work/demo/sub");
        assert_eq!(ids(&subfolder), ["20261204_2"]);
        let (parent, _) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work");
        assert!(parent.is_empty());
    }

    #[test]
    fn an_id_outside_the_session_pattern_is_skipped() {
        let (sessions, _) = parse_sessions(goose(), FIXTURE.as_bytes(), "/work/demo");
        assert!(!ids(&sessions).contains(&"my-session"));
        let payload = br#"[
            {"id":"--resume","working_dir":"/p","name":"flag","session_type":"user","updated_at":"2026-12-02T00:00:00Z"},
            {"id":"20261201_1; rm -rf ~","working_dir":"/p","name":"shell","session_type":"user","updated_at":"2026-12-02T00:00:00Z"},
            {"id":"20261201_7","working_dir":"/p","name":"kept","session_type":"user","updated_at":"2026-12-01T00:00:00Z"}
        ]"#;
        let (sessions, _) = parse_sessions(goose(), payload, "/p");
        assert_eq!(ids(&sessions), ["20261201_7"]);
    }

    #[test]
    fn output_that_is_not_a_json_array_lists_nothing() {
        for stdout in [
            &b""[..],
            b"No sessions found\n",
            b"{\"id\":\"20261201_1\"}",
            b"[{\"id\":",
        ] {
            let (sessions, omitted) = parse_sessions(goose(), stdout, "/work/demo");
            assert!(sessions.is_empty(), "{:?}", String::from_utf8_lossy(stdout));
            assert_eq!(omitted, 0);
        }
    }

    #[test]
    fn a_missing_goose_lists_nothing() {
        let (sessions, omitted) =
            read_sessions_with_program(goose(), "goose-does-not-exist-zzz-4b1e7d", "/work/demo");
        assert!(sessions.is_empty());
        assert_eq!(omitted, 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_folder_that_differs_only_by_case_or_separators_is_listed() {
        let payload = br#"[
            {"id":"20261211_5","working_dir":"C:\\Users\\Someone\\Work\\Demo","name":"windows","session_type":"user","updated_at":"2026-12-11T15:08:22Z"}
        ]"#;
        let (sessions, _) = parse_sessions(goose(), payload, "c:/users/someone/work/demo/");
        assert_eq!(ids(&sessions), ["20261211_5"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_reader_runs_goose_session_list_and_parses_its_json() {
        use std::os::unix::fs::PermissionsExt;

        let bin = tempfile::tempdir().unwrap();
        let program = bin.path().join("goose");
        let fixture = bin.path().join("list.json");
        std::fs::write(&fixture, FIXTURE).unwrap();
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\n[ \"$*\" = \"session list --format json\" ] || exit 3\ncat '{}'\n",
                fixture.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (sessions, _) =
            read_sessions_with_program(goose(), program.to_str().unwrap(), "/work/demo");
        assert_eq!(ids(&sessions), ["20261203_2", "20261202_1", "20261201_1"]);
    }
}
