use std::io::ErrorKind;
use std::ops::Range;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf, is_separator};
use std::sync::Arc;

use super::rank::rank;
use super::wsl::WslRoots;
use crate::terminal::types::ShellQuoting;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    NotAFolder,
    Denied,
    Other(String),
}

pub(super) type Folder = Result<Vec<Entry>, Failure>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Loading,
    Unavailable,
    Failed(Failure),
    Empty,
    NoMatch(String),
}

impl Status {
    pub(super) fn text(&self) -> String {
        match self {
            Status::Loading => "Loading…".to_owned(),
            Status::Unavailable => "Couldn't load files".to_owned(),
            Status::Failed(Failure::NotAFolder) => "Not a folder".to_owned(),
            Status::Failed(Failure::Denied) => {
                "You don't have permission to view this folder".to_owned()
            }
            Status::Failed(Failure::Other(reason)) => {
                format!("Couldn't load this folder ({reason})")
            }
            Status::Empty => "Empty folder".to_owned(),
            Status::NoMatch(name) => format!("Nothing named “{name}”"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) label: String,
    pub(super) value: String,
    pub(super) highlights: Vec<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Listing {
    Rows(Vec<Row>),
    Status(Status),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Typed<'a> {
    pub(super) folder: &'a str,
    pub(super) name: &'a str,
}

impl<'a> Typed<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        if text == "~" {
            return Self {
                folder: text,
                name: "",
            };
        }
        let split = text.rfind(is_separator).map_or(0, |index| index + 1);
        Self {
            folder: &text[..split],
            name: &text[split..],
        }
    }
}

pub(super) struct Places {
    pub(super) base: Option<PathBuf>,
    pub(super) home: Option<PathBuf>,
    pub(super) wsl: Option<Arc<WslRoots>>,
}

impl Places {
    pub(super) fn resolve(&self, folder: &str) -> Option<PathBuf> {
        if let Some(wsl) = self.wsl.as_deref().filter(|_| folder.starts_with('/')) {
            return Some(normalize(&wsl.to_windows(folder)));
        }
        let joined = match after_home(folder) {
            Some(rest) => self.home.as_ref()?.join(rest),
            None => match &self.base {
                Some(base) => base.join(folder),
                None => Some(PathBuf::from(folder)).filter(|path| path.is_absolute())?,
            },
        };
        Some(normalize(&joined))
    }

    pub(super) fn placeholder(&self, quoting: ShellQuoting) -> Option<String> {
        let base = self.base.as_deref()?;
        let shown = match &self.wsl {
            Some(wsl) => wsl.to_linux(base)?,
            None => shell_separators(base.to_str()?.to_owned(), quoting),
        };
        Some(if shown.ends_with(is_separator) {
            shown
        } else {
            format!("{shown}{}", separator("", quoting))
        })
    }
}

pub(super) fn read(folder: &Path) -> Folder {
    let failure = |error: std::io::Error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Failure::NotAFolder,
        ErrorKind::PermissionDenied => Failure::Denied,
        kind => Failure::Other(kind.to_string()),
    };
    let mut entries: Vec<Entry> = std::fs::read_dir(folder)
        .map_err(failure)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let is_dir = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
                Ok(kind) => kind.is_dir(),
                Err(_) => false,
            };
            Some(Entry { name, is_dir })
        })
        .collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    Ok(entries)
}

pub(super) fn list(entries: &[Entry], typed: Typed, quoting: ShellQuoting) -> Listing {
    let separator = separator(typed.folder, quoting);
    let prefix = if typed.folder == "~" {
        format!("~{separator}")
    } else {
        typed.folder.to_owned()
    };
    let shows_hidden = typed.name.starts_with('.');
    let labels = entries
        .iter()
        .filter(|entry| shows_hidden || !entry.name.starts_with('.'))
        .map(|entry| {
            if entry.is_dir {
                format!("{}{separator}", entry.name)
            } else {
                entry.name.clone()
            }
        });
    let itself = (typed.name.is_empty() && !prefix.is_empty()).then(|| Row {
        label: prefix.clone(),
        value: prefix.clone(),
        highlights: Vec::new(),
    });
    let rows: Vec<Row> = itself
        .into_iter()
        .chain(
            rank(labels, typed.name)
                .into_iter()
                .map(|(label, highlights)| Row {
                    value: format!("{prefix}{label}"),
                    label,
                    highlights,
                }),
        )
        .collect();
    if !rows.is_empty() {
        Listing::Rows(rows)
    } else if typed.name.is_empty() {
        Listing::Status(Status::Empty)
    } else {
        Listing::Status(Status::NoMatch(typed.name.to_owned()))
    }
}

pub(super) fn offers(entries: &[Entry], name: &str) -> bool {
    let name = name.to_lowercase();
    name.is_empty()
        || entries
            .iter()
            .any(|entry| entry.name.to_lowercase().starts_with(&name))
}

pub(super) fn after_home(path: &str) -> Option<&str> {
    path.strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with(is_separator))
        .map(|rest| rest.trim_start_matches(is_separator))
}

pub(super) fn shell_separators(text: String, quoting: ShellQuoting) -> String {
    if cfg!(windows) && is_posix(quoting) {
        text.replace('\\', "/")
    } else {
        text
    }
}

pub(super) fn is_posix(quoting: ShellQuoting) -> bool {
    matches!(quoting, ShellQuoting::Posix | ShellQuoting::Wsl)
}

fn separator(folder: &str, quoting: ShellQuoting) -> char {
    let native = if is_posix(quoting) {
        '/'
    } else {
        MAIN_SEPARATOR
    };
    folder
        .chars()
        .next_back()
        .filter(|last| is_separator(*last))
        .unwrap_or(native)
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push(component);
                }
            }
            component => normalized.push(component),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(names: &[&str]) -> Vec<Entry> {
        names
            .iter()
            .map(|name| Entry {
                name: name.trim_end_matches('/').to_owned(),
                is_dir: name.ends_with('/'),
            })
            .collect()
    }

    fn values(entries: &[Entry], query: &str) -> Vec<String> {
        match list(entries, Typed::new(query), ShellQuoting::Posix) {
            Listing::Rows(rows) => rows.into_iter().map(|row| row.value).collect(),
            Listing::Status(status) => panic!("expected rows, got {status:?}"),
        }
    }

    fn status(entries: &[Entry], query: &str) -> String {
        match list(entries, Typed::new(query), ShellQuoting::Posix) {
            Listing::Status(status) => status.text(),
            Listing::Rows(rows) => panic!("expected a status, got {rows:?}"),
        }
    }

    #[test]
    fn a_folder_is_read_in_one_alphabetical_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("beta")).expect("beta");
        std::fs::write(dir.path().join("Alpha.txt"), b"").expect("alpha");
        std::fs::write(dir.path().join("gamma.txt"), b"").expect("gamma");
        assert_eq!(
            read(dir.path()).expect("read"),
            entries(&["Alpha.txt", "beta/", "gamma.txt"])
        );
        assert_eq!(read(&dir.path().join("missing")), Err(Failure::NotAFolder));
        assert_eq!(
            read(&dir.path().join("gamma.txt")),
            Err(Failure::NotAFolder)
        );
    }

    #[test]
    fn a_typed_folder_is_offered_first_then_its_content() {
        let entries = entries(&[".git/", "app/", "main.rs"]);
        assert_eq!(values(&entries, ""), ["app/", "main.rs"]);
        assert_eq!(
            values(&entries, "src/"),
            ["src/", "src/app/", "src/main.rs"]
        );
        assert_eq!(values(&entries, "~"), ["~/", "~/app/", "~/main.rs"]);
        assert_eq!(values(&entries, "src/ma"), ["src/main.rs"]);
        assert_eq!(values(&entries, "src/.g"), ["src/.git/"]);
    }

    #[test]
    fn an_empty_list_says_why() {
        assert_eq!(status(&[], ""), "Empty folder");
        assert_eq!(
            status(&entries(&["main.rs"]), "src/zz"),
            "Nothing named “zz”"
        );
    }

    #[test]
    fn a_typed_folder_resolves_from_the_working_directory_or_home() {
        let root = tempfile::tempdir().expect("tempdir");
        let base = root.path().join("work");
        let home = root.path().join("me");
        let places = Places {
            base: Some(base.clone()),
            home: Some(home.clone()),
            wsl: None,
        };
        assert_eq!(places.resolve(""), Some(base.clone()));
        assert_eq!(places.resolve("src/"), Some(base.join("src")));
        assert_eq!(places.resolve("../"), Some(root.path().to_path_buf()));
        assert_eq!(places.resolve("~"), Some(home.clone()));
        assert_eq!(places.resolve("~/docs/"), Some(home.join("docs")));
        assert_eq!(places.resolve("~x/"), Some(base.join("~x")));
        let lost = Places {
            base: None,
            home: None,
            wsl: None,
        };
        assert_eq!(lost.resolve("src/"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_separator_follows_the_typed_one_then_the_shell() {
        assert_eq!(separator("src/", ShellQuoting::Cmd), '/');
        assert_eq!(separator(r"src\", ShellQuoting::Posix), '\\');
        assert_eq!(separator("", ShellQuoting::PowerShell), '\\');
        assert_eq!(separator("", ShellQuoting::Posix), '/');
    }
}
