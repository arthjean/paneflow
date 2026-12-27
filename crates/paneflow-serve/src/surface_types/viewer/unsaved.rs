use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use paneflow_files::{Arrived, Closed, Inventory, Problem, Reason, RetainedFile, RetainedFolder};
use paneflow_home::held::Folder;
use serde::{Deserialize, Serialize};

use super::keeping::Missing;
use super::space::{Space, Stored};
use super::{Item, MAX_DROP, MAX_STORED, Received, ReceivedContent, lock};

const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const LARGEST_NOTE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Note {
    pub(super) id: String,
    surface: Option<u64>,
    received_at: u64,
    pub(super) item: Item,
    pub(super) arrived: u64,
    name: Option<String>,
    seal: Option<String>,
    folder: Option<Inventory>,
}

pub(super) enum Left {
    Nothing,
    Gone(Box<Note>),
    Waiting(String),
    Found(Box<(Note, Received)>),
}

#[derive(Default)]
pub(super) struct Checks {
    pub(super) damaged: Missing,
    pub(super) uncheckable: u64,
    waiting: Vec<Arrived>,
}

impl Checks {
    pub(super) fn done_before(damaged: Missing, uncheckable: u64) -> Self {
        Self {
            damaged,
            uncheckable,
            waiting: Vec::new(),
        }
    }

    fn of(note: &Note) -> Self {
        let (entries, mut waiting) = match &note.folder {
            Some(folder) => (folder.entries, folder.named.clone()),
            None => {
                let file = Arrived {
                    path: note.name.clone().unwrap_or_default(),
                    size: Some(note.arrived),
                    seal: note.seal.clone(),
                };
                (1, vec![file])
            }
        };
        waiting.retain(|arrived| arrived.size.is_none() || arrived.seal.is_some());
        Self {
            damaged: Missing::default(),
            uncheckable: entries
                .min(paneflow_files::MOST_ENTRIES)
                .saturating_sub(waiting.len() as u64),
            waiting,
        }
    }
}

fn is_inside(path: &str, folder: &str) -> bool {
    path.split('/').next() == Some(folder)
        && path
            .split('/')
            .all(|part| paneflow_files::check_name(part).is_ok())
}

impl Note {
    pub(super) fn of(surface: u64, item: &Item, received: &Received) -> Option<Self> {
        let (name, seal, folder) = match &received.content {
            ReceivedContent::Folder(folder) => (
                folder.path.file_name()?.to_str()?.to_owned(),
                None,
                Some(folder.inventory.clone()),
            ),
            ReceivedContent::File { temporary, .. } => {
                let file = temporary.as_ref()?;
                (file.name.clone(), file.seal.clone(), None)
            }
            ReceivedContent::Inline(_) | ReceivedContent::Gone => return None,
        };
        Some(Self {
            id: received.staging()?.id().to_owned(),
            surface: Some(surface),
            received_at: seconds_now(),
            item: item.clone(),
            arrived: received.arrived,
            name: Some(name),
            seal,
            folder,
        })
    }

    fn read(path: &Path, surface: u64) -> io::Result<Option<Self>> {
        let told = std::fs::symlink_metadata(path)?;
        if !told.is_file() || told.len() > LARGEST_NOTE {
            return Ok(None);
        }
        let note = serde_json::from_slice::<Self>(&std::fs::read(path)?).ok();
        let note = note.filter(|note| note.surface.is_none_or(|noted| noted == surface));
        Ok(note.map(|mut note| {
            if let Some(folder) = &mut note.folder {
                let first = folder.named.first();
                let root = first.and_then(|root| root.path.split('/').next());
                let name = note
                    .name
                    .get_or_insert_with(|| root.unwrap_or_default().into());
                folder
                    .named
                    .retain(|arrived| is_inside(&arrived.path, name));
            }
            note
        }))
    }

    fn name_in(&self, home: &Path, journal: &Path) -> Result<Option<String>, Problem> {
        if self.name.is_some() {
            return Ok(self.name.clone());
        }
        let Some(staging) = Closed::left_in(home, journal, &self.id)? else {
            return Ok(None);
        };
        let mut names = staging.names()?;
        if let Some(at) = names.iter().position(|name| name == self.item.title()) {
            names.swap(0, at);
            names.truncate(1);
        }
        if names.len() > 1 {
            return Err(Problem::new(Reason::Changed, "several files are there"));
        }
        Ok(names.pop().and_then(|name| name.into_string().ok()))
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
        let Ok((mut notes, all_are_read)) = unsaved.notes().inspect_err(|error| {
            log::warn!("paneflow-serve: received content is left as it is: {error}");
        }) else {
            return (unsaved, Vec::new());
        };
        notes.sort_by_key(|(_, note)| std::cmp::Reverse(note.received_at));
        let mut kept = HashSet::new();
        let mut size = 0_u64;
        for (surface, note) in notes {
            let with_it = size.saturating_add(note.arrived);
            if note.is_too_old() || note.arrived > MAX_DROP || with_it > MAX_STORED {
                unsaved.give_up(surface, &note);
            } else {
                size = with_it;
                kept.insert(note.id);
            }
        }
        if !all_are_read {
            return (unsaved, Vec::new());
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

    fn names(&self) -> io::Result<Vec<OsString>> {
        match std::fs::read_dir(self.notes_folder()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            entries => entries?.map(|entry| Ok(entry?.file_name())).collect(),
        }
    }

    fn notes(&self) -> io::Result<(Vec<(u64, Note)>, bool)> {
        let mut notes = Vec::new();
        let mut all_are_read = true;
        for name in self.names()? {
            let Some(name) = name.to_str() else {
                continue;
            };
            if paneflow_home::writer_of_a_temporary(name).is_some() {
                let _ = std::fs::remove_file(self.notes_folder().join(name));
                continue;
            }
            let Some(surface) = surface_in(name) else {
                continue;
            };
            match self.note(surface) {
                Ok(note) => notes.extend(note.map(|note| (surface, note))),
                Err(error) => {
                    all_are_read = false;
                    log::warn!(
                        "paneflow-serve: the note of what surface {surface} received is not read: {error}"
                    );
                }
            }
        }
        Ok((notes, all_are_read))
    }

    pub(super) fn note(&self, surface: u64) -> io::Result<Option<Note>> {
        match Note::read(&self.path_of(surface), surface) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Ok(None) => {
                log::warn!(
                    "paneflow-serve: the note of what surface {surface} received is damaged"
                );
                self.forget(surface);
                lock(&self.lost).insert(
                    surface,
                    "What could not be saved of the last received item is no longer kept.".into(),
                );
                Ok(None)
            }
            read => read,
        }
    }

    pub(super) fn keep_only(&self, held: &dyn Fn() -> HashSet<u64>) {
        let noted: Vec<u64> = self
            .names()
            .unwrap_or_default()
            .iter()
            .filter_map(|name| surface_in(name.to_str()?))
            .collect();
        if noted.is_empty() {
            return;
        }
        let held = held();
        for surface in noted {
            if !held.contains(&surface) {
                self.discard(surface);
            }
        }
    }

    pub(super) fn discard(&self, surface: u64) {
        let note = self.note(surface).ok().flatten();
        self.forget(surface);
        if let Some(note) = note {
            self.delete(&note);
        }
    }

    pub(super) fn delete(&self, note: &Note) {
        match Closed::left_in(&self.home, &self.journal(), &note.id) {
            Ok(None) => {}
            Ok(Some(left)) => {
                left.stay(false);
                let _ = std::thread::Builder::new()
                    .name("paneflow-viewer-sweep".into())
                    .spawn(move || drop(left));
            }
            Err(error) => {
                log::warn!("paneflow-serve: a received content is deleted later: {error}");
            }
        }
    }

    pub(super) fn sync(&self) -> io::Result<()> {
        Folder::led_to(&self.notes_folder())?.sync()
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

    pub(super) fn left(&self, surface: u64, stored: &Arc<Stored>) -> Left {
        let waiting = |what: &str, error: &dyn std::fmt::Display| {
            log::warn!("paneflow-serve: what surface {surface} received is not opened: {error}");
            Left::Waiting(format!(
                "The received {what} cannot be opened yet; it is kept and tried again."
            ))
        };
        let note = match self.note(surface) {
            Ok(Some(note)) => note,
            Ok(None) => return Left::Nothing,
            Err(error) => return waiting("item", &error),
        };
        let title = format!("{:?}", note.item.title());
        let content = match self.content(&note) {
            Ok(Some(content)) => content,
            Ok(None) => return Left::Gone(Box::new(note)),
            Err(error) => return waiting(&title, &error),
        };
        let space = match Space::take(stored, note.arrived, 0) {
            Ok(space) => space,
            Err(error) => return waiting(&title, &error.message),
        };
        let received = Received {
            checks: Mutex::new(Checks::of(&note)),
            ..Received::of(content, Arc::new(space), note.arrived)
        };
        received.check();
        Left::Found(Box::new((note, received)))
    }

    fn content(&self, note: &Note) -> Result<Option<ReceivedContent>, Problem> {
        let (home, journal) = (&self.home, self.journal());
        let Some(name) = note.name_in(home, &journal)? else {
            return Ok(None);
        };
        if let Some(inventory) = &note.folder {
            let folder =
                RetainedFolder::left_in(home, &journal, &note.id, &name, inventory.clone())?;
            return Ok(folder.map(ReceivedContent::Folder));
        }
        let seal = note.seal.clone();
        let Some(retained) = RetainedFile::left_in(home, &journal, &note.id, name, seal)? else {
            return Ok(None);
        };
        let file = retained.file.try_clone();
        Ok(Some(ReceivedContent::File {
            file: Mutex::new(file.map_err(|error| Problem::of(&error, "it"))?),
            temporary: Some(retained),
        }))
    }
}

fn surface_in(name: &str) -> Option<u64> {
    let surface: u64 = name.parse().ok()?;
    (surface.to_string() == name).then_some(surface)
}

fn seal_of_file(file: &Mutex<File>, length: u64) -> io::Result<String> {
    let mut file = lock(file);
    if file.metadata()?.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    file.seek(SeekFrom::Start(0))?;
    paneflow_files::seal_of((&mut *file).take(length))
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

    pub(super) fn check(&self) -> bool {
        let mut waiting = std::mem::take(&mut lock(&self.checks).waiting);
        if waiting.is_empty() {
            return false;
        }
        let changed = match &self.content {
            ReceivedContent::Folder(folder) => folder.find_changed(&mut waiting),
            ReceivedContent::File { file, .. } => match seal_of_file(file, self.arrived) {
                Ok(seal) => waiting
                    .drain(..)
                    .filter(|arrived| arrived.seal.as_ref() != Some(&seal))
                    .map(|arrived| arrived.path)
                    .collect(),
                Err(_) => Vec::new(),
            },
            ReceivedContent::Inline(_) | ReceivedContent::Gone => Vec::new(),
        };
        let mut checks = lock(&self.checks);
        checks.waiting = waiting;
        for path in &changed {
            checks.damaged.add(path);
        }
        !changed.is_empty()
    }

    pub(super) fn sync_once(&self, unsaved: &Unsaved) {
        let Some(staging) = self.staging().filter(|staging| staging.stays()) else {
            return;
        };
        if self.is_synced.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Err(error) = staging.sync().and_then(|_| unsaved.sync()) {
            log::warn!("paneflow-serve: a received content is not synced: {error}");
        }
    }
}
