use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent_sessions::{SessionAgent, SessionMeta, clean_session_label};

const VIBE_HOME_ENV: &str = "VIBE_HOME";
const CONFIG_FILE: &str = "config.toml";
const UNIFIED_DIR: &str = "unified";
const CURRENT_FILE: &str = "CURRENT";
const META_FILE: &str = "meta.json";
const LISTING_SUMMARY_FILE: &str = "listing-summary.json";
const SUBAGENT_KIND: &str = "subagent";
pub(crate) const MAX_WALK_ENTRIES: usize = 10_000;
const MAX_SESSION_FILE_BYTES: u64 = 1024 * 1024;
const SESSION_LABEL_CHARS: usize = 120;

pub(crate) fn read_sessions_for_cwd_with_omitted(
    agent: SessionAgent,
    cwd: &str,
) -> (Vec<SessionMeta>, usize) {
    read_sessions_under(
        agent,
        std::env::var_os(VIBE_HOME_ENV),
        paneflow_agent_config::home_dir(),
        cwd,
        MAX_WALK_ENTRIES,
    )
}

pub(crate) fn read_sessions_under(
    agent: SessionAgent,
    vibe_home_env: Option<OsString>,
    home: Option<PathBuf>,
    cwd: &str,
    max_entries: usize,
) -> (Vec<SessionMeta>, usize) {
    let Some(vibe_home) = vibe_home_from(vibe_home_env, home.clone()) else {
        return (Vec::new(), 0);
    };
    let store = unified_store(&vibe_home, home.as_deref(), cwd);
    let listing = read_store(agent, &store, cwd, max_entries);
    let (sessions, omitted) = crate::agent_sessions::collect_recent_sessions(
        listing.sessions,
        crate::agent_sessions::SIDEBAR_SESSION_RETAINED_PER_SOURCE,
    );
    (sessions, omitted.saturating_add(listing.rejected))
}

fn vibe_home_from(vibe_home_env: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match vibe_home_env.filter(|value| !value.is_empty()) {
        Some(value) => Some(expand_home(Path::new(&value), home.as_deref())),
        None => home.map(|home| home.join(".vibe")),
    }
}

fn expand_home(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    let mut components = path.components();
    match components.next() {
        Some(std::path::Component::Normal(first)) if first == "~" => {
            home.join(components.as_path())
        }
        _ => path.to_path_buf(),
    }
}

fn unified_store(vibe_home: &Path, home: Option<&Path>, cwd: &str) -> PathBuf {
    configured_save_dir(vibe_home, home, cwd)
        .unwrap_or_else(|| vibe_home.join("logs").join("session"))
        .join(UNIFIED_DIR)
}

fn configured_save_dir(vibe_home: &Path, home: Option<&Path>, cwd: &str) -> Option<PathBuf> {
    let path = vibe_home.join(CONFIG_FILE);
    let bytes = match read_capped(&path) {
        Ok(Capped::Read(bytes)) => bytes,
        Ok(Capped::TooLarge) => {
            log::warn!(
                target: "paneflow_app::vibe_sessions",
                "ignored the Mistral Vibe config {}: it passes {MAX_SESSION_FILE_BYTES} bytes",
                path.display()
            );
            return None;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            crate::agent_sessions::log_unreadable_session(&path, &error);
            return None;
        }
    };
    let config = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok());
    let Some(config) = config else {
        log::warn!(
            target: "paneflow_app::vibe_sessions",
            "ignored the Mistral Vibe config {}: it is not TOML",
            path.display()
        );
        return None;
    };
    let save_dir = config
        .get("session_logging")
        .and_then(|section| section.get("save_dir"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|save_dir| !save_dir.is_empty())?;
    let expanded = expand_home(Path::new(save_dir), home);
    Some(if expanded.is_absolute() {
        expanded
    } else {
        Path::new(cwd).join(expanded)
    })
}

struct Listing {
    sessions: Vec<SessionMeta>,
    rejected: usize,
    stopped: bool,
}

fn read_store(agent: SessionAgent, store: &Path, cwd: &str, max_entries: usize) -> Listing {
    let mut listing = Listing {
        sessions: Vec::new(),
        rejected: 0,
        stopped: false,
    };
    let Ok(entries) = fs::read_dir(store) else {
        return listing;
    };
    let mut entries_left = max_entries;
    for entry in entries.flatten() {
        if entries_left == 0 {
            log::warn!(
                target: "paneflow_app::vibe_sessions",
                "stopped the Mistral Vibe session walk under {} at its entry cap",
                store.display()
            );
            listing.stopped = true;
            break;
        }
        entries_left -= 1;
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        match read_session(agent, &entry.path(), cwd) {
            Outcome::Listed(session) => listing.sessions.push(*session),
            Outcome::Elsewhere => {}
            Outcome::Skipped(reason) => {
                log::warn!(
                    target: "paneflow_app::vibe_sessions",
                    "skipped the Mistral Vibe session {}: {reason}",
                    entry.path().display()
                );
                listing.rejected = listing.rejected.saturating_add(1);
            }
        }
    }
    listing
}

enum Outcome {
    Listed(Box<SessionMeta>),
    Elsewhere,
    Skipped(String),
}

fn read_session(agent: SessionAgent, session_dir: &Path, cwd: &str) -> Outcome {
    if !session_dir.join(CURRENT_FILE).is_file() {
        return Outcome::Skipped(format!("it has no {CURRENT_FILE} file"));
    }
    let meta_path = session_dir.join(META_FILE);
    let bytes = match read_capped(&meta_path) {
        Ok(Capped::Read(bytes)) => bytes,
        Ok(Capped::TooLarge) => {
            return Outcome::Skipped(format!(
                "its {META_FILE} passes {MAX_SESSION_FILE_BYTES} bytes"
            ));
        }
        Err(error) => return Outcome::Skipped(format!("its {META_FILE} is unreadable: {error}")),
    };
    let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
        return Outcome::Skipped(format!("its {META_FILE} is not JSON"));
    };
    let Some(session_id) = text(meta.get("session_id")) else {
        return Outcome::Skipped(format!("its {META_FILE} has no string session_id"));
    };
    let Some(working_directory) = text(
        meta.get("environment")
            .and_then(|environment| environment.get("working_directory")),
    ) else {
        return Outcome::Skipped(format!(
            "its {META_FILE} has no string environment.working_directory"
        ));
    };
    if !crate::agent_resume::accepts_session_id(agent.terminal_agent(), session_id) {
        return Outcome::Skipped(format!(
            "its session id {session_id:?} does not match the descriptor's pattern"
        ));
    }
    let origin_directory = text(meta.get("origin_directory"));
    let in_workspace = crate::agent_sessions::cwd_matches(working_directory, cwd)
        || origin_directory.is_some_and(|origin| crate::agent_sessions::cwd_matches(origin, cwd));
    let archived = meta
        .get("archived_at")
        .is_some_and(|stamp| !stamp.is_null());
    if !in_workspace || archived || is_subagent(session_dir) {
        return Outcome::Elsewhere;
    }
    let timestamp = ["bumped_at", "end_time", "start_time"]
        .into_iter()
        .find_map(|key| text(meta.get(key)).filter(|stamp| !stamp.trim().is_empty()))
        .unwrap_or_default();
    Outcome::Listed(Box::new(SessionMeta {
        agent,
        session_id: session_id.to_string(),
        timestamp: timestamp.to_string(),
        cwd: working_directory.to_string(),
        summary: text(meta.get("title"))
            .and_then(|title| clean_session_label(title, SESSION_LABEL_CHARS)),
    }))
}

fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

fn is_subagent(session_dir: &Path) -> bool {
    let Ok(Capped::Read(bytes)) = read_capped(&session_dir.join(LISTING_SUMMARY_FILE)) else {
        return false;
    };
    serde_json::from_slice::<Value>(&bytes).is_ok_and(|summary| {
        summary
            .pointer("/entry/identity/kind")
            .and_then(Value::as_str)
            == Some(SUBAGENT_KIND)
    })
}

enum Capped {
    Read(Vec<u8>),
    TooLarge,
}

fn read_capped(path: &Path) -> std::io::Result<Capped> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_SESSION_FILE_BYTES {
        return Ok(Capped::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_SESSION_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SESSION_FILE_BYTES {
        return Ok(Capped::TooLarge);
    }
    Ok(Capped::Read(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    const WORKSPACE: &str = r"C:\dev\paneflow";
    #[cfg(not(windows))]
    const WORKSPACE: &str = "/home/dev/paneflow";

    #[cfg(windows)]
    const ELSEWHERE: &str = r"C:\dev\paneflow-worktrees\split";
    #[cfg(not(windows))]
    const ELSEWHERE: &str = "/home/dev/paneflow-worktrees/split";

    const FIXTURE_ID_A: &str = "1a2b3c4d-0000-4000-8000-00000000000a";
    const FIXTURE_ID_B: &str = "1a2b3c4d-0000-4000-8000-00000000000b";
    const FIXTURE_ID_C: &str = "1a2b3c4d-0000-4000-8000-00000000000c";
    const NEW_ID: &str = "5e6f7a8b-0000-4000-8000-000000000001";

    fn vibe() -> SessionAgent {
        crate::agent_sessions::session_agent_of(crate::agent_launcher::TerminalAgent::Vibe)
    }

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vibe-store")
    }

    fn json_text(path: &str) -> String {
        let quoted = serde_json::to_string(path).unwrap();
        quoted[1..quoted.len() - 1].to_string()
    }

    fn copy_fixture(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_fixture(&entry.path(), &target);
            } else {
                let text = fs::read_to_string(entry.path()).unwrap();
                let text = text
                    .replace("@WORKSPACE@", &json_text(WORKSPACE))
                    .replace("@ELSEWHERE@", &json_text(ELSEWHERE));
                fs::write(target, text).unwrap();
            }
        }
    }

    fn fixture_home() -> tempfile::TempDir {
        let vibe_home = tempfile::TempDir::new().unwrap();
        copy_fixture(&fixture_root(), vibe_home.path());
        vibe_home
    }

    fn read_home(vibe_home: &Path, cwd: &str) -> Vec<SessionMeta> {
        read_sessions_under(
            vibe(),
            Some(vibe_home.as_os_str().to_owned()),
            None,
            cwd,
            MAX_WALK_ENTRIES,
        )
        .0
    }

    fn ids(sessions: &[SessionMeta]) -> Vec<&str> {
        sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect()
    }

    fn store(vibe_home: &Path) -> PathBuf {
        vibe_home.join("logs").join("session").join(UNIFIED_DIR)
    }

    fn write_session(store: &Path, folder: &str, meta: &Value, with_current: bool) -> PathBuf {
        let dir = store.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(META_FILE), meta.to_string()).unwrap();
        if with_current {
            fs::write(dir.join(CURRENT_FILE), "{}").unwrap();
        }
        dir
    }

    fn meta(id: &str, working_directory: &str) -> Value {
        json!({
            "session_id": id,
            "environment": { "working_directory": working_directory },
            "origin_directory": working_directory,
            "start_time": "2026-11-10T10:00:00.000000+00:00",
            "title": "Synthetic session"
        })
    }

    fn read_store_of(vibe_home: &Path, max_entries: usize) -> Listing {
        read_store(vibe(), &store(vibe_home), WORKSPACE, max_entries)
    }

    #[test]
    fn the_committed_fixture_holds_only_synthetic_folders_and_users() {
        let mut metas = 0;
        for entry in fs::read_dir(fixture_root().join("logs/session/unified"))
            .unwrap()
            .flatten()
        {
            let text = fs::read_to_string(entry.path().join(META_FILE)).unwrap();
            let meta: Value = serde_json::from_str(&text).unwrap();
            for pointer in ["/environment/working_directory", "/origin_directory"] {
                let folder = meta.pointer(pointer).and_then(Value::as_str).unwrap();
                assert!(
                    folder == "@WORKSPACE@" || folder == "@ELSEWHERE@",
                    "{pointer} = {folder}"
                );
            }
            assert_eq!(meta["username"], "fixture");
            assert!(
                meta["session_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("1a2b3c4d-0000-4000-8000-"))
            );
            metas += 1;
        }
        assert_eq!(metas, 5);
    }

    #[test]
    fn the_fixture_lists_the_workspace_sessions_newest_first_with_their_titles() {
        let vibe_home = fixture_home();
        let sessions = read_home(vibe_home.path(), WORKSPACE);
        assert_eq!(ids(&sessions), [FIXTURE_ID_A, FIXTURE_ID_B, FIXTURE_ID_C]);
        assert_eq!(
            sessions[0].summary.as_deref(),
            Some("Tidy the parser tests")
        );
        assert_eq!(sessions[0].timestamp, "2026-11-03T10:00:00.000000+00:00");
        assert_eq!(sessions[1].summary, None);
        assert_eq!(sessions[1].timestamp, "2026-11-02T09:00:00.000000+00:00");
        assert_eq!(
            sessions[2].summary.as_deref(),
            Some("Split the config loader")
        );
        assert_eq!(sessions[2].timestamp, "2026-11-01T08:00:00.000000+00:00");
        assert_eq!(sessions[2].cwd, ELSEWHERE);
        assert!(sessions.iter().all(|session| session.agent == vibe()));
    }

    #[test]
    fn a_session_whose_origin_is_the_workspace_is_listed_from_its_worktree() {
        let vibe_home = fixture_home();
        let sessions = read_home(vibe_home.path(), WORKSPACE);
        assert!(ids(&sessions).contains(&FIXTURE_ID_C));
        let elsewhere = read_home(vibe_home.path(), ELSEWHERE);
        assert_eq!(
            ids(&elsewhere),
            ["1a2b3c4d-0000-4000-8000-00000000000e", FIXTURE_ID_C]
        );
    }

    #[test]
    fn a_subagent_session_is_not_listed() {
        let vibe_home = fixture_home();
        let sessions = read_home(vibe_home.path(), WORKSPACE);
        assert!(!ids(&sessions).contains(&"1a2b3c4d-0000-4000-8000-00000000000d"));
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert_eq!(listing.rejected, 0);
    }

    #[test]
    fn an_archived_session_is_not_listed() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let store = store(vibe_home.path());
        let mut archived = meta(NEW_ID, WORKSPACE);
        archived["archived_at"] = json!("2026-11-11T10:00:00.000000+00:00");
        write_session(&store, NEW_ID, &archived, true);
        let kept_id = "5e6f7a8b-0000-4000-8000-000000000002";
        let mut kept = meta(kept_id, WORKSPACE);
        kept["archived_at"] = Value::Null;
        write_session(&store, kept_id, &kept, true);
        assert_eq!(ids(&read_home(vibe_home.path(), WORKSPACE)), [kept_id]);
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert_eq!(listing.rejected, 0);
    }

    #[test]
    fn a_listed_session_opens_as_vibe_resume_with_its_id() {
        let vibe_home = fixture_home();
        let sessions = read_home(vibe_home.path(), WORKSPACE);
        let cfg = paneflow_config::schema::PaneFlowConfig::default();
        assert_eq!(
            crate::app::sessions_sidebar::resume_command(
                sessions[0].agent,
                &sessions[0].session_id,
                &cfg
            ),
            Some(format!("vibe --resume {FIXTURE_ID_A}"))
        );
    }

    #[test]
    fn the_configured_save_dir_replaces_the_default_store() {
        let vibe_home = fixture_home();
        let moved = tempfile::TempDir::new().unwrap();
        write_session(
            &moved.path().join(UNIFIED_DIR),
            NEW_ID,
            &meta(NEW_ID, WORKSPACE),
            true,
        );
        fs::write(
            vibe_home.path().join(CONFIG_FILE),
            format!(
                "[session_logging]\nsave_dir = {}\n",
                toml::Value::String(moved.path().display().to_string())
            ),
        )
        .unwrap();
        assert_eq!(ids(&read_home(vibe_home.path(), WORKSPACE)), [NEW_ID]);
    }

    #[test]
    fn a_save_dir_under_the_home_folder_expands_its_tilde() {
        let home = tempfile::TempDir::new().unwrap();
        let vibe_home = home.path().join(".vibe");
        fs::create_dir_all(&vibe_home).unwrap();
        fs::write(
            vibe_home.join(CONFIG_FILE),
            "[session_logging]\nsave_dir = \"~/vibe-logs\"\n",
        )
        .unwrap();
        assert_eq!(
            unified_store(&vibe_home, Some(home.path()), WORKSPACE),
            home.path().join("vibe-logs").join(UNIFIED_DIR)
        );
        assert_eq!(
            vibe_home_from(None, Some(home.path().to_path_buf())),
            Some(vibe_home.clone())
        );
        assert_eq!(
            vibe_home_from(Some(OsString::new()), Some(home.path().to_path_buf())),
            Some(vibe_home)
        );
    }

    #[test]
    fn a_session_folder_without_current_is_skipped_and_logged() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        write_session(
            &store(vibe_home.path()),
            NEW_ID,
            &meta(NEW_ID, WORKSPACE),
            false,
        );
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert!(listing.sessions.is_empty());
        assert_eq!(listing.rejected, 1);
    }

    #[test]
    fn a_meta_that_is_not_json_or_lacks_its_strings_is_skipped_and_logged() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let store = store(vibe_home.path());
        let broken = write_session(&store, "broken", &meta(NEW_ID, WORKSPACE), true);
        fs::write(broken.join(META_FILE), "{ not json").unwrap();
        let mut no_id = meta(NEW_ID, WORKSPACE);
        no_id["session_id"] = json!(42);
        write_session(&store, "no-id", &no_id, true);
        let mut no_folder = meta(NEW_ID, WORKSPACE);
        no_folder["environment"] = json!({});
        write_session(&store, "no-folder", &no_folder, true);
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert!(listing.sessions.is_empty());
        assert_eq!(listing.rejected, 3);
    }

    #[test]
    fn a_meta_above_one_mebibyte_is_not_read() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let mut large = meta(NEW_ID, WORKSPACE);
        large["title"] = json!("x".repeat(MAX_SESSION_FILE_BYTES as usize));
        write_session(&store(vibe_home.path()), NEW_ID, &large, true);
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert!(listing.sessions.is_empty());
        assert_eq!(listing.rejected, 1);
    }

    #[test]
    fn an_id_the_descriptor_pattern_rejects_is_skipped_and_logged() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let store = store(vibe_home.path());
        for id in [
            "--auto-approve",
            "5E6F7A8B-0000-4000-8000-000000000001",
            "my-title",
        ] {
            write_session(&store, &id.replace('-', "_"), &meta(id, WORKSPACE), true);
        }
        let listing = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert!(listing.sessions.is_empty());
        assert_eq!(listing.rejected, 3);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_folder_differing_by_case_or_separators_is_the_workspace() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        write_session(
            &store(vibe_home.path()),
            NEW_ID,
            &meta(NEW_ID, "c:/DEV/Paneflow/"),
            true,
        );
        assert_eq!(ids(&read_home(vibe_home.path(), WORKSPACE)), [NEW_ID]);
    }

    #[test]
    fn the_walk_stops_at_its_entry_budget_and_keeps_what_it_read() {
        let vibe_home = tempfile::TempDir::new().unwrap();
        let store = store(vibe_home.path());
        for index in 0..5 {
            let id = format!("5e6f7a8b-0000-4000-8000-00000000000{index}");
            write_session(&store, &id, &meta(&id, WORKSPACE), true);
        }
        let listing = read_store_of(vibe_home.path(), 3);
        assert!(listing.stopped);
        assert_eq!(listing.sessions.len(), 3);
        let whole = read_store_of(vibe_home.path(), MAX_WALK_ENTRIES);
        assert!(!whole.stopped);
        assert_eq!(whole.sessions.len(), 5);
    }
}
