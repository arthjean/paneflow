use std::collections::HashMap;
use std::path::{Path, PathBuf};

use paneflow_agents::host_row::{HostAgentRow, row_from_snapshot};
use paneflow_config::schema::SessionId;
use paneflow_serve::state_store::{Notice, NoticeReason};
use serde::Deserialize;
use serde_json::Value;

const JOURNALS: [&str; 2] = ["-wal", "-journal"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct SetAsideFile {
    path: PathBuf,
    #[serde(default)]
    sessions: Vec<SessionId>,
}

struct Program {
    row: HostAgentRow,
    cwd: Option<String>,
}

pub(super) struct Held {
    files: Vec<SetAsideFile>,
    programs: Option<HashMap<SessionId, Program>>,
}

impl Held {
    pub(super) fn of(worker_status: &Value, agent_snapshot: Option<&Value>) -> Self {
        let files = worker_status["layout"]["set_aside"].clone();
        Self {
            files: serde_json::from_value(files).unwrap_or_default(),
            programs: agent_snapshot.map(|snapshot| {
                snapshot["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let row = row_from_snapshot(entry)?;
                        let cwd = entry["cwd"].as_str().map(str::to_owned);
                        Some((row.session.clone(), Program { row, cwd }))
                    })
                    .collect()
            }),
        }
    }

    pub(super) fn explain(&self, notice: &Notice) -> Told {
        let told = Told::of(notice);
        let Some(file) = self.files.iter().find(|file| file.path == notice.kept) else {
            return told;
        };
        let programs = self.affected_by(file);
        let unnamed = match self.programs {
            None => file.sessions.len(),
            Some(_) => 0,
        };
        let them = if told.files.len() > 1 { "them" } else { "it" };
        let there = if told.files.len() > 1 {
            "those files are"
        } else {
            "that file is"
        };
        let resume = match notice.reason {
            NoticeReason::SessionFileChanged => {
                (!programs.is_empty() || unnamed > 0).then(|| {
                    format!(
                        "Paneflow does not clean them up while {there} there. To let it, move {them} to another folder."
                    )
                })
            }
            NoticeReason::Damaged | NoticeReason::Newer | NoticeReason::UnreadableSession => {
                Some(format!(
                    "Paneflow cleans up no terminal while {there} there. To resume cleanup, move {them} to another folder."
                ))
            }
        };
        Told {
            programs,
            unnamed,
            resume,
            ..told
        }
    }

    fn affected_by(&self, file: &SetAsideFile) -> Vec<(String, String)> {
        let mut held: Vec<&Program> = file
            .sessions
            .iter()
            .filter_map(|session| self.programs.as_ref()?.get(session))
            .collect();
        held.sort_by_key(|program| !program.row.live);
        let mut lines: Vec<((String, &'static str), usize)> = Vec::new();
        for named in held.into_iter().map(Program::described) {
            match lines.iter_mut().find(|(line, _)| *line == named) {
                Some((_, count)) => *count += 1,
                None => lines.push((named, 1)),
            }
        }
        lines
            .into_iter()
            .map(|((name, state), count)| match count {
                1 => (name, state.to_owned()),
                _ => (name, format!("{count} {state}")),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) text: String,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) programs: Vec<(String, String)>,
    pub(crate) unnamed: usize,
    pub(crate) resume: Option<String>,
}

impl Told {
    pub(super) fn of(notice: &Notice) -> Self {
        let journals: Vec<PathBuf> = journals_of(&notice.kept).collect();
        let mut text = notice.message.clone();
        for journal in &journals {
            text = text.replace(&format!(" with {}", journal.display()), "");
        }
        text = text.replace(&format!(" at {}", notice.kept.display()), "");
        if let Some(folder) = notice.kept.parent().filter(|held| held.parent().is_some()) {
            text = text.replace(&folder.join("").display().to_string(), "");
        }
        Self {
            text,
            files: std::iter::once(notice.kept.clone())
                .chain(journals)
                .collect(),
            programs: Vec::new(),
            unnamed: 0,
            resume: None,
        }
    }
}

impl Program {
    fn described(&self) -> (String, &'static str) {
        let text = crate::pane_text::of_session(Some(&self.row), None, self.cwd.as_deref(), true);
        let state = if self.row.live { "running" } else { "ended" };
        (crate::tab_text::pretty(&text), state)
    }
}

fn journals_of(kept: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    JOURNALS.into_iter().filter_map(|suffix| {
        let mut path = kept.as_os_str().to_owned();
        path.push(suffix);
        let path = PathBuf::from(path);
        path.exists().then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn told(reason: NoticeReason, programs: usize) -> Told {
        let sessions: Vec<Value> = (0..programs)
            .map(|index| {
                json!({
                    "session": SessionId::new().to_string(),
                    "live": index > 0,
                    "cwd": format!("/work/{}", index / 2),
                })
            })
            .collect();
        let named: Vec<&Value> = sessions.iter().map(|entry| &entry["session"]).collect();
        let kept = Path::new("/home").join("kept.db");
        let status = json!({"layout": {"set_aside": [{"path": kept, "sessions": named}]}});
        Held::of(&status, Some(&json!({"sessions": sessions}))).explain(&Notice {
            reason,
            message: format!(
                "The file is kept at {}. To get it back, move {} to {}.",
                kept.display(),
                kept.display(),
                kept.with_file_name("state.db").display()
            ),
            kept,
        })
    }

    #[test]
    fn the_running_programs_come_first_and_twins_share_a_line() {
        let told = told(NoticeReason::Damaged, 5);
        let states: Vec<&str> = told
            .programs
            .iter()
            .map(|(_, state)| state.as_str())
            .collect();
        assert_eq!(states, ["running", "2 running", "running", "ended"]);
        assert!(told.resume.is_some());
    }

    #[test]
    fn the_text_leaves_the_place_to_the_rows_and_names_files_without_their_folder() {
        let told = told(NoticeReason::Damaged, 0);
        assert_eq!(
            told.text,
            "The file is kept. To get it back, move kept.db to state.db."
        );
        assert_eq!(told.files, [Path::new("/home").join("kept.db")]);
    }

    #[test]
    fn a_changed_session_file_explains_cleanup_only_when_it_holds_programs() {
        assert_eq!(told(NoticeReason::SessionFileChanged, 0).resume, None);
        assert!(told(NoticeReason::SessionFileChanged, 1).resume.is_some());
    }
}
