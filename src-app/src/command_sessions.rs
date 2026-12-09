use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::agent_sessions::{SessionAgent, SessionMeta, clean_session_label};

const COMMAND_DEADLINE: Duration = Duration::from_secs(15);
const COMMAND_STDOUT_CAP: u64 = 4 * 1024 * 1024;
const STDERR_LOG_CAP: usize = 200;

struct CommandSessionConfig {
    agent: SessionAgent,
    program: &'static str,
    args: &'static [&'static str],
    parse_line: fn(&str, SessionAgent, &str) -> Option<SessionMeta>,
}

pub(crate) fn read_gemini_sessions_for_cwd(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    read_command_sessions(
        CommandSessionConfig {
            agent,
            program: "gemini",
            args: &["--list-sessions"],
            parse_line: parse_gemini_line,
        },
        cwd,
    )
}

pub(crate) fn read_grok_sessions_for_cwd(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    read_command_sessions(
        CommandSessionConfig {
            agent,
            program: "grok",
            args: &["sessions", "list", "--limit", "100"],
            parse_line: parse_session_line,
        },
        cwd,
    )
}

fn read_command_sessions(config: CommandSessionConfig, cwd: &str) -> (Vec<SessionMeta>, usize) {
    if !Path::new(cwd).is_dir() {
        return (Vec::new(), 0);
    }
    let Some(stdout) = run_list_command(
        config.program,
        config.args,
        Some(cwd),
        COMMAND_STDOUT_CAP,
        config.agent.label(),
    ) else {
        return (Vec::new(), 0);
    };
    parse_command_sessions(&stdout, config.agent, cwd, config.parse_line)
}

pub(crate) fn run_list_command(
    program: &str,
    args: &[&str],
    cwd: Option<&str>,
    stdout_cap: u64,
    agent: &str,
) -> Option<Vec<u8>> {
    let output = run_list_output(program, args, cwd, stdout_cap, agent)?;
    if !output.status.success() {
        let stderr = sanitized_stderr(&output.stderr);
        log::warn!(
            "{program} session list exited with {}: {stderr}",
            output.status
        );
        return None;
    }

    Some(output.stdout)
}

fn run_list_output(
    program: &str,
    args: &[&str],
    cwd: Option<&str>,
    stdout_cap: u64,
    agent: &str,
) -> Option<paneflow_process::BoundedOutput> {
    let Some(mut cmd) = list_command(program) else {
        log::info!("{program} binary not found on PATH; {agent} sessions will be empty");
        return None;
    };
    cmd.args(args);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }

    let output = match paneflow_process::run_with_timeout(cmd, COMMAND_DEADLINE, stdout_cap) {
        Ok(out) => out,
        Err(paneflow_process::ProcError::Spawn(err)) if err.kind() == io::ErrorKind::NotFound => {
            log::info!("{program} binary not found on PATH; {agent} sessions will be empty");
            return None;
        }
        Err(paneflow_process::ProcError::Timeout) => {
            log::warn!("{program} session list timed out; {agent} sessions will be empty");
            return None;
        }
        Err(err) => {
            log::warn!("failed to spawn {program} for {agent} sessions: {err}");
            return None;
        }
    };

    Some(output)
}

#[cfg(windows)]
fn list_command(program: &str) -> Option<Command> {
    which::which(program).ok().map(Command::new)
}

#[cfg(not(windows))]
fn list_command(program: &str) -> Option<Command> {
    Some(Command::new(program))
}

fn parse_command_sessions(
    stdout: &[u8],
    agent: SessionAgent,
    cwd: &str,
    parse_line: fn(&str, SessionAgent, &str) -> Option<SessionMeta>,
) -> (Vec<SessionMeta>, usize) {
    let text = String::from_utf8_lossy(stdout);
    let sessions = text.lines().filter_map(|line| parse_line(line, agent, cwd));
    crate::agent_sessions::collect_recent_sessions(
        sessions,
        crate::agent_sessions::SIDEBAR_SESSION_RETAINED_PER_SOURCE,
    )
}

fn parse_gemini_line(line: &str, agent: SessionAgent, cwd: &str) -> Option<SessionMeta> {
    let line = line.trim();
    let bracketed = line.strip_suffix(']')?;
    let open = bracketed.rfind('[')?;
    let session_id = &bracketed[open + 1..];
    if !crate::agent_sessions::is_valid_session_id(session_id) {
        return None;
    }
    let listing = bracketed[..open].trim_end();
    let title = listing
        .rfind(" (")
        .filter(|_| listing.ends_with(')'))
        .map_or(listing, |age| &listing[..age]);
    let title = title
        .split_once(". ")
        .filter(|(index, _)| !index.is_empty() && index.chars().all(|c| c.is_ascii_digit()))
        .map_or(title, |(_, rest)| rest);
    Some(SessionMeta {
        agent,
        session_id: session_id.to_string(),
        timestamp: String::new(),
        cwd: cwd.to_string(),
        summary: clean_session_label(title.trim(), 120),
    })
}

fn parse_session_line(line: &str, agent: SessionAgent, cwd: &str) -> Option<SessionMeta> {
    let line = line.trim();
    if line.is_empty() || is_header_or_separator(line) {
        return None;
    }

    let session_id = extract_session_id(line)?;
    let timestamp = extract_iso8601(line).unwrap_or_default();
    let summary = line_summary(line, &session_id);

    Some(SessionMeta {
        agent,
        session_id,
        timestamp,
        cwd: cwd.to_string(),
        summary,
    })
}

fn is_header_or_separator(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let headerish = lower.contains("session")
        && lower.contains("id")
        && (lower.contains("title") || lower.contains("summary"))
        && extract_session_id(line).is_none();
    headerish
        || line
            .chars()
            .all(|c| matches!(c, '-' | '=' | '+' | '|' | ' '))
}

fn extract_session_id(line: &str) -> Option<String> {
    let tokens: Vec<String> = line
        .split_whitespace()
        .map(clean_token)
        .filter(|token| !token.is_empty())
        .collect();

    extract_labeled_session_id(&tokens).or_else(|| {
        tokens
            .iter()
            .find(|token| is_candidate_session_id(token, false))
            .cloned()
    })
}

fn clean_token(token: &str) -> String {
    token
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ':'
            )
        })
        .to_string()
}

fn extract_labeled_session_id(tokens: &[String]) -> Option<String> {
    for (idx, token) in tokens.iter().enumerate() {
        if let Some((label, value)) = split_labeled_token(token) {
            let label = label.to_ascii_lowercase();
            if is_id_label(&label) && is_candidate_session_id(value, true) {
                return Some(value.to_string());
            }
        }

        let lower = token.to_ascii_lowercase();
        let candidate_index = if lower == "session" {
            tokens
                .get(idx + 1)
                .is_some_and(|next| next.eq_ignore_ascii_case("id"))
                .then_some(idx + 2)
        } else if is_id_label(&lower) {
            Some(idx + 1)
        } else {
            None
        };
        if let Some(candidate_index) = candidate_index
            && let Some(candidate) = tokens.get(candidate_index)
            && is_candidate_session_id(candidate, true)
        {
            return Some(candidate.clone());
        }
    }
    None
}

fn split_labeled_token(token: &str) -> Option<(&str, &str)> {
    token
        .split_once('=')
        .or_else(|| token.split_once(':'))
        .filter(|(_, value)| !value.is_empty())
}

fn is_id_label(label: &str) -> bool {
    matches!(label, "id" | "session_id" | "sessionid")
}

fn is_candidate_session_id(token: &str, explicit_id_label: bool) -> bool {
    if token.is_empty() || !crate::agent_sessions::is_valid_session_id(token) {
        return false;
    }
    if token.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if looks_like_iso_date(token) {
        return false;
    }
    if explicit_id_label && token.len() >= 3 {
        let lower = token.to_ascii_lowercase();
        if matches!(lower.as_str(), "title" | "summary" | "created" | "updated") {
            return false;
        }
        return true;
    }
    token.starts_with("ses_")
        || token.starts_with("sess_")
        || token.starts_with("T-")
        || (token.len() >= 8 && (token.contains('-') || token.contains('_')))
}

fn looks_like_iso_date(token: &str) -> bool {
    let bytes = token.as_bytes();
    token.len() >= 10
        && bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && bytes
            .iter()
            .take(10)
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

fn extract_iso8601(line: &str) -> Option<String> {
    line.split_whitespace()
        .map(|token| token.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']')))
        .find(|token| looks_like_iso_date(token))
        .map(|token| {
            if token.contains('T') {
                token.trim_end_matches('Z').to_string() + "Z"
            } else {
                format!("{}T00:00:00Z", &token[..10])
            }
        })
}

fn line_summary(line: &str, session_id: &str) -> Option<String> {
    let without_id = line.replace(session_id, " ");
    let mut summary = without_id.trim();
    summary = trim_leading_id_label(summary);
    summary = trim_leading_table_metadata(summary);
    summary = summary.trim_start_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, '.' | ')' | '#' | '[' | ']' | '-' | '|' | ' ')
    });
    summary = trim_leading_id_label(summary);
    summary = summary.trim_matches(|c: char| matches!(c, '|' | '-' | ' '));
    if summary.is_empty()
        || summary.eq_ignore_ascii_case("session id")
        || summary.eq_ignore_ascii_case("(no summary)")
    {
        None
    } else {
        clean_session_label(summary, 120)
    }
}

fn trim_leading_id_label(summary: &str) -> &str {
    let trimmed = summary.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "session id:",
        "session_id:",
        "session_id=",
        "sessionid:",
        "sessionid=",
        "id:",
        "id=",
    ] {
        if lower.starts_with(prefix) {
            return trimmed[prefix.len()..].trim_start();
        }
    }
    trimmed
}

fn trim_leading_table_metadata(mut summary: &str) -> &str {
    loop {
        let trimmed = summary.trim_start();
        let Some((first_token, rest)) = trimmed.split_once(char::is_whitespace) else {
            return trimmed;
        };
        if looks_like_iso_date(first_token) {
            summary = rest;
            continue;
        }
        if matches!(
            first_token,
            "local" | "remote" | "archived" | "running" | "done"
        ) {
            summary = rest;
            continue;
        }
        return trimmed;
    }
}

const FX_PROGRAM: &str = "fx";
const FX_LIST_ARGS: &[&str] = &["sessions", "--json", "--limit", "100"];
const FX_LIST_KIND: &str = "sessions";
const FX_UNTITLED_SESSION: &str = "Untitled session";
const SESSION_LABEL_CHARS: usize = 120;

pub(crate) fn read_fx_sessions_for_cwd(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    read_fx_sessions_with(FX_PROGRAM, agent, cwd)
}

fn read_fx_sessions_with(
    program: &str,
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    if !Path::new(cwd).is_dir() {
        return (Vec::new(), 0);
    }
    let Some(output) = run_list_output(
        program,
        FX_LIST_ARGS,
        Some(cwd),
        COMMAND_STDOUT_CAP,
        agent.label(),
    ) else {
        return (Vec::new(), 0);
    };
    if !output.status.success() {
        let reason =
            fx_failure_text(&output.stdout).unwrap_or_else(|| sanitized_stderr(&output.stderr));
        log::warn!(
            "{program} session list exited with {}: {reason}",
            output.status
        );
        return (Vec::new(), 0);
    }
    parse_fx_sessions(&output.stdout, agent, cwd)
}

fn fx_listing(stdout: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice::<serde_json::Value>(stdout)
        .ok()
        .filter(|listing| {
            listing.get("kind").and_then(serde_json::Value::as_str) == Some(FX_LIST_KIND)
        })
}

fn fx_failure_text(stdout: &[u8]) -> Option<String> {
    let listing = fx_listing(stdout)?;
    let error = listing.get("error").and_then(serde_json::Value::as_str)?;
    let text = match listing.get("code").and_then(serde_json::Value::as_str) {
        Some(code) => format!("{error} ({code})"),
        None => error.to_string(),
    };
    Some(sanitized_stderr(text.as_bytes()))
}

fn parse_fx_sessions(stdout: &[u8], agent: SessionAgent, cwd: &str) -> (Vec<SessionMeta>, usize) {
    let Some(listing) = fx_listing(stdout) else {
        log::warn!("fx session list is not fx's sessions JSON; fx sessions will be empty");
        return (Vec::new(), 0);
    };
    let Some(entries) = listing
        .get("sessions")
        .and_then(serde_json::Value::as_array)
    else {
        log::warn!("fx session list has no sessions array; fx sessions will be empty");
        return (Vec::new(), 0);
    };
    let mut rejected = 0usize;
    let sessions: Vec<SessionMeta> = entries
        .iter()
        .filter_map(|entry| {
            let session = fx_session(entry, agent, cwd);
            if session.is_none() {
                rejected = rejected.saturating_add(1);
            }
            session
        })
        .collect();
    let (sessions, omitted) = crate::agent_sessions::collect_recent_sessions(
        sessions,
        crate::agent_sessions::SIDEBAR_SESSION_RETAINED_PER_SOURCE,
    );
    (sessions, omitted.saturating_add(rejected))
}

fn fx_session(entry: &serde_json::Value, agent: SessionAgent, cwd: &str) -> Option<SessionMeta> {
    let text = |key: &str| entry.get(key).and_then(serde_json::Value::as_str);
    let session_id = text("id")?;
    if !crate::agent_resume::accepts_session_id(agent.terminal_agent(), session_id) {
        return None;
    }
    let timestamp = entry
        .get("updated_at_ms")
        .and_then(serde_json::Value::as_u64)
        .map(crate::agent_sessions::unix_millis_to_iso8601)
        .unwrap_or_default();
    let workspace_root = text("workspace_root")
        .filter(|root| !root.trim().is_empty())
        .unwrap_or(cwd);
    let summary = text("title")
        .filter(|title| *title != FX_UNTITLED_SESSION)
        .and_then(|title| clean_session_label(title, SESSION_LABEL_CHARS))
        .or_else(|| {
            text("preview").and_then(|preview| clean_session_label(preview, SESSION_LABEL_CHARS))
        });
    Some(SessionMeta {
        agent,
        session_id: session_id.to_string(),
        timestamp,
        cwd: workspace_root.to_string(),
        summary,
    })
}

fn sanitized_stderr(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .chars()
        .take(STDERR_LOG_CAP)
        .map(|c| if c.is_control() && c != '\n' { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_command_sessions_extracts_uuid_from_a_listed_line() {
        let out = b"550e8400-e29b-41d4-a716-446655440000 2026-06-29T09:10:11Z Refactor auth flow\n";
        let (sessions, omitted) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
            "/repo",
            parse_session_line,
        );
        assert_eq!(omitted, 0);
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].session_id,
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(
            sessions[0].agent,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok)
        );
    }

    #[test]
    fn parse_gemini_sessions_returns_only_the_trailing_bracketed_ids() {
        let out = b"\nAvailable sessions for this project (3):\n  1. Fix the flaky auth test (2 days ago) [5f0c2a7e-1b3d-4e8a-9c21-7d4b6e0f9a13]\n  2. [draft] Refactor the parser (3 hours ago) [a8e1d9b2-6c4f-4f1a-8b7e-2d9c0e5f4a61]\n  3. Update docs (Just now, current) [0d7e3f4a-9b2c-4a6e-b1d8-5f3c2e1a7b90]\n";
        let (sessions, omitted) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Gemini),
            "/repo",
            parse_gemini_line,
        );
        assert_eq!(omitted, 0);
        let ids: Vec<&str> = sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "5f0c2a7e-1b3d-4e8a-9c21-7d4b6e0f9a13",
                "a8e1d9b2-6c4f-4f1a-8b7e-2d9c0e5f4a61",
                "0d7e3f4a-9b2c-4a6e-b1d8-5f3c2e1a7b90",
            ]
        );
        assert_eq!(
            sessions[0].summary.as_deref(),
            Some("Fix the flaky auth test")
        );
        assert_eq!(
            sessions[1].summary.as_deref(),
            Some("[draft] Refactor the parser")
        );
    }

    #[test]
    fn parse_gemini_sessions_skips_lines_without_a_bracketed_id() {
        let out = b"No previous sessions found for this project.\n  1. Untitled (2 days ago)\n  2. Bad id (1 day ago) [--resume]\n";
        let (sessions, _) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Gemini),
            "/repo",
            parse_gemini_line,
        );
        assert!(sessions.is_empty(), "got {sessions:?}");
    }

    #[test]
    fn parse_command_sessions_accepts_short_explicit_session_id() {
        let out = b"Session ID: abc123\n";
        let (sessions, _) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
            "/repo",
            parse_session_line,
        );
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "abc123");
        assert_eq!(sessions[0].summary, None);
    }

    #[test]
    fn parse_command_sessions_does_not_pick_long_summary_word_as_id() {
        let out =
            b"550e8400-e29b-41d4-a716-446655440000 2026-06-29T09:10:11Z Refactor authentication\n";
        let (sessions, omitted) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
            "/repo",
            parse_session_line,
        );
        assert_eq!(omitted, 0);
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].session_id,
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(
            sessions[0].summary.as_deref(),
            Some("Refactor authentication")
        );
    }

    #[test]
    fn parse_command_sessions_accepts_labeled_token_id() {
        let out = b"id=abc123 label from command\n";
        let (sessions, _) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
            "/repo",
            parse_session_line,
        );
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "abc123");
        assert_eq!(sessions[0].summary.as_deref(), Some("label from command"));
    }

    #[test]
    fn line_summary_collapses_whitespace_and_controls() {
        let summary = line_summary(
            "ses_current_123456   first\n\tsecond\u{1b}   third",
            "ses_current_123456",
        );
        assert_eq!(summary.as_deref(), Some("first second third"));
    }

    #[test]
    fn parse_grok_sessions_table_output() {
        let out = br#"
(no label)
SESSION ID                            CREATED     UPDATED     STATUS      SUMMARY
019f1501-50e7-76d0-bb9e-4a72ede6b35d  2026-06-29  2026-06-29  local  List Sessions Command in Software Codebase
019f1501-69f1-7800-bc1e-cb269e1d985b  2026-06-29  2026-06-29  local  (no summary)
"#;
        let (sessions, omitted) = parse_command_sessions(
            out,
            crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok),
            "/repo",
            parse_session_line,
        );
        assert_eq!(omitted, 0);
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            sessions[0].session_id,
            "019f1501-50e7-76d0-bb9e-4a72ede6b35d"
        );
        assert_eq!(sessions[0].timestamp, "2026-06-29T00:00:00Z");
        assert_eq!(
            sessions[0].summary.as_deref(),
            Some("List Sessions Command in Software Codebase")
        );
        assert_eq!(sessions[1].summary, None);
    }

    fn fx() -> SessionAgent {
        crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Fx)
    }

    const FX_TWO_SESSIONS: &str = r#"{"kind":"sessions","count":2,"sessions":[{"id":"Ab3dEf6hIj9k","title":"Port the parser","preview":"port the parser to zig","workspace_root":"/work/repo","origin_workspace_root":"/work/repo","created_at_ms":1765000000000,"updated_at_ms":1765200000000,"history_len":4,"conversation_language":"en"},{"id":"a-b_c1234567","title":"Untitled session","preview":"fix the flaky test","workspace_root":"/work/repo/sub","origin_workspace_root":"/work/repo","created_at_ms":1765000000000,"updated_at_ms":1765100000000,"history_len":2,"conversation_language":"en"}]}"#;

    #[test]
    fn fx_sessions_map_their_id_time_root_and_title() {
        let (sessions, omitted) = parse_fx_sessions(FX_TWO_SESSIONS.as_bytes(), fx(), "/work");
        assert_eq!(omitted, 0);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "Ab3dEf6hIj9k");
        assert_eq!(
            sessions[0].timestamp,
            crate::agent_sessions::unix_millis_to_iso8601(1_765_200_000_000)
        );
        assert_eq!(sessions[0].cwd, "/work/repo");
        assert_eq!(sessions[0].summary.as_deref(), Some("Port the parser"));
        assert_eq!(sessions[0].agent, fx());
        assert_eq!(sessions[1].session_id, "a-b_c1234567");
        assert_eq!(
            sessions[1].timestamp,
            crate::agent_sessions::unix_millis_to_iso8601(1_765_100_000_000)
        );
        assert_eq!(sessions[1].cwd, "/work/repo/sub");
    }

    #[test]
    fn an_untitled_fx_session_is_summarized_by_its_preview() {
        let (sessions, _) = parse_fx_sessions(FX_TWO_SESSIONS.as_bytes(), fx(), "/work");
        assert_eq!(sessions[1].summary.as_deref(), Some("fix the flaky test"));
    }

    #[test]
    fn an_fx_session_without_a_root_takes_the_workspace_folder() {
        let out = br#"{"kind":"sessions","count":1,"sessions":[{"id":"Ab3dEf6hIj9k","title":"x","updated_at_ms":1}]}"#;
        let (sessions, _) = parse_fx_sessions(out, fx(), "/work");
        assert_eq!(sessions[0].cwd, "/work");
    }

    #[test]
    fn an_fx_id_that_fx_rejects_is_skipped_and_counted_as_omitted() {
        let out = br#"{"kind":"sessions","count":3,"sessions":[{"id":"-bcdefghijkl","title":"dash first"},{"id":"short","title":"too short"},{"id":"Ab3dEf6hIj9k","title":"kept"}]}"#;
        let (sessions, omitted) = parse_fx_sessions(out, fx(), "/work");
        assert_eq!(omitted, 2);
        let ids: Vec<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["Ab3dEf6hIj9k"]);
    }

    #[test]
    fn fx_output_that_is_not_its_sessions_json_lists_nothing() {
        for out in [
            &b"not json"[..],
            b"{\"kind\":\"live_sessions\",\"sessions\":[]}",
            b"",
        ] {
            let (sessions, omitted) = parse_fx_sessions(out, fx(), "/work");
            assert!(sessions.is_empty());
            assert_eq!(omitted, 0);
        }
    }

    #[test]
    fn an_fx_failure_reads_its_error_text() {
        let out = br#"{"kind":"sessions","error":"the session store is locked","code":"SessionStoreBusy"}"#;
        assert_eq!(
            fx_failure_text(out).as_deref(),
            Some("the session store is locked (SessionStoreBusy)")
        );
        assert_eq!(fx_failure_text(b"Segmentation fault"), None);
    }

    struct FakeFx {
        _dir: tempfile::TempDir,
        program: std::path::PathBuf,
        args: std::path::PathBuf,
        cwd: std::path::PathBuf,
        workspace: std::path::PathBuf,
    }

    fn fake_fx(stdout: &str, exit_code: u8) -> FakeFx {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        let output = dir.path().join("out.json");
        std::fs::write(&output, stdout).expect("fake output");
        let args = dir.path().join("args.txt");
        let cwd = dir.path().join("cwd.txt");
        let program = write_fake_fx(dir.path(), &output, &args, &cwd, exit_code);
        FakeFx {
            _dir: dir,
            program,
            args,
            cwd,
            workspace,
        }
    }

    #[cfg(unix)]
    fn write_fake_fx(
        dir: &std::path::Path,
        output: &std::path::Path,
        args: &std::path::Path,
        cwd: &std::path::Path,
        exit_code: u8,
    ) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("fx");
        let script = format!(
            "#!/bin/sh\nprintf '%s' \"$*\" > '{}'\npwd -P > '{}'\ncat '{}'\nexit {exit_code}\n",
            args.display(),
            cwd.display(),
            output.display()
        );
        std::fs::write(&program, script).expect("fake fx");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("executable fake fx");
        program
    }

    #[cfg(windows)]
    fn write_fake_fx(
        dir: &std::path::Path,
        output: &std::path::Path,
        args: &std::path::Path,
        cwd: &std::path::Path,
        exit_code: u8,
    ) -> std::path::PathBuf {
        let program = dir.join("fx.cmd");
        let script = format!(
            "@echo off\r\n>\"{}\" echo %*\r\n>\"{}\" cd\r\ntype \"{}\"\r\nexit /b {exit_code}\r\n",
            args.display(),
            cwd.display(),
            output.display()
        );
        std::fs::write(&program, script).expect("fake fx");
        program
    }

    fn same_folder(recorded: &std::path::Path, expected: &std::path::Path) -> bool {
        let recorded = std::fs::read_to_string(recorded).expect("recorded folder");
        let recorded = std::path::PathBuf::from(recorded.trim());
        std::fs::canonicalize(&recorded).expect("recorded folder exists")
            == std::fs::canonicalize(expected).expect("workspace exists")
    }

    #[test]
    fn the_fx_reader_runs_fx_sessions_json_in_the_workspace_folder() {
        let fake = fake_fx(FX_TWO_SESSIONS, 0);
        let program = fake.program.to_string_lossy().into_owned();
        let workspace = fake.workspace.to_string_lossy().into_owned();
        let (sessions, omitted) = read_fx_sessions_with(&program, fx(), &workspace);
        assert_eq!(omitted, 0);
        let ids: Vec<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["Ab3dEf6hIj9k", "a-b_c1234567"]);
        let args = std::fs::read_to_string(&fake.args).expect("recorded arguments");
        assert_eq!(args.trim(), "sessions --json --limit 100");
        assert!(same_folder(&fake.cwd, &fake.workspace));
    }

    #[test]
    fn an_fx_failure_lists_no_session() {
        let fake = fake_fx(
            r#"{"kind":"sessions","error":"the session store is locked","code":"SessionStoreBusy"}"#,
            1,
        );
        let program = fake.program.to_string_lossy().into_owned();
        let workspace = fake.workspace.to_string_lossy().into_owned();
        let (sessions, omitted) = read_fx_sessions_with(&program, fx(), &workspace);
        assert!(sessions.is_empty());
        assert_eq!(omitted, 0);
        assert!(fake.args.exists(), "the fake fx ran");
    }

    #[test]
    fn fx_output_that_is_not_json_lists_no_session() {
        let fake = fake_fx("fx: something went wrong\n", 0);
        let program = fake.program.to_string_lossy().into_owned();
        let workspace = fake.workspace.to_string_lossy().into_owned();
        let (sessions, _) = read_fx_sessions_with(&program, fx(), &workspace);
        assert!(sessions.is_empty());
        assert!(fake.args.exists(), "the fake fx ran");
    }

    #[test]
    fn a_missing_fx_lists_no_session() {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().to_string_lossy().into_owned();
        let (sessions, omitted) =
            read_fx_sessions_with("paneflow-no-such-fx-program", fx(), &workspace);
        assert!(sessions.is_empty());
        assert_eq!(omitted, 0);
    }
}
