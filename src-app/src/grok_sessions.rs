use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent_sessions::{SessionAgent, SessionMeta, clean_session_label};

const GROK_HOME_ENV: &str = "GROK_HOME";
const CWD_FILE: &str = ".cwd";
const SUMMARY_FILE: &str = "summary.json";
const MAX_WALK_ENTRIES: usize = 10_000;
const MAX_DISCOVERY_BYTES: u64 = 8 * 1024 * 1024;
const SESSION_LABEL_CHARS: usize = 120;

pub(crate) fn read_sessions_for_cwd_with_omitted(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    let Some(grok_home) = grok_home_from(
        std::env::var_os(GROK_HOME_ENV),
        paneflow_agent_config::home_dir(),
    ) else {
        return (Vec::new(), 0);
    };
    read_sessions_within(
        agent,
        &grok_home.join("sessions"),
        cwd,
        MAX_WALK_ENTRIES,
        MAX_DISCOVERY_BYTES,
    )
}

fn grok_home_from(grok_home_env: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match grok_home_env.filter(|value| !value.is_empty()) {
        Some(value) => Some(PathBuf::from(value)),
        None => home.map(|home| home.join(".grok")),
    }
}

fn read_sessions_within(
    agent: SessionAgent,
    sessions_root: &Path,
    cwd: &str,
    max_entries: usize,
    max_bytes: u64,
) -> (Vec<SessionMeta>, usize) {
    let mut walk = Walk {
        entries_left: max_entries,
        bytes_left: max_bytes,
        stopped: false,
        out_of_bytes: false,
        rejected: 0,
    };
    let mut sessions = Vec::new();
    for folder in workspace_folders(sessions_root, cwd, &mut walk) {
        for session_dir in session_dirs(&folder, &mut walk) {
            if walk.out_of_bytes {
                break;
            }
            if let Some(session) = read_session(agent, &session_dir, &folder, &mut walk) {
                sessions.push(session);
            }
        }
    }
    let (sessions, omitted) = crate::agent_sessions::collect_recent_sessions(
        sessions,
        crate::agent_sessions::SIDEBAR_SESSION_RETAINED_PER_SOURCE,
    );
    (sessions, omitted.saturating_add(walk.rejected))
}

struct Walk {
    entries_left: usize,
    bytes_left: u64,
    stopped: bool,
    out_of_bytes: bool,
    rejected: usize,
}

impl Walk {
    fn take_entry(&mut self, root: &Path) -> bool {
        if self.stopped {
            return false;
        }
        if self.entries_left == 0 {
            log::warn!(
                target: "paneflow_app::grok_sessions",
                "stopped the Grok session walk under {} at its entry cap",
                root.display()
            );
            self.stopped = true;
            return false;
        }
        self.entries_left -= 1;
        true
    }

    fn reject(&mut self) {
        self.rejected = self.rejected.saturating_add(1);
    }
}

struct WorkspaceFolder {
    path: PathBuf,
    cwd: String,
}

fn workspace_folders(sessions_root: &Path, cwd: &str, walk: &mut Walk) -> Vec<WorkspaceFolder> {
    let Ok(entries) = fs::read_dir(sessions_root) else {
        return Vec::new();
    };
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        if !walk.take_entry(sessions_root) {
            break;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let Some(folder_cwd) = folder_cwd(&path) else {
            continue;
        };
        if crate::agent_sessions::cwd_matches(&folder_cwd, cwd) {
            folders.push(WorkspaceFolder {
                path,
                cwd: folder_cwd,
            });
        }
    }
    folders
}

fn folder_cwd(folder: &Path) -> Option<String> {
    let name = folder.file_name()?.to_str()?;
    if let Some(decoded) = percent_decode(name)
        && is_absolute_cwd(&decoded)
    {
        return Some(decoded);
    }
    let recorded = fs::read_to_string(folder.join(CWD_FILE)).ok()?;
    let recorded = recorded.trim();
    (!recorded.is_empty()).then(|| recorded.to_string())
}

fn is_absolute_cwd(path: &str) -> bool {
    path.starts_with('/') || path.chars().nth(1) == Some(':')
}

fn percent_decode(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = name.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn session_dirs(folder: &WorkspaceFolder, walk: &mut Walk) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(&folder.path) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        if !walk.take_entry(&folder.path) {
            break;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(entry.path());
        }
    }
    dirs
}

fn read_session(
    agent: SessionAgent,
    session_dir: &Path,
    folder: &WorkspaceFolder,
    walk: &mut Walk,
) -> Option<SessionMeta> {
    let path = session_dir.join(SUMMARY_FILE);
    let bytes = match read_within_budget(&path, walk) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => {
            crate::agent_sessions::log_unreadable_session(&path, &error);
            walk.reject();
            return None;
        }
    };
    let Ok(summary) = serde_json::from_slice::<Value>(&bytes) else {
        log::debug!(
            target: "paneflow_app::grok_sessions",
            "skipped a Grok summary that is not JSON: {}",
            path.display()
        );
        walk.reject();
        return None;
    };
    let session = GrokSummary::from_value(&summary);
    if session.hidden() || session.husk() {
        return None;
    }
    let Some(session_id) = session
        .id
        .filter(|id| crate::agent_resume::accepts_session_id(agent.terminal_agent(), id))
    else {
        walk.reject();
        return None;
    };
    Some(SessionMeta {
        agent,
        session_id: session_id.to_string(),
        timestamp: session
            .last_active_at
            .or(session.updated_at)
            .unwrap_or_default()
            .to_string(),
        cwd: session
            .cwd
            .filter(|cwd| !cwd.trim().is_empty())
            .unwrap_or(&folder.cwd)
            .to_string(),
        summary: clean_session_label(session.display_title(), SESSION_LABEL_CHARS),
    })
}

fn read_within_budget(path: &Path, walk: &mut Walk) -> std::io::Result<Option<Vec<u8>>> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(walk.bytes_left.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let read = bytes.len() as u64;
    if read > walk.bytes_left {
        log::warn!(
            target: "paneflow_app::grok_sessions",
            "stopped the Grok session walk at {}: the summaries passed the byte cap",
            path.display()
        );
        walk.bytes_left = 0;
        walk.stopped = true;
        walk.out_of_bytes = true;
        return Ok(None);
    }
    walk.bytes_left -= read;
    Ok(Some(bytes))
}

struct GrokSummary<'a> {
    id: Option<&'a str>,
    cwd: Option<&'a str>,
    generated_title: Option<&'a str>,
    session_summary: &'a str,
    last_active_at: Option<&'a str>,
    updated_at: Option<&'a str>,
    num_messages: u64,
    session_kind: Option<&'a str>,
    hidden: Option<bool>,
    parent_session_id: Option<&'a str>,
    forked: bool,
}

impl<'a> GrokSummary<'a> {
    fn from_value(value: &'a Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        let info = value.get("info");
        let info_text = |key: &str| info.and_then(|info| info.get(key)).and_then(Value::as_str);
        Self {
            id: info_text("id"),
            cwd: info_text("cwd"),
            generated_title: text("generated_title"),
            session_summary: text("session_summary").unwrap_or_default(),
            last_active_at: text("last_active_at"),
            updated_at: text("updated_at"),
            num_messages: value
                .get("num_messages")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            session_kind: text("session_kind"),
            hidden: value.get("hidden").and_then(Value::as_bool),
            parent_session_id: text("parent_session_id"),
            forked: value
                .get("forked_at")
                .is_some_and(|forked| !forked.is_null()),
        }
    }

    fn display_title(&self) -> &'a str {
        self.generated_title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(self.session_summary)
    }

    fn hidden(&self) -> bool {
        self.hidden.unwrap_or_else(|| {
            self.session_kind
                .is_some_and(|kind| kind.starts_with("subagent"))
        })
    }

    fn husk(&self) -> bool {
        let forked = self.session_kind == Some("fork")
            || self.parent_session_id.is_some_and(|id| !id.is_empty())
            || self.forked;
        !forked && self.num_messages == 0 && self.display_title().trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grok() -> SessionAgent {
        crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Grok)
    }

    #[cfg(windows)]
    const WORKSPACE: &str = r"C:\dev\paneflow";
    #[cfg(not(windows))]
    const WORKSPACE: &str = "/home/dev/paneflow";

    #[cfg(windows)]
    const OTHER_FOLDER: &str = r"C:\dev\other";
    #[cfg(not(windows))]
    const OTHER_FOLDER: &str = "/home/dev/other";

    const ID_A: &str = "01a256a2-dd66-7080-8100-6db67b2217f8";
    const ID_B: &str = "01a256a2-dd66-7080-8100-6db67b2217f9";
    const ID_C: &str = "01a256a2-dd66-7080-8100-6db67b2217fa";

    fn encode(cwd: &str) -> String {
        cwd.bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                    char::from(byte).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect()
    }

    fn summary(id: &str, cwd: &str, extra: Value) -> Value {
        let mut value = json!({
            "info": { "id": id, "cwd": cwd },
            "session_summary": "",
            "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T11:00:00Z",
            "num_messages": 2,
            "num_chat_messages": 2,
            "current_model_id": "grok-build"
        });
        if let (Some(target), Value::Object(extra)) = (value.as_object_mut(), extra) {
            target.extend(extra);
        }
        value
    }

    fn write_summary(folder: &Path, id: &str, content: &str) {
        let dir = folder.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SUMMARY_FILE), content).unwrap();
    }

    fn write_session(sessions_root: &Path, cwd: &str, id: &str, extra: Value) {
        write_summary(
            &sessions_root.join(encode(cwd)),
            id,
            &summary(id, cwd, extra).to_string(),
        );
    }

    fn read(sessions_root: &Path, cwd: &str) -> (Vec<SessionMeta>, usize) {
        read_sessions_within(
            grok(),
            sessions_root,
            cwd,
            MAX_WALK_ENTRIES,
            MAX_DISCOVERY_BYTES,
        )
    }

    fn by_id<'a>(sessions: &'a [SessionMeta], id: &str) -> &'a SessionMeta {
        sessions
            .iter()
            .find(|session| session.session_id == id)
            .unwrap_or_else(|| panic!("{id} is listed in {sessions:?}"))
    }

    fn three_sessions(sessions_root: &Path) {
        write_session(
            sessions_root,
            WORKSPACE,
            ID_A,
            json!({ "generated_title": "Fix the parser", "session_summary": "parser work" }),
        );
        write_session(
            sessions_root,
            WORKSPACE,
            ID_B,
            json!({ "generated_title": "", "session_summary": "parser work" }),
        );
        write_session(sessions_root, WORKSPACE, ID_C, json!({}));
    }

    #[test]
    fn the_workspace_sessions_are_listed_with_their_id_cwd_and_display_title() {
        let dir = tempfile::tempdir().unwrap();
        three_sessions(dir.path());
        let (sessions, omitted) = read(dir.path(), WORKSPACE);
        assert_eq!(omitted, 0);
        assert_eq!(sessions.len(), 3);
        for session in &sessions {
            assert_eq!(session.agent, grok());
            assert_eq!(session.cwd, WORKSPACE);
        }
        assert_eq!(
            by_id(&sessions, ID_A).summary.as_deref(),
            Some("Fix the parser")
        );
        assert_eq!(
            by_id(&sessions, ID_B).summary.as_deref(),
            Some("parser work")
        );
        assert_eq!(by_id(&sessions, ID_C).summary, None);
    }

    #[test]
    fn the_timestamp_is_last_active_at_as_written_else_updated_at() {
        let dir = tempfile::tempdir().unwrap();
        write_session(
            dir.path(),
            WORKSPACE,
            ID_A,
            json!({ "last_active_at": "2026-12-08T17:10:49.498900200Z" }),
        );
        write_session(
            dir.path(),
            WORKSPACE,
            ID_B,
            json!({ "updated_at": "2026-12-07T09:01:02.123456789Z" }),
        );
        let (sessions, _) = read(dir.path(), WORKSPACE);
        assert_eq!(
            by_id(&sessions, ID_A).timestamp,
            "2026-12-08T17:10:49.498900200Z"
        );
        assert_eq!(
            by_id(&sessions, ID_B).timestamp,
            "2026-12-07T09:01:02.123456789Z"
        );
    }

    #[test]
    fn grok_home_is_its_variable_when_set_and_home_dot_grok_otherwise() {
        let home = PathBuf::from("home-folder");
        assert_eq!(
            grok_home_from(None, Some(home.clone())),
            Some(home.join(".grok"))
        );
        assert_eq!(
            grok_home_from(Some(OsString::new()), Some(home.clone())),
            Some(home.join(".grok"))
        );
        assert_eq!(
            grok_home_from(Some(OsString::from("custom-grok")), Some(home)),
            Some(PathBuf::from("custom-grok"))
        );
        assert_eq!(grok_home_from(None, None), None);
    }

    #[test]
    fn a_long_workspace_stored_under_its_hashed_folder_is_found_through_its_cwd_file() {
        let dir = tempfile::tempdir().unwrap();
        let long_workspace = format!("{WORKSPACE}{}", "-nested-folder".repeat(20));
        assert!(encode(&long_workspace).len() > 255);
        let folder = dir.path().join("paneflow-nested-folder-0123456789abcdef");
        write_summary(
            &folder,
            ID_A,
            &summary(ID_A, &long_workspace, json!({ "session_summary": "long" })).to_string(),
        );
        fs::write(folder.join(CWD_FILE), format!("{long_workspace}\n")).unwrap();
        let (sessions, _) = read(dir.path(), &long_workspace);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, ID_A);
    }

    #[cfg(windows)]
    #[test]
    fn a_mixed_case_windows_workspace_with_a_trailing_separator_lists_its_sessions() {
        let dir = tempfile::tempdir().unwrap();
        write_session(
            dir.path(),
            r"C:\dev\paneflow",
            ID_A,
            json!({ "session_summary": "kept" }),
        );
        let (sessions, _) = read(dir.path(), r"c:\DEV\paneflow\");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, ID_A);
    }

    #[test]
    fn hidden_sessions_and_husks_are_skipped_and_forks_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let hidden = "01a256a2-dd66-7080-8100-000000000001";
        let subagent = "01a256a2-dd66-7080-8100-000000000002";
        let husk = "01a256a2-dd66-7080-8100-000000000003";
        let fork = "01a256a2-dd66-7080-8100-000000000004";
        write_session(
            dir.path(),
            WORKSPACE,
            hidden,
            json!({ "hidden": true, "session_summary": "hidden" }),
        );
        write_session(
            dir.path(),
            WORKSPACE,
            subagent,
            json!({ "session_kind": "subagent", "session_summary": "worker" }),
        );
        write_session(
            dir.path(),
            WORKSPACE,
            husk,
            json!({ "num_messages": 0, "num_chat_messages": 3 }),
        );
        write_session(
            dir.path(),
            WORKSPACE,
            fork,
            json!({ "num_messages": 0, "forked_at": "2026-12-01T12:00:00Z" }),
        );
        let (sessions, omitted) = read(dir.path(), WORKSPACE);
        assert_eq!(omitted, 0);
        let ids: Vec<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, [fork]);
        assert_eq!(sessions[0].summary, None);
    }

    #[test]
    fn a_summary_that_is_not_json_leaves_the_valid_sessions_listed() {
        let dir = tempfile::tempdir().unwrap();
        write_session(dir.path(), WORKSPACE, ID_A, json!({}));
        write_session(dir.path(), WORKSPACE, ID_B, json!({}));
        write_summary(&dir.path().join(encode(WORKSPACE)), ID_C, "{ not json");
        let (sessions, omitted) = read(dir.path(), WORKSPACE);
        assert_eq!(sessions.len(), 2);
        assert_eq!(omitted, 1);
    }

    #[test]
    fn a_title_shaped_id_is_skipped_and_counted_with_unparsable_summaries() {
        let dir = tempfile::tempdir().unwrap();
        write_session(dir.path(), WORKSPACE, ID_A, json!({}));
        write_session(
            dir.path(),
            WORKSPACE,
            "my-title",
            json!({ "session_summary": "titled" }),
        );
        write_summary(&dir.path().join(encode(WORKSPACE)), ID_C, "not json");
        let (sessions, omitted) = read(dir.path(), WORKSPACE);
        let ids: Vec<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, [ID_A]);
        assert_eq!(omitted, 2);
    }

    #[test]
    fn sessions_of_another_folder_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        write_session(dir.path(), OTHER_FOLDER, ID_A, json!({}));
        write_session(dir.path(), &format!("{WORKSPACE}-sibling"), ID_B, json!({}));
        let (sessions, omitted) = read(dir.path(), WORKSPACE);
        assert!(sessions.is_empty(), "{sessions:?}");
        assert_eq!(omitted, 0);
        assert_eq!(read(dir.path(), OTHER_FOLDER).0.len(), 1);
    }

    #[test]
    fn discovery_stops_at_its_entry_and_byte_caps() {
        let dir = tempfile::tempdir().unwrap();
        three_sessions(dir.path());
        let (sessions, omitted) = read_sessions_within(grok(), dir.path(), WORKSPACE, 3, u64::MAX);
        assert_eq!(
            sessions.len() + omitted,
            2,
            "one entry is the workspace folder, two are sessions"
        );

        let folder = dir.path().join(encode(WORKSPACE));
        let one_summary = fs::metadata(folder.join(ID_A).join(SUMMARY_FILE))
            .unwrap()
            .len()
            .max(
                fs::metadata(folder.join(ID_B).join(SUMMARY_FILE))
                    .unwrap()
                    .len(),
            )
            .max(
                fs::metadata(folder.join(ID_C).join(SUMMARY_FILE))
                    .unwrap()
                    .len(),
            );
        let (sessions, omitted) =
            read_sessions_within(grok(), dir.path(), WORKSPACE, usize::MAX, one_summary);
        assert_eq!(
            sessions.len() + omitted,
            1,
            "no summary is read once the byte budget is spent"
        );
    }

    #[test]
    fn a_listed_session_opened_from_the_sidebar_types_grok_resume_with_its_id() {
        let dir = tempfile::tempdir().unwrap();
        write_session(
            dir.path(),
            WORKSPACE,
            ID_A,
            json!({ "session_summary": "x" }),
        );
        let (sessions, _) = read(dir.path(), WORKSPACE);
        let config = paneflow_config::schema::PaneFlowConfig::default();
        assert_eq!(
            crate::app::sessions_sidebar::resume_command(
                sessions[0].agent,
                &sessions[0].session_id,
                &config
            ),
            Some(format!("grok --resume {ID_A}"))
        );
    }

    const CHILD_TEST: &str =
        "grok_sessions::tests::the_sidebar_reader_lists_grok_home_sessions_in_a_child_process";
    const CHILD_WORKSPACE_ENV: &str = "PANEFLOW_TEST_GROK_WORKSPACE";

    #[test]
    #[ignore = "run by the_sidebar_reader_never_runs_grok in its own process"]
    fn the_sidebar_reader_lists_grok_home_sessions_in_a_child_process() {
        let workspace = std::env::var(CHILD_WORKSPACE_ENV).unwrap();
        let (sessions, _) =
            crate::agent_sessions::read_sessions_for_cwd_with_omitted(grok(), &workspace, None);
        println!("PANEFLOW_TEST_GROK_SESSIONS {}", sessions.len());
    }

    #[cfg(unix)]
    fn write_fake_grok(bin: &Path, record: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let program = bin.join("grok");
        fs::write(
            &program,
            format!("#!/bin/sh\necho ran >> '{}'\n", record.display()),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(windows)]
    fn write_fake_grok(bin: &Path, record: &Path) {
        fs::write(
            bin.join("grok.cmd"),
            format!("@echo off\r\n>>\"{}\" echo ran\r\n", record.display()),
        )
        .unwrap();
    }

    #[test]
    fn the_sidebar_reader_never_runs_grok() {
        let dir = tempfile::tempdir().unwrap();
        let grok_home = dir.path().join("grok-home");
        let workspace = dir.path().join("workspace");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let workspace = workspace.to_string_lossy().into_owned();
        three_sessions_for(&grok_home.join("sessions"), &workspace);
        let record = dir.path().join("grok-runs.txt");
        write_fake_grok(&bin, &record);

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([CHILD_TEST, "--exact", "--ignored", "--nocapture"])
            .env("PATH", &bin)
            .env(GROK_HOME_ENV, &grok_home)
            .env(CHILD_WORKSPACE_ENV, &workspace)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(!record.exists(), "the fake grok ran");
        assert!(
            stdout.contains("PANEFLOW_TEST_GROK_SESSIONS 3"),
            "the child read the three sessions of GROK_HOME: {stdout}"
        );
    }

    fn three_sessions_for(sessions_root: &Path, workspace: &str) {
        for id in [ID_A, ID_B, ID_C] {
            write_session(sessions_root, workspace, id, json!({}));
        }
    }
}
