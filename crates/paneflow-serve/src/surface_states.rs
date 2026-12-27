use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use paneflow_home::held::{Folder, Held};
use serde::{Deserialize, Serialize};

use crate::registry::ServeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatePart {
    Session,
    Contents,
}

impl StatePart {
    const ALL: [Self; 2] = [Self::Session, Self::Contents];

    pub fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Contents => "contents",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.name() == name)
    }
}

pub type StateKey = (u64, StatePart);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SavedCopy {
    surface: u64,
    part: StatePart,
    version: u64,
}

type Version = Arc<Mutex<Option<u64>>>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotSaved {
    #[error("{0}")]
    ForNow(String),
    #[error("{0}")]
    Refused(String),
}

impl From<String> for NotSaved {
    fn from(error: String) -> Self {
        Self::ForNow(error)
    }
}

impl From<io::Error> for NotSaved {
    fn from(error: io::Error) -> Self {
        Self::ForNow(error.to_string())
    }
}

impl From<ServeError> for NotSaved {
    fn from(error: ServeError) -> Self {
        Self::Refused(error.message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unnamed {
    Removed,
    Kept,
    KeptUnread,
}

pub struct SurfaceStates {
    storage: io::Result<SnapshotStorage>,
    unnamed: Unnamed,
    spared: Option<BTreeSet<SavedCopy>>,
    versions: Mutex<BTreeMap<StateKey, Version>>,
}

struct SnapshotStorage {
    home: Folder,
    ancestors: PathBuf,
    name: OsString,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn remove(parent: &Folder, name: &OsStr) {
    let removed = parent.kind_of(name).and_then(|kind| match kind {
        Some(Held::Folder) => parent.delete_whole_named_on_same_mount(name),
        Some(Held::Other) => parent.delete_file(name),
        None => Ok(()),
    });
    if let Err(error) = removed
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "paneflow-serve: {} is removed at a later start: {error}",
            parent.path().join(name).display()
        );
    }
}

fn open_child(parent: &Folder, name: &OsStr, create: bool) -> io::Result<Folder> {
    match parent.folder_on_same_mount(name) {
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            match parent.new_private_folder(name) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
                _ => parent.folder_on_same_mount(name),
            }
        }
        opened => opened,
    }
}

impl SnapshotStorage {
    fn at(home: &Path, path: &Path) -> io::Result<Self> {
        let relative = path
            .strip_prefix(home)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let (Some(ancestors), Some(name)) = (relative.parent(), relative.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        Ok(Self {
            home: Folder::at(&home.canonicalize()?)?,
            ancestors: ancestors.to_path_buf(),
            name: name.to_os_string(),
        })
    }

    fn open(&self, create: bool) -> io::Result<(Option<Folder>, Folder)> {
        let mut parent = None;
        for ancestor in self.ancestors.components() {
            let Component::Normal(ancestor) = ancestor else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            parent = Some(
                parent
                    .as_ref()
                    .unwrap_or(&self.home)
                    .folder_on_same_mount(ancestor)?,
            );
        }
        let root = open_child(parent.as_ref().unwrap_or(&self.home), &self.name, create)?;
        Ok((parent, root))
    }
}

fn missing<T>(opened: io::Result<T>) -> io::Result<Option<T>> {
    match opened {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        opened => opened.map(Some),
    }
}

pub fn copies_in(home: &Path, root: &Path) -> io::Result<BTreeSet<SavedCopy>> {
    let mut found = BTreeSet::new();
    let Some(storage) = missing(SnapshotStorage::at(home, root))? else {
        return Ok(found);
    };
    let Some((_, root)) = missing(storage.open(false))? else {
        return Ok(found);
    };
    for name in root.names()? {
        let Some(surface) = number_in(&name) else {
            continue;
        };
        let Some(folder) = missing(root.folder_on_same_mount(&name))? else {
            continue;
        };
        for part in StatePart::ALL {
            let Some(versions) = missing(folder.folder_on_same_mount(OsStr::new(part.name())))?
            else {
                continue;
            };
            found.extend(
                versions
                    .names()?
                    .into_iter()
                    .filter_map(|saved| number_in(&saved))
                    .map(|version| SavedCopy {
                        surface,
                        part,
                        version,
                    }),
            );
        }
    }
    Ok(found)
}

fn number_in(name: &OsStr) -> Option<u64> {
    let text = name.to_str()?;
    let number: u64 = text.parse().ok()?;
    (number.to_string() == text).then_some(number)
}

fn make_durable(folder: &Folder) -> io::Result<()> {
    for entry in folder.names()? {
        match folder.kind_of(&entry)? {
            Some(Held::Folder) => make_durable(&folder.folder_on_same_mount(&entry)?)?,
            Some(Held::Other) => folder.sync_file(&entry)?,
            None => {}
        }
    }
    folder.sync()
}

impl SurfaceStates {
    pub fn open(
        home: &Path,
        root: &Path,
        named: &BTreeMap<StateKey, u64>,
        unnamed: Unnamed,
        spared: Option<BTreeSet<SavedCopy>>,
    ) -> Self {
        let states = Self {
            storage: SnapshotStorage::at(home, root),
            unnamed,
            spared,
            versions: Mutex::default(),
        };
        let mut found = BTreeMap::new();
        for (&key, &version) in named {
            let opened = states.open_version(key, version);
            if !matches!(opened, Err(ref error) if error.kind() == io::ErrorKind::NotFound) {
                found.insert(key, version);
            } else {
                log::warn!(
                    "paneflow-serve: the saved {} of surface {} is missing",
                    key.1.name(),
                    key.0
                );
            }
        }
        if unnamed == Unnamed::Removed
            && let Err(error) = states.remove_all_but(&found)
        {
            log::warn!("paneflow-serve: unused saved copies are kept: {error}");
        }
        *lock(&states.versions) = found
            .into_iter()
            .map(|(key, version)| (key, Arc::new(Mutex::new(Some(version)))))
            .collect();
        states
    }

    fn remove_all_but(&self, named: &BTreeMap<StateKey, u64>) -> io::Result<()> {
        let Some((_, root)) = missing(self.storage().and_then(|storage| storage.open(false)))?
        else {
            return Ok(());
        };
        let kept = |error: &io::Error| {
            log::warn!("paneflow-serve: unread saved copies are kept: {error}");
        };
        for surface in root.names()? {
            let id = number_in(&surface);
            if !id.is_some_and(|id| named.keys().any(|(known, _)| *known == id)) {
                remove(&root, &surface);
                continue;
            }
            let Ok(surface) = root.folder_on_same_mount(&surface).inspect_err(kept) else {
                continue;
            };
            let Ok(parts) = surface.names().inspect_err(kept) else {
                continue;
            };
            for part in parts {
                let version = id
                    .zip(part.to_str().and_then(StatePart::named))
                    .and_then(|key| named.get(&key));
                let Some(version) = version else {
                    remove(&surface, &part);
                    continue;
                };
                let Ok(part) = surface.folder_on_same_mount(&part).inspect_err(kept) else {
                    continue;
                };
                let Ok(versions) = part.names().inspect_err(kept) else {
                    continue;
                };
                for saved in versions {
                    if number_in(&saved) != Some(*version) {
                        remove(&part, &saved);
                    }
                }
            }
        }
        Ok(())
    }

    fn storage(&self) -> io::Result<&SnapshotStorage> {
        self.storage
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))
    }

    fn open_version(&self, (surface, part): StateKey, version: u64) -> io::Result<Folder> {
        let (_, root) = self.storage()?.open(false)?;
        root.folder_on_same_mount(OsStr::new(&surface.to_string()))?
            .folder_on_same_mount(OsStr::new(part.name()))?
            .folder_on_same_mount(OsStr::new(&version.to_string()))
    }

    fn remove_unless_spared(&self, parent: &Folder, key: StateKey, version: u64) {
        let (surface, part) = key;
        let copy = SavedCopy {
            surface,
            part,
            version,
        };
        if self
            .spared
            .as_ref()
            .is_some_and(|spared| !spared.contains(&copy))
        {
            remove(parent, OsStr::new(&version.to_string()));
        }
    }

    pub fn saved(&self, key: StateKey) -> io::Result<Option<Folder>> {
        let Some(version) = lock(&self.versions).get(&key).cloned() else {
            return Ok(None);
        };
        lock(&version)
            .map(|version| self.open_version(key, version))
            .transpose()
    }

    pub fn save(
        &self,
        key: StateKey,
        write: impl FnOnce(Arc<Folder>) -> Result<bool, NotSaved>,
        name: impl FnOnce(u64) -> Result<(), NotSaved>,
    ) -> Result<bool, NotSaved> {
        let entry = Arc::clone(lock(&self.versions).entry(key).or_default());
        let mut current = lock(&entry);
        let storage = self
            .storage()
            .map_err(|error| NotSaved::Refused(error.to_string()))?;
        let (parent, root) = storage.open(true)?;
        let parent = parent.as_ref().unwrap_or(&storage.home);
        let surface = open_child(&root, OsStr::new(&key.0.to_string()), true)?;
        let part = open_child(&surface, OsStr::new(key.1.name()), true)?;
        let on_disk = part
            .names()?
            .iter()
            .filter_map(|saved| number_in(saved))
            .max();
        if self.unnamed == Unnamed::KeptUnread && current.is_none() && on_disk.is_some() {
            return Err(NotSaved::Refused(
                "the copy saved before was not read, so it is kept as it is".into(),
            ));
        }
        let next = on_disk
            .max(*current)
            .map_or(Some(1), |last| last.checked_add(1))
            .ok_or_else(|| NotSaved::Refused("the saved versions are exhausted".into()))?;
        let next_name = next.to_string();
        let next_name = OsStr::new(&next_name);
        let folder = Arc::new(part.new_private_folder(next_name)?);
        let written = write(Arc::clone(&folder)).and_then(|kept| {
            if kept {
                make_durable(&folder)?;
                [&part, &surface, &root, parent]
                    .into_iter()
                    .try_for_each(Folder::sync)?;
                name(next)?;
            }
            Ok(kept)
        });
        if !matches!(written, Ok(true)) {
            drop(folder);
            remove(&part, next_name);
            return written;
        }
        if let Some(previous) = current.replace(next) {
            self.remove_unless_spared(&part, key, previous);
        }
        Ok(true)
    }

    pub fn removes_unnamed(&self) -> bool {
        self.unnamed == Unnamed::Removed
    }

    pub fn known(&self) -> HashSet<u64> {
        lock(&self.versions)
            .keys()
            .map(|(surface, _)| *surface)
            .collect()
    }

    pub fn forget(&self, surface: u64) {
        let gone: Vec<(StateKey, Version)> = {
            let mut versions = lock(&self.versions);
            StatePart::ALL
                .into_iter()
                .filter_map(|part| versions.remove_entry(&(surface, part)))
                .collect()
        };
        let ended: Vec<_> = gone
            .iter()
            .map(|(key, version)| (*key, lock(version)))
            .collect();
        let opened = self.storage().and_then(|storage| storage.open(false));
        let Ok(Some((_, root))) = missing(opened) else {
            return;
        };
        let surface = surface.to_string();
        let surface = OsStr::new(&surface);
        if self.unnamed == Unnamed::Removed {
            return remove(&root, surface);
        }
        let Ok(folder) = root.folder_on_same_mount(surface) else {
            return;
        };
        for (key, version) in &ended {
            if let Some(version) = **version
                && let Ok(part) = folder.folder_on_same_mount(OsStr::new(key.1.name()))
            {
                self.remove_unless_spared(&part, *key, version);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: StateKey = (7, StatePart::Contents);

    fn write(text: &'static str) -> impl FnOnce(Arc<Folder>) -> Result<bool, NotSaved> {
        move |folder| {
            let folder = folder.path();
            std::fs::create_dir(folder.join("more")).unwrap();
            std::fs::write(folder.join("a"), text).unwrap();
            std::fs::write(folder.join("more").join("b"), text).unwrap();
            Ok(true)
        }
    }

    fn read(states: &SurfaceStates) -> Option<(String, String)> {
        let folder = states.saved(KEY).unwrap()?;
        let folder = folder.path();
        Some((
            std::fs::read_to_string(folder.join("a")).unwrap(),
            std::fs::read_to_string(folder.join("more").join("b")).unwrap(),
        ))
    }

    fn both(text: &str) -> Option<(String, String)> {
        Some((text.into(), text.into()))
    }

    fn files_under(folder: &Path) -> usize {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .map(|entry| {
                if entry.is_dir() {
                    files_under(&entry)
                } else {
                    1
                }
            })
            .sum()
    }

    #[test]
    fn a_save_that_does_not_finish_leaves_the_one_before() {
        let home = tempfile::tempdir().unwrap();
        let states = SurfaceStates::open(
            home.path(),
            &home.path().join("surfaces"),
            &BTreeMap::new(),
            Unnamed::Removed,
            Some(BTreeSet::new()),
        );
        assert_eq!(read(&states), None);
        assert_eq!(states.save(KEY, write("one"), |_| Ok(())), Ok(true));
        assert_eq!(read(&states), both("one"));

        let stopped = NotSaved::Refused("stopped".into());
        let refused = states.save(
            KEY,
            |folder| {
                write("half")(folder).unwrap();
                Err(stopped.clone())
            },
            |_| panic!("an unfinished version is never named"),
        );
        assert_eq!(refused, Err(stopped));
        let full = NotSaved::ForNow("the disk is full".into());
        assert_eq!(
            states.save(KEY, write("two"), |_| Err(full.clone())),
            Err(full)
        );
        assert_eq!(states.save(KEY, |_| Ok(false), |_| Ok(())), Ok(false));
        assert_eq!(read(&states), both("one"));
        assert_eq!(files_under(home.path()), 2);

        assert_eq!(states.save(KEY, write("three"), |_| Ok(())), Ok(true));
        assert_eq!(read(&states), both("three"));
        assert_eq!(files_under(home.path()), 2);
        states.forget(KEY.0);
        assert_eq!(read(&states), None);
        assert_eq!(files_under(home.path()), 0);
    }

    #[test]
    fn surfaces_saved_at_once_in_a_new_home_are_all_saved() {
        const AT_ONCE: u64 = 16;
        for _ in 0..20 {
            let home = tempfile::tempdir().unwrap();
            let states = SurfaceStates::open(
                home.path(),
                &home.path().join("surfaces"),
                &BTreeMap::new(),
                Unnamed::Removed,
                Some(BTreeSet::new()),
            );
            let together = std::sync::Barrier::new(usize::try_from(AT_ONCE * 2).unwrap());
            let saved: Vec<_> = std::thread::scope(|scope| {
                let saves: Vec<_> = (0..AT_ONCE)
                    .flat_map(|surface| StatePart::ALL.map(|part| (surface, part)))
                    .map(|key| {
                        let (states, together) = (&states, &together);
                        scope.spawn(move || {
                            together.wait();
                            states.save(key, write("kept"), |_| Ok(()))
                        })
                    })
                    .collect();
                saves.into_iter().map(|save| save.join().unwrap()).collect()
            });
            assert!(saved.iter().all(|saved| *saved == Ok(true)), "{saved:?}");
        }
    }

    #[test]
    fn an_opening_removes_what_nothing_names_unless_another_layout_may_need_it() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("surfaces");
        let open = |named: &_, unnamed| {
            SurfaceStates::open(home.path(), &root, named, unnamed, Some(BTreeSet::new()))
        };
        let mut named = 0;
        {
            let states = open(&BTreeMap::new(), Unnamed::Removed);
            states
                .save(KEY, write("valid"), |version| {
                    named = version;
                    Ok(())
                })
                .unwrap();
        }
        for stray in ["7/contents/9", "7/session/1", "7/odd", "8/contents/1"] {
            std::fs::create_dir_all(root.join(stray)).unwrap();
            std::fs::write(root.join(stray).join("a"), "stray").unwrap();
        }
        std::fs::write(root.join("file"), "stray").unwrap();
        let names = BTreeMap::from([(KEY, named), ((9, StatePart::Session), 4)]);
        let kept = open(&names, Unnamed::Kept);
        assert_eq!((read(&kept), files_under(&root)), (both("valid"), 7));
        assert_eq!(kept.known(), HashSet::from([KEY.0]));
        let cleaned = open(&names, Unnamed::Removed);
        assert_eq!((read(&cleaned), files_under(&root)), (both("valid"), 2));
    }

    #[test]
    fn a_saved_layout_inventory_rejects_a_link_in_place_of_its_storage() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("surfaces");
        let separate = home.path().join("separate");
        std::fs::create_dir(&separate).unwrap();
        paneflow_home::links::link_directory(&separate, &root).unwrap();
        let found = copies_in(home.path(), &root);
        paneflow_home::links::unlink_directory(&root).unwrap();
        assert!(found.is_err(), "{found:?}");
    }

    #[test]
    fn snapshot_storage_uses_the_chosen_home_and_checks_its_subdirectories() {
        let directory = tempfile::tempdir().unwrap();
        let actual = directory.path().join("actual");
        let chosen = directory.path().join("chosen");
        let separate = directory.path().join("separate");
        let internal = actual.join("internal");
        std::fs::create_dir_all(actual.join("surfaces")).unwrap();
        std::fs::create_dir_all(separate.join("surfaces")).unwrap();
        paneflow_home::links::link_directory(&actual, &chosen).unwrap();
        paneflow_home::links::link_directory(&separate, &internal).unwrap();

        let selected = copies_in(&chosen, &chosen.join("surfaces"));
        let refused = copies_in(&chosen, &chosen.join("internal/surfaces"));

        paneflow_home::links::unlink_directory(&internal).unwrap();
        paneflow_home::links::unlink_directory(&chosen).unwrap();
        assert_eq!(selected.unwrap(), BTreeSet::new());
        assert!(refused.is_err(), "{refused:?}");
    }

    #[test]
    fn a_running_snapshot_store_keeps_the_home_it_opened() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let another = directory.path().join("another");
        let chosen = directory.path().join("chosen");
        std::fs::create_dir(&original).unwrap();
        std::fs::create_dir(&another).unwrap();
        paneflow_home::links::link_directory(&original, &chosen).unwrap();
        let states = SurfaceStates::open(
            &chosen,
            &chosen.join("surfaces"),
            &BTreeMap::new(),
            Unnamed::Removed,
            Some(BTreeSet::new()),
        );

        paneflow_home::links::unlink_directory(&chosen).unwrap();
        paneflow_home::links::link_directory(&another, &chosen).unwrap();
        let saved = states.save(KEY, write("one"), |_| Ok(()));

        paneflow_home::links::unlink_directory(&chosen).unwrap();
        assert_eq!(saved, Ok(true));
        assert!(original.join("surfaces/7/contents/1/a").is_file());
        assert!(!another.join("surfaces").exists());
        assert_eq!(read(&states), both("one"));
    }
}
