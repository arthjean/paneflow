use std::io::Read;
use std::path::{Path, PathBuf};

use paneflow_config::schema::{SESSION_SCHEMA_VERSION_V1, SessionState, holds_every_part};
use paneflow_config::session_file::{
    MAX_SESSION_FILE_BYTES, SessionIoRetry, pending_session_path, retry_session_io,
};
use serde::Deserialize as _;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub enum SessionFile {
    Missing,
    Read(Box<ImportedSession>),
    Unreadable { path: PathBuf, cause: String },
}

pub struct ImportedSession {
    pub state: SessionState,
    pub version: u32,
    pub whole: bool,
    pub path: PathBuf,
}

pub fn read_session(home: &Path) -> std::io::Result<SessionFile> {
    let path = paneflow_home::session_path_in(home);
    let pending = read_one(&pending_session_path(&path))?;
    if matches!(pending, SessionFile::Read(_)) {
        return Ok(pending);
    }
    match read_one(&path)? {
        SessionFile::Missing => Ok(pending),
        committed => Ok(committed),
    }
}

pub fn session_files_in_place(home: &Path) -> Vec<(PathBuf, bool)> {
    session_files(home)
        .into_iter()
        .filter_map(|path| match read_one(&path) {
            Ok(SessionFile::Missing) => None,
            Ok(SessionFile::Read(imported)) => Some((path, imported.whole)),
            Ok(SessionFile::Unreadable { .. }) | Err(_) => Some((path, false)),
        })
        .collect()
}

pub fn session_files(home: &Path) -> [PathBuf; 2] {
    let committed = paneflow_home::session_path_in(home);
    let pending = pending_session_path(&committed);
    [committed, pending]
}

pub fn session_digest(path: &Path) -> std::io::Result<String> {
    match read_capped(path)? {
        Capped::Missing => Ok(String::new()),
        Capped::Bytes(bytes) => Ok(Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()),
        Capped::Refused(cause) => Ok(cause.to_string()),
    }
}

enum Capped {
    Missing,
    Bytes(Vec<u8>),
    Refused(&'static str),
}

fn read_capped(path: &Path) -> std::io::Result<Capped> {
    retry_session_io(SessionIoRetry::default(), || {
        let file = match paneflow_home::open_for_reading(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Capped::Missing);
            }
            Err(_) if path.is_dir() => return Ok(Capped::Refused("not a regular file")),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Ok(Capped::Refused("not a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_SESSION_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SESSION_FILE_BYTES {
            return Ok(Capped::Refused("over the size limit"));
        }
        Ok(Capped::Bytes(bytes))
    })
}

fn read_one(path: &Path) -> std::io::Result<SessionFile> {
    let bytes = match read_capped(path)? {
        Capped::Missing => return Ok(SessionFile::Missing),
        Capped::Bytes(bytes) => bytes,
        Capped::Refused(cause) => return Ok(unreadable(path, cause)),
    };
    let read = serde_json::from_slice::<Value>(&bytes)
        .and_then(|saved| SessionState::deserialize(&saved).map(|state| (state, saved)));
    let (mut state, saved) = match read {
        Ok(read) => read,
        Err(error) => return Ok(unreadable(path, error)),
    };
    let whole = holds_every_part(&state, &saved);
    let version = state.version;
    if version == SESSION_SCHEMA_VERSION_V1 {
        move_default_workspaces_off_the_root(&mut state);
    }
    if !paneflow_config::schema::migrate_session(&mut state) {
        return Ok(unreadable(path, format!("unknown version {version}")));
    }
    paneflow_config::schema::settle_tab_names(&mut state, paneflow_agent_config::is_runtime_label);
    Ok(SessionFile::Read(Box::new(ImportedSession {
        state,
        version,
        whole,
        path: path.to_path_buf(),
    })))
}

fn unreadable(path: &Path, cause: impl std::fmt::Display) -> SessionFile {
    SessionFile::Unreadable {
        path: path.to_path_buf(),
        cause: cause.to_string(),
    }
}

fn move_default_workspaces_off_the_root(state: &mut SessionState) {
    for workspace in &mut state.workspaces {
        if !has_a_default_title(&workspace.title)
            || !paneflow_launch::cwd::is_filesystem_root(Path::new(&workspace.cwd))
        {
            continue;
        }
        let folder = paneflow_launch::cwd::implicit_launch_cwd();
        if let Some(name) = folder.file_name().filter(|name| !name.is_empty()) {
            workspace.title = name.to_string_lossy().into_owned();
        }
        workspace.cwd = folder.to_string_lossy().into_owned();
    }
}

fn has_a_default_title(title: &str) -> bool {
    title.strip_prefix("Terminal ").is_some_and(|number| {
        !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imported(home: &Path) -> SessionState {
        match read_session(home).unwrap() {
            SessionFile::Read(session) => session.state,
            _ => panic!("the session is read"),
        }
    }

    fn restored_tab_names(tabs: serde_json::Value) -> Vec<Option<String>> {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.json");
        let session = serde_json::json!({
            "version": 3,
            "active_workspace": 0,
            "workspaces": [{
                "title": "ws",
                "cwd": "",
                "tabs": tabs,
                "active_tab": 0,
                "custom_buttons": [
                    {"id": "b1", "name": "Run dev server", "icon": "icons/rocket.svg", "command": "bun dev"}
                ],
            }],
        });
        std::fs::write(&path, session.to_string()).expect("write session");
        imported(dir.path()).workspaces[0]
            .tabs
            .iter()
            .map(|tab| tab.name.clone())
            .collect()
    }

    #[test]
    fn a_restored_session_keeps_only_the_names_a_human_gave() {
        assert_eq!(
            restored_tab_names(serde_json::json!([
                {"title": "review", "title_source": "user"},
                {"title": "Worktree deflake", "title_source": "summarized"},
                {"title": "fix the flaky test", "title_source": "prompt"},
                {"title": "Test deflake", "title_source": "generated"},
                {"title": "Claude Code", "title_source": "process"},
                {"title": "Claude Code", "title_source": "preset"},
                {"title": "sprint 4", "title_source": "a-source-from-the-future"},
                {"name": "api", "title": "api"},
                {"title": ""},
            ])),
            [
                Some("review".to_string()),
                None,
                None,
                None,
                None,
                None,
                Some("sprint 4".to_string()),
                Some("api".to_string()),
                None,
            ]
        );
    }

    #[test]
    fn a_legacy_title_is_a_name_unless_paneflow_wrote_it() {
        assert_eq!(
            restored_tab_names(serde_json::json!([
                {"title": "sprint 3"},
                {"title": "Claude Code"},
                {"title": "Codex"},
                {"title": "Terminal"},
                {"title": "New tab"},
                {"title": "New pane"},
                {"title": "Run dev server"},
                {"title": "   "},
                {"title": "claude code review"},
            ])),
            [
                Some("sprint 3".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some("claude code review".to_string()),
            ]
        );
    }

    fn default_workspace_at_the_root(version: u32) -> (PathBuf, SessionState) {
        let root = std::env::current_dir()
            .unwrap()
            .ancestors()
            .last()
            .unwrap()
            .to_path_buf();
        let home = tempfile::tempdir().unwrap();
        let session = serde_json::json!({
            "version": version,
            "active_workspace": 0,
            "workspaces": [
                {"title": "Terminal 1", "cwd": root, "tabs": [{"title": "Terminal 1"}]},
                {"title": "Root shell", "cwd": root, "tabs": [{"title": "Terminal 1"}]}
            ]
        });
        std::fs::write(
            paneflow_home::session_path_in(home.path()),
            session.to_string(),
        )
        .unwrap();
        (root, imported(home.path()))
    }

    #[test]
    fn a_version_1_default_workspace_leaves_the_filesystem_root() {
        let (root, session) = default_workspace_at_the_root(1);
        let repaired = paneflow_launch::cwd::implicit_launch_cwd();
        assert_eq!(session.workspaces[0].cwd, repaired.to_string_lossy());
        assert_eq!(session.workspaces[1].cwd, root.to_string_lossy());
        assert_eq!(session.workspaces[1].title, "Root shell");
    }

    #[test]
    fn a_later_workspace_stays_at_the_root_the_user_opened() {
        let (root, session) = default_workspace_at_the_root(3);
        assert_eq!(session.workspaces[0].title, "Terminal 1");
        assert_eq!(session.workspaces[0].cwd, root.to_string_lossy());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_the_session_is_refused_at_once() {
        let home = tempfile::tempdir().unwrap();
        let session = paneflow_home::session_path_in(home.path());
        for path in [pending_session_path(&session), session] {
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert!(matches!(
            read_session(home.path()).unwrap(),
            SessionFile::Unreadable { .. }
        ));
    }
}
