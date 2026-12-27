use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use paneflow_files::{Closed, Inventory, RetainedFile, RetainedFolder};
use serde::{Deserialize, Serialize};

use super::{Item, MAX_DROP, MAX_STORED, Received, ReceivedContent, lock};

const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const LARGEST_NOTE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Note {
    pub(super) id: String,
    received_at: u64,
    pub(super) item: Item,
    pub(super) arrived: u64,
    folder: Option<Inventory>,
}

impl Note {
    pub(super) fn of(item: &Item, received: &Received) -> Option<Self> {
        Some(Self {
            id: received.staging()?.id().to_owned(),
            received_at: seconds_now(),
            item: item.clone(),
            arrived: received.arrived,
            folder: match &received.content {
                ReceivedContent::Folder(folder) => Some(folder.inventory.clone()),
                _ => None,
            },
        })
    }

    fn is_too_old(&self) -> bool {
        seconds_now().saturating_sub(self.received_at) > KEPT_FOR.as_secs()
    }

    fn lost(&self) -> String {
        format!(
            "What could not be saved of the received {:?} is no longer kept.",
            self.item.title()
        )
    }
}

fn seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) struct Unsaved {
    home: PathBuf,
    lost: Mutex<HashMap<u64, String>>,
}

impl Unsaved {
    pub(super) fn open(home: &Path) -> (Self, Vec<PathBuf>) {
        let unsaved = Self {
            home: home.to_owned(),
            lost: Mutex::default(),
        };
        let staged = paneflow_files::left_behind(&unsaved.journal());
        let Ok(mut notes) = unsaved.notes().inspect_err(|error| {
            log::warn!("paneflow-serve: received content is left as it is: {error}");
        }) else {
            return (unsaved, Vec::new());
        };
        notes.sort_by_key(|(_, note)| std::cmp::Reverse(note.received_at));
        let mut kept = HashSet::new();
        let mut size = 0_u64;
        for (surface, note) in notes {
            size = size.saturating_add(note.arrived);
            if note.is_too_old() || note.arrived > MAX_DROP || size > MAX_STORED {
                unsaved.give_up(surface, &note);
            } else {
                kept.insert(note.id);
            }
        }
        let interrupted = staged
            .into_iter()
            .filter(|staged| {
                let id = staged.file_name().and_then(|id| id.to_str());
                id.is_none_or(|id| !kept.contains(id))
            })
            .collect();
        (unsaved, interrupted)
    }

    fn journal(&self) -> PathBuf {
        self.home.join("journal")
    }

    fn notes_folder(&self) -> PathBuf {
        self.home.join("unsaved")
    }

    fn path_of(&self, surface: u64) -> PathBuf {
        self.notes_folder().join(surface.to_string())
    }

    fn notes(&self) -> io::Result<Vec<(u64, Note)>> {
        let entries = match std::fs::read_dir(self.notes_folder()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut notes = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let Some(surface) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            notes.extend(self.note(surface)?.map(|note| (surface, note)));
        }
        Ok(notes)
    }

    pub(super) fn note(&self, surface: u64) -> io::Result<Option<Note>> {
        let path = self.path_of(surface);
        let bytes = match std::fs::metadata(&path).and_then(|told| {
            if told.len() > LARGEST_NOTE {
                return Ok(Vec::new());
            }
            std::fs::read(&path)
        }) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            bytes => bytes?,
        };
        match serde_json::from_slice(&bytes) {
            Ok(note) => Ok(Some(note)),
            Err(error) => {
                log::warn!(
                    "paneflow-serve: the note of what surface {surface} received is damaged: {error}"
                );
                self.forget(surface);
                lock(&self.lost).insert(
                    surface,
                    "What could not be saved of the last received item is no longer kept.".into(),
                );
                Ok(None)
            }
        }
    }

    pub(super) fn write(&self, surface: u64, note: &Note) -> io::Result<()> {
        paneflow_home::create_private_dir_all(&self.notes_folder())?;
        paneflow_home::write_atomically(&self.path_of(surface), &serde_json::to_vec(note)?)
    }

    pub(super) fn forget(&self, surface: u64) {
        if let Err(error) = std::fs::remove_file(self.path_of(surface))
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!("paneflow-serve: a note of surface {surface} stays: {error}");
        }
    }

    pub(super) fn give_up(&self, surface: u64, note: &Note) {
        self.forget(surface);
        lock(&self.lost).insert(surface, note.lost());
    }

    pub(super) fn tell_what_was_lost(&self, surface: u64) -> Option<String> {
        lock(&self.lost).remove(&surface)
    }

    pub(super) fn content(&self, note: &Note) -> Result<Option<ReceivedContent>, String> {
        let journal = self.journal();
        let content = match &note.folder {
            Some(inventory) => {
                RetainedFolder::left_in(&self.home, &journal, &note.id, inventory.clone())
                    .map(|folder| folder.map(ReceivedContent::Folder))
            }
            None => RetainedFile::left_in(&self.home, &journal, &note.id).and_then(|file| {
                file.map(|retained| {
                    let file = retained
                        .file
                        .try_clone()
                        .map_err(|error| paneflow_files::Problem::of(&error, "it"))?;
                    Ok(ReceivedContent::File {
                        file: Mutex::new(file),
                        temporary: Some(retained),
                    })
                })
                .transpose()
            }),
        };
        content.map_err(|problem| problem.message)
    }
}

impl Received {
    pub(super) fn staging(&self) -> Option<&Closed> {
        match &self.content {
            ReceivedContent::File { temporary, .. } => {
                temporary.as_ref().map(|retained| &retained.staging)
            }
            ReceivedContent::Folder(folder) => Some(&folder.staging),
            ReceivedContent::Inline(_) | ReceivedContent::Gone => None,
        }
    }

    pub(super) fn stay(&self, stays: bool) {
        if let Some(staging) = self.staging() {
            staging.stay(stays);
        }
    }
}
