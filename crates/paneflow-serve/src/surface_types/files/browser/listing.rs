use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use paneflow_api::methods::files::FileKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize)]
pub(super) struct Saved {
    pub(super) folder: PathBuf,
    pub(super) selected: Option<OsString>,
    pub(super) hidden: bool,
    pub(super) filter: String,
}

pub(super) struct Entry {
    pub(super) name: OsString,
    pub(super) kind: FileKind,
    pub(super) hidden: bool,
    folded: String,
    bytes: Option<u64>,
    modified: Option<SystemTime>,
}

impl Entry {
    pub(super) fn folder(&self) -> bool {
        self.kind == FileKind::Folder
    }

    pub(super) fn selection(&self, path: &Path) -> Value {
        let kind = match self.kind {
            FileKind::File => "file",
            FileKind::Folder => "directory",
            FileKind::Link => "link",
            FileKind::Other => "other",
        };
        let mut item = json!({
            "kind": kind, "name": self.name.to_string_lossy(), "path": paneflow_files::shown(path)
        });
        if self.folder() {
            item["mime"] = json!("inode/directory");
        } else if self.kind == FileKind::File {
            if let Some(mime) = mime_guess::from_path(path).first_raw() {
                item["mime"] = json!(mime);
            }
            if let Some(bytes) = self.bytes {
                item["size"] = json!(bytes);
            }
        }
        if self.kind != FileKind::Link
            && let Some(since) = self
                .modified
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        {
            item["modified_at"] = json!(paneflow_api::time::rfc3339(since.as_secs()));
        }
        item
    }

    pub(super) fn label(&self) -> String {
        self.name
            .to_string_lossy()
            .chars()
            .map(|character| {
                if character.is_control() {
                    '�'
                } else {
                    character
                }
            })
            .collect()
    }
}

pub(super) struct Listing {
    pub(super) saved: Saved,
    pub(super) entries: Vec<Entry>,
    visible: Vec<usize>,
    pub(super) selected: Option<usize>,
    pub(super) offset: usize,
    pub(super) page: usize,
    pub(super) drawn_width: u16,
    pub(super) drawn_entries: u16,
    pub(super) error: Option<String>,
    pub(super) loading: bool,
}

impl Listing {
    pub(super) fn new(saved: Saved) -> Self {
        Self {
            saved,
            entries: Vec::new(),
            visible: Vec::new(),
            selected: None,
            offset: 0,
            page: 1,
            drawn_width: 0,
            drawn_entries: 0,
            error: None,
            loading: false,
        }
    }

    pub(super) fn install(&mut self, result: io::Result<Vec<Entry>>) {
        self.loading = false;
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
                self.refilter();
            }
            Err(error) => {
                self.entries.clear();
                self.visible.clear();
                self.selected = None;
                self.offset = 0;
                self.error = Some(error.to_string());
            }
        }
    }

    pub(super) fn refilter(&mut self) {
        let filter = self.saved.filter.to_lowercase();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, row)| self.saved.hidden || !row.hidden)
            .filter(|(_, row)| row.folded.contains(&filter))
            .map(|(index, _)| index)
            .collect();
        let wanted = self.saved.selected.as_ref().and_then(|saved| {
            self.visible
                .iter()
                .position(|index| &self.entries[*index].name == saved)
        });
        if self.visible.is_empty() {
            self.selected = None;
            self.offset = 0;
        } else {
            self.pick(wanted.unwrap_or(0));
        }
    }

    pub(super) fn at(&self, index: usize) -> Option<&Entry> {
        self.visible.get(index).map(|index| &self.entries[*index])
    }

    pub(super) fn count(&self) -> usize {
        self.visible.len()
    }

    pub(super) fn pick(&mut self, index: usize) {
        if self.visible.is_empty() {
            return;
        }
        let index = index.min(self.visible.len() - 1);
        self.selected = Some(index);
        self.saved.selected = self.at(index).map(|entry| entry.name.clone());
        self.offset = self
            .offset
            .clamp((index + 1).saturating_sub(self.page), index);
    }

    pub(super) fn step(&mut self, delta: isize) {
        self.pick(
            self.selected
                .unwrap_or_default()
                .saturating_add_signed(delta),
        );
    }

    pub(super) fn path(&self) -> Option<PathBuf> {
        self.selected
            .and_then(|index| self.at(index))
            .map(|entry| self.saved.folder.join(&entry.name))
    }
}

pub(super) fn scan(folder: &Path, generation: &AtomicU64, request: u64) -> io::Result<Vec<Entry>> {
    let _local = paneflow_git::shares::refuse_indirect_shares(folder).map_err(io::Error::other)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        if request != generation.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => FileKind::Link,
            Ok(kind) if kind.is_dir() => FileKind::Folder,
            Ok(kind) if kind.is_file() => FileKind::File,
            _ => FileKind::Other,
        };
        let metadata = entry.metadata().ok();
        entries.push(Entry {
            kind,
            bytes: metadata.as_ref().map(std::fs::Metadata::len),
            modified: metadata.and_then(|metadata| metadata.modified().ok()),
            hidden: text.starts_with('.'),
            folded: text.to_lowercase(),
            name,
        });
    }
    entries.sort_unstable_by(|a, b| {
        (!a.folder(), &a.folded, &a.name).cmp(&(!b.folder(), &b.folded, &b.name))
    });
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_listing_has_a_bounded_view_and_keeps_the_named_selection() {
        let root = tempfile::tempdir().unwrap();
        let mut list = Listing::new(Saved {
            folder: root.path().to_owned(),
            selected: Some(OsString::from("entry 40000")),
            hidden: false,
            filter: String::new(),
        });
        list.page = 20;
        let entries = (0..50_000)
            .map(|index| {
                let name = format!("entry {index:05}");
                Entry {
                    name: OsString::from(&name),
                    folded: name,
                    kind: FileKind::File,
                    bytes: None,
                    modified: None,
                    hidden: false,
                }
            })
            .collect();
        list.install(Ok(entries));
        assert_eq!(list.selected, Some(40_000));
        assert_eq!(list.offset, 39_981);
        list.saved.filter = "ENTRY 400".into();
        list.refilter();
        assert_eq!(list.count(), 100);
        assert_eq!(list.at(0).unwrap().name, "entry 40000");
    }

    #[test]
    fn a_missing_folder_can_be_left_without_reading_it_again() {
        let root = tempfile::tempdir().unwrap();
        let gone = root.path().join("gone");
        let generation = AtomicU64::new(1);
        let mut list = Listing::new(Saved {
            folder: gone.clone(),
            selected: None,
            hidden: false,
            filter: String::new(),
        });
        list.install(scan(&gone, &generation, 1));
        assert!(list.error.is_some());
        fs::write(root.path().join("my file"), b"").unwrap();
        list.saved.folder = root.path().to_owned();
        list.install(scan(root.path(), &generation, 1));
        assert!(list.error.is_none());
        assert_eq!(list.path(), Some(root.path().join("my file")));
    }

    #[test]
    fn a_cancelled_read_does_not_finish_the_listing() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("entry"), b"").unwrap();
        let generation = AtomicU64::new(2);
        assert!(matches!(
            scan(root.path(), &generation, 1),
            Err(error) if error.kind() == io::ErrorKind::Interrupted
        ));
    }
}
