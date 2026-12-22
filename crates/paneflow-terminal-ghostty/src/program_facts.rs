use std::time::Instant;

use crate::{BackendEvent, ProgressReport, ProgressState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramProgress {
    pub report: ProgressReport,
    pub reported_at: Instant,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramFacts {
    pub title: Option<String>,
    pub working_directory: Option<String>,
    pub progress: Option<ProgramProgress>,
}

impl ProgramFacts {
    pub(crate) fn note(&mut self, event: &BackendEvent) {
        match event {
            BackendEvent::Title(title) if is_executable_path_title(title) => {}
            BackendEvent::Title(title) => self.title = Some(title.clone()),
            BackendEvent::WorkingDirectory(cwd) => self.working_directory = Some(cwd.clone()),
            BackendEvent::Progress(report) => {
                self.progress = (report.state != ProgressState::Remove).then(|| ProgramProgress {
                    report: *report,
                    reported_at: Instant::now(),
                });
            }
            BackendEvent::Reset => {
                self.title = Some(String::new());
                self.progress = None;
            }
            _ => {}
        }
    }
}

pub fn is_executable_path_title(title: &str) -> bool {
    let path = std::path::Path::new(title);
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::is_executable_path_title;

    #[test]
    fn drops_shell_self_path_title_but_keeps_human_labels() {
        assert!(is_executable_path_title(
            r"C:\Program Files\PowerShell\7\pwsh.exe"
        ));
        assert!(is_executable_path_title(r"C:\Windows\System32\cmd.exe"));
        assert!(!is_executable_path_title("Claude Code"));
        assert!(!is_executable_path_title(r"C:\dev\paneflow"));
        assert!(!is_executable_path_title(""));
        assert!(!is_executable_path_title("pwsh.exe"));
    }
}
