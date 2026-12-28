use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::hash::{DefaultHasher, Hasher as _};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_files::{Arrived, Budget, Failure, Plan, Reason, RetainedFolder};
use paneflow_home::held::Folder;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{MAX_DROP, Received, ReceivedContent, UPLOAD, lock, show_error};
use crate::surface_states::NotSaved;
use crate::surface_types::LeftOut;

const TRIES_BEFORE_IT_IS_LOST: u32 = 10;
const BETWEEN_TWO_TRIES: Duration = Duration::from_secs(20);
const MOST_PATHS: usize = 1_000;
const MOST_TEXT: usize = 256 * 1024;
const NOT_READ: &str = "a part of the received content cannot be read";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Missing {
    paths: Vec<String>,
    total: usize,
    #[serde(skip)]
    known: Vec<Box<[u64]>>,
}

fn steps_to(path: &str) -> Box<[u64]> {
    let mut hasher = DefaultHasher::new();
    let mut steps = Vec::new();
    for part in path.split('/') {
        hasher.write(part.as_bytes());
        hasher.write_u8(b'/');
        steps.push(hasher.finish());
    }
    steps.into()
}

impl Missing {
    pub(super) fn whole(name: &str) -> Self {
        let mut missing = Self::default();
        missing.add(name);
        missing
    }

    pub(super) fn add(&mut self, path: &str) {
        self.total += 1;
        self.known.push(steps_to(path));
        if self.paths.len() < MOST_PATHS
            && self.paths.iter().map(String::len).sum::<usize>() + path.len() <= MOST_TEXT
        {
            self.paths.push(path.to_owned());
        }
    }

    pub(super) fn told_by(failures: &[Failure], failed: u64) -> Self {
        let mut missing = Self::default();
        for failure in failures {
            missing.add(&failure.path);
        }
        let failed = usize::try_from(failed).unwrap_or(usize::MAX);
        missing.total = missing.total.max(failed);
        missing
    }

    pub(super) fn read_back(mut self) -> Self {
        self.known = self.paths.iter().map(|path| steps_to(path)).collect();
        self
    }

    pub(super) fn is_empty(&self) -> bool {
        self.total == 0 && self.paths.is_empty()
    }

    pub(super) fn is_everything(&self) -> bool {
        self.paths.iter().any(|path| !path.contains('/'))
    }

    fn ends(&self) -> HashSet<u64> {
        self.known
            .iter()
            .filter_map(|steps| steps.last().copied())
            .collect()
    }

    const fn only_counted(&self) -> usize {
        self.total.saturating_sub(self.known.len())
    }

    fn is_within(&self, other: &Self) -> bool {
        let ends = other.ends();
        self.only_counted() <= other.only_counted()
            && self
                .known
                .iter()
                .all(|steps| steps.iter().any(|step| ends.contains(step)))
    }

    fn and(&self, other: &Self) -> Self {
        if self.is_empty() {
            return other.clone();
        }
        let mut both = self.clone();
        for path in &other.paths {
            both.add(path);
        }
        both.total += other.unnamed();
        both
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(|path| {
            path.split_once('/')
                .map_or(path.as_str(), |(_, below)| below)
        })
    }

    pub(super) fn unnamed(&self) -> usize {
        self.total.saturating_sub(self.paths.len())
    }
}

type Seal = [u8; 32];

pub(super) struct Sealed<T> {
    inner: T,
    seen: Sha256,
}

impl<T> Sealed<T> {
    pub(super) fn of(inner: T) -> Self {
        Self {
            inner,
            seen: Sha256::new(),
        }
    }

    fn seal(&self) -> Seal {
        self.seen.clone().finalize().into()
    }
}

impl<T: Read> Sealed<T> {
    pub(super) fn read_all(&mut self) -> io::Result<Seal> {
        io::copy(self, &mut io::sink())?;
        Ok(self.seal())
    }
}

impl Sealed<&File> {
    fn start_over(&mut self) -> io::Result<()> {
        self.inner.set_len(0)?;
        self.inner.seek(SeekFrom::Start(0))?;
        self.seen = Sha256::new();
        Ok(())
    }
}

impl<T: Read> Read for Sealed<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.seen.update(&buffer[..count]);
        Ok(count)
    }
}

impl<T: Write> Write for Sealed<T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.seen.update(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    pub(super) missing: Missing,
    pub(super) folder_size: Option<u64>,
    kept: Option<Kept>,
}

pub(super) struct Refused {
    pub(super) why: NotSaved,
    pub(super) unread: Option<Missing>,
}

impl<E: Into<NotSaved>> From<E> for Refused {
    fn from(why: E) -> Self {
        Self {
            why: why.into(),
            unread: None,
        }
    }
}

struct Kept {
    archive: Option<File>,
    length: u64,
    seal: Seal,
    folder_size: Option<u64>,
    missing: Missing,
}

impl Kept {
    fn told(&self) -> Reading {
        Reading {
            missing: self.missing.clone(),
            never_readable: false,
            folder_size: self.folder_size,
        }
    }

    fn copy_to(&self, output: &mut Sealed<&File>) -> io::Result<()> {
        let Some(mut archive) = self.archive.as_ref() else {
            return Ok(());
        };
        archive.seek(SeekFrom::Start(0))?;
        if io::copy(&mut archive.take(self.length), output)? < self.length
            || output.seal() != self.seal
        {
            return Err(io::Error::other("the saved copy is damaged"));
        }
        Ok(())
    }
}

struct Streak {
    missing: Missing,
    tries: u32,
    counted_at: Instant,
    never_readable: bool,
}

#[derive(Default)]
pub(super) struct Keeping {
    kept: Option<Kept>,
    streak: Option<Streak>,
}

impl Keeping {
    pub(super) fn of_a_saved_copy(
        archive: File,
        folder_size: Option<u64>,
        missing: Missing,
        seal: Seal,
    ) -> io::Result<Self> {
        Ok(Self {
            kept: Some(Kept {
                length: archive.metadata()?.len(),
                archive: Some(archive),
                seal,
                folder_size,
                missing,
            }),
            streak: None,
        })
    }

    fn seems_lost(&mut self, missing: &Missing, never_readable: bool, now: Instant) -> bool {
        let streak = match self.streak.take() {
            Some(before) if missing.is_within(&before.missing) => {
                let counts = now.saturating_duration_since(before.counted_at) >= BETWEEN_TWO_TRIES;
                Streak {
                    missing: missing.clone(),
                    tries: before.tries + u32::from(counts),
                    counted_at: if counts { now } else { before.counted_at },
                    never_readable: never_readable || before.never_readable,
                }
            }
            _ => Streak {
                missing: missing.clone(),
                tries: 1,
                counted_at: now,
                never_readable,
            },
        };
        let lost = streak.never_readable || streak.tries >= TRIES_BEFORE_IT_IS_LOST;
        self.streak = Some(streak);
        lost
    }
}

struct Inside<'a> {
    parent: &'a Path,
    real_folder: String,
}

impl<'a> Inside<'a> {
    fn of(folder: &'a RetainedFolder) -> Self {
        Self {
            parent: folder.path.parent().unwrap_or(&folder.path),
            real_folder: String::new(),
        }
    }

    fn metadata(&mut self, path: &str) -> io::Result<Metadata> {
        let mut parts = path.split('/');
        if parts.any(|part| matches!(part, "" | "." | "..")) {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let (above, _) = path.rsplit_once('/').unwrap_or_default();
        if above != self.real_folder {
            let mut at = self.parent.to_owned();
            for part in above.split('/') {
                at.push(part);
                if !std::fs::symlink_metadata(&at)?.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
            }
            above.clone_into(&mut self.real_folder);
        }
        std::fs::symlink_metadata(self.parent.join(path))
    }
}

fn is_as_it_arrived(inside: &mut Inside, arrived: &Arrived) -> bool {
    match inside.metadata(&arrived.path) {
        Ok(told) => arrived.size.is_none_or(|size| told.len() == size),
        Err(error) => !matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
    }
}

struct Reading {
    missing: Missing,
    never_readable: bool,
    folder_size: Option<u64>,
}

pub(super) struct Keeper<'a> {
    pub(super) budget: &'a Arc<Budget>,
    pub(super) replaces_received: bool,
    pub(super) now: Instant,
}

fn read_file(file: &Mutex<File>, length: u64, output: &mut impl Write) -> io::Result<bool> {
    let mut file = lock(file);
    if file.seek(SeekFrom::Start(0)).is_err() {
        return Ok(false);
    }
    let mut buffer = vec![0; 64 * 1024];
    let mut left = length;
    while left > 0 {
        let wanted = usize::try_from(left).map_or(buffer.len(), |left| left.min(buffer.len()));
        match file.read(&mut buffer[..wanted]) {
            Ok(0) => return Ok(false),
            Ok(count) => {
                output.write_all(&buffer[..count])?;
                left -= count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

impl Keeper<'_> {
    fn read_folder(
        &self,
        folder: &RetainedFolder,
        output: impl Write,
    ) -> Result<Reading, NotSaved> {
        let name = folder
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let everything = Reading {
            missing: Missing::whole(&name),
            never_readable: false,
            folder_size: Some(0),
        };
        let share = self
            .budget
            .share()
            .map_err(|error| NotSaved::ForNow(error.to_string()))?;
        let plan = match Plan::new(std::slice::from_ref(&folder.path), true, share, &|| true) {
            Ok(plan) => plan,
            Err(problem) => match problem.reason {
                Reason::Busy => return Err(NotSaved::ForNow(problem.message)),
                Reason::BadName | Reason::BadPath | Reason::Unsupported => {
                    return Err(NotSaved::Refused(problem.message));
                }
                _ => return Ok(everything),
            },
        };
        let size = plan.totals().size;
        if size > MAX_DROP {
            return Err(show_error("The saved viewer content is too large.").into());
        }
        let mut missing = Missing::default();
        let mut never_readable = true;
        plan.pack_telling(output, |path, problem| {
            missing.add(path);
            never_readable &= matches!(problem.reason, Reason::BadName | Reason::Unsupported);
        })?;
        let inventory = &folder.inventory;
        let told = missing.ends();
        let mut inside = Inside::of(folder);
        for arrived in &inventory.named {
            let is_told = steps_to(&arrived.path)
                .iter()
                .any(|step| told.contains(step));
            if !is_told && !is_as_it_arrived(&mut inside, arrived) {
                missing.add(&arrived.path);
                never_readable = false;
            }
        }
        if inventory.entries > inventory.named.len() as u64 {
            let gone = inventory.entries.saturating_sub(plan.totals().entries);
            let gone = usize::try_from(gone).unwrap_or(usize::MAX);
            let unnamed = gone.saturating_sub(missing.total);
            missing.total += unnamed;
            never_readable &= unnamed == 0;
        }
        if missing.is_everything() {
            return Ok(Reading {
                never_readable,
                ..everything
            });
        }
        Ok(Reading {
            never_readable: never_readable && !missing.is_empty(),
            missing,
            folder_size: Some(size),
        })
    }

    fn is_readable(&self, inside: &mut Inside, path: &str) -> bool {
        let Ok(told) = inside.metadata(path) else {
            return false;
        };
        let path = &inside.parent.join(path);
        if told.is_symlink() {
            return std::fs::read_link(path).is_ok();
        }
        let Ok(share) = self.budget.share() else {
            return false;
        };
        Plan::new(&[PathBuf::from(path)], true, share, &|| true)
            .is_ok_and(|plan| plan.pack(io::sink()).is_ok_and(|failures| failures == 0))
    }
}

impl Received {
    fn read_again(&self, keeper: &Keeper, mut output: impl Write) -> Result<Reading, NotSaved> {
        match &self.content {
            ReceivedContent::Folder(folder) => keeper.read_folder(folder, output),
            ReceivedContent::File { file, .. } => Ok(Reading {
                missing: if read_file(file, self.arrived, &mut output)? {
                    Missing::default()
                } else {
                    Missing::whole("content")
                },
                never_readable: false,
                folder_size: None,
            }),
            ReceivedContent::Inline(bytes) => {
                output.write_all(bytes)?;
                Ok(Reading {
                    missing: Missing::default(),
                    never_readable: false,
                    folder_size: None,
                })
            }
            ReceivedContent::Gone => Ok(Reading {
                missing: Missing::default(),
                never_readable: false,
                folder_size: None,
            }),
        }
    }

    fn some_is_back(&self, keeper: &Keeper, missing: &Missing) -> bool {
        match &self.content {
            ReceivedContent::File { file, .. } => {
                !missing.is_empty()
                    && read_file(file, self.arrived, &mut io::sink()).unwrap_or(false)
            }
            ReceivedContent::Folder(folder) => {
                let mut inside = Inside::of(folder);
                let mut paths = missing.paths.iter();
                missing.unnamed() > 0
                    || paths.any(|path| {
                        let mut named = folder.inventory.named.iter();
                        named
                            .find(|arrived| arrived.path == *path)
                            .is_none_or(|arrived| is_as_it_arrived(&mut inside, arrived))
                            && keeper.is_readable(&mut inside, path)
                    })
            }
            ReceivedContent::Inline(_) | ReceivedContent::Gone => false,
        }
    }

    pub(super) fn keep(&self, keeper: &Keeper, folder: &Folder) -> Result<Prepared, Refused> {
        let created = folder.new_private_file(OsStr::new(UPLOAD))?;
        let mut output = Sealed::of(created.file());
        if matches!(
            self.content,
            ReceivedContent::Inline(_) | ReceivedContent::Gone
        ) {
            self.read_again(keeper, &mut output)?;
            return Ok(Prepared {
                missing: self.gone.clone(),
                folder_size: None,
                kept: None,
            });
        }
        let mut keeping = lock(&self.keeping);
        let mut last_is_readable = keeping.kept.is_some();
        if let Some(last) = &keeping.kept
            && !self.some_is_back(keeper, &last.missing)
        {
            match last.copy_to(&mut output) {
                Ok(()) => return self.prepared(folder, last.told(), &output),
                Err(error) => {
                    log::warn!("paneflow-serve: a saved viewer content is read again: {error}");
                    last_is_readable = false;
                    output.start_over()?;
                }
            }
        }
        let mut reading = self.read_again(keeper, &mut output)?;
        if reading.missing.is_empty() {
            keeping.streak = None;
            return self.prepared(folder, reading, &output);
        }
        let lost = keeping.seems_lost(&reading.missing, reading.never_readable, keeper.now);
        let is_better = keeping
            .kept
            .as_ref()
            .is_some_and(|last| reading.missing.is_within(&last.missing));
        if !is_better {
            if last_is_readable && let Some(last) = &keeping.kept {
                output.start_over()?;
                if last.copy_to(&mut output).is_ok() {
                    return self.prepared(folder, last.told(), &output);
                }
                output.start_over()?;
                let counted = std::mem::take(&mut reading.missing);
                reading = self.read_again(keeper, &mut output)?;
                if !reading.missing.is_within(&counted) {
                    return Err(NotSaved::ForNow(NOT_READ.into()).into());
                }
            }
            let was_whole = match &self.content {
                ReceivedContent::File { temporary, .. } => {
                    temporary.is_none() || keeping.kept.is_some()
                }
                _ => false,
            };
            if was_whole || keeper.replaces_received && !lost {
                let is_new = !was_whole && keeping.kept.is_none();
                return Err(Refused {
                    why: NotSaved::ForNow(NOT_READ.into()),
                    unread: is_new.then(|| self.gone.and(&reading.missing)),
                });
            }
        }
        if reading.missing.is_everything() {
            output.start_over()?;
        }
        self.prepared(folder, reading, &output)
    }

    fn prepared(
        &self,
        folder: &Folder,
        reading: Reading,
        written: &Sealed<&File>,
    ) -> Result<Prepared, Refused> {
        let Reading {
            missing,
            folder_size,
            ..
        } = reading;
        let all_missing = self.gone.and(&missing);
        let archive = if missing.is_everything() {
            None
        } else {
            Some(folder.file(OsStr::new(UPLOAD))?)
        };
        let length = match &archive {
            Some(archive) => archive.metadata()?.len(),
            None => 0,
        };
        Ok(Prepared {
            missing: all_missing,
            folder_size,
            kept: Some(Kept {
                archive,
                length,
                seal: written.seal(),
                folder_size,
                missing,
            }),
        })
    }

    pub(super) fn committed(&self, prepared: Prepared) {
        lock(&self.keeping).kept = prepared.kept;
    }

    pub(super) fn left_out(&self, keeper: &Keeper) -> LeftOut {
        let mut keeping = lock(&self.keeping);
        let missing = match &keeping.kept {
            Some(kept) if !kept.missing.is_empty() => kept.missing.clone(),
            _ => return LeftOut::Nothing,
        };
        if self.some_is_back(keeper, &missing)
            && self.read_again(keeper, io::sink()).is_ok_and(|now| {
                now.missing.is_within(&missing) && !missing.is_within(&now.missing)
            })
        {
            return LeftOut::ReadableAgain;
        }
        if keeping.seems_lost(&missing, false, keeper.now) {
            LeftOut::UnreadableForLong
        } else {
            LeftOut::UnreadableForNow
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    use paneflow_config::schema::SurfaceDefinition;

    use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, EndCode, StreamLink, StreamMemory};
    use serde_json::{Value, json};

    use super::super::{
        Arriving, Item, MAX_STORED, Running, Space, Stored, Unsaved, receive_content, running,
    };
    use super::*;
    use crate::registry::ServeError;
    use crate::surface_states::{StateKey, StatePart, SurfaceStates, Unnamed};
    use crate::surface_types::{
        RunningSurface as _, Starting, SurfaceCaller, SurfaceHandle, SurfaceStream,
    };

    const KEY: StateKey = (1, StatePart::Contents);
    const RETRY: Duration = Duration::from_secs(30);

    struct Bench {
        home: tempfile::TempDir,
        states: SurfaceStates,
        viewer: Arc<Running>,
    }

    impl Bench {
        fn open() -> Self {
            let home = tempfile::tempdir().unwrap();
            let states = SurfaceStates::open(
                home.path(),
                &home.path().join("surfaces"),
                &BTreeMap::new(),
                Unnamed::Removed,
                Some(BTreeSet::new()),
            );
            let viewer = started(&home.path().join("drops"), None, true);
            Self {
                home,
                states,
                viewer,
            }
        }

        fn receive(&self, name: &str, files: &[&str]) -> PathBuf {
            let source = tempfile::tempdir().unwrap();
            let root = source.path().join(name);
            for file in files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("content of {file}")).unwrap();
            }
            if files.is_empty() {
                fs::write(&root, format!("content of {name}\n")).unwrap();
            }
            let folder = !files.is_empty();
            let share = self.viewer.budget.share().unwrap();
            let plan = Plan::new(&[root], true, share, &|| true).unwrap();
            let mut archive = Vec::new();
            plan.pack(&mut archive).unwrap();
            let size = plan.totals().size;
            let received = receive_content(
                &archive[..],
                self.viewer.home.as_deref().unwrap(),
                &self.viewer.budget,
                Arc::new(Space::take(&self.viewer.stored, size, 0).unwrap()),
                if folder {
                    Arriving::Folder
                } else {
                    Arriving::File
                },
            )
            .unwrap();
            let item = Item {
                kind: folder.then(|| "directory".into()),
                name: Some(name.into()),
                ..Item::default()
            };
            let viewer = &self.viewer;
            viewer.replace(&mut lock(&viewer.view), vec![item], 0, Some(received));
            found_under(&self.home.path().join("drops"), name).unwrap()
        }

        fn save(&self, now: Instant) -> Result<bool, NotSaved> {
            self.save_named(now, |_| Ok(()))
        }

        fn save_named(
            &self,
            now: Instant,
            name: impl FnOnce(u64) -> Result<(), NotSaved>,
        ) -> Result<bool, NotSaved> {
            self.states.save(
                KEY,
                |folder| self.viewer.save_at(&folder, now),
                |version| {
                    name(version)?;
                    self.viewer.committed();
                    Ok(())
                },
            )
        }

        fn stop(&mut self) {
            let elsewhere = self.home.path().join("elsewhere");
            self.viewer = started(&elsewhere, None, false);
        }

        fn restart(&mut self) {
            self.stop();
            let drops = self.home.path().join("drops");
            let saved = self.states.saved(KEY).unwrap();
            self.viewer = started(&drops, saved, true);
        }

        fn saved_content(&self) -> PathBuf {
            found_under(&self.home.path().join("surfaces"), UPLOAD).unwrap()
        }

        fn restored(&self) -> Arc<Running> {
            let saved = self.states.saved(KEY).unwrap();
            started(&self.home.path().join("drops"), saved, false)
        }
    }

    fn started(home: &Path, saved: Option<Folder>, takes_back: bool) -> Arc<Running> {
        started_beside(home, saved, takes_back, Arc::default())
    }

    fn started_beside(
        home: &Path,
        saved: Option<Folder>,
        takes_back: bool,
        stored: Arc<Stored>,
    ) -> Arc<Running> {
        let unsaved = takes_back.then(|| {
            let (unsaved, interrupted) = Unsaved::open(home);
            paneflow_files::sweep(interrupted, &Arc::default());
            Arc::new(unsaved)
        });
        running(
            Starting {
                surface: 1,
                workspace: None,
                caller: None,
                definition: SurfaceDefinition::default(),
                saved,
                handle: SurfaceHandle::of_no_worker(),
            },
            Some(home.to_owned()),
            Arc::default(),
            stored,
            unsaved,
        )
        .unwrap()
    }

    fn shown(viewer: &Running) -> Vec<String> {
        let mut lines = viewer.frame().page(20, 100).unwrap().lines;
        lines.sort();
        lines
    }

    fn content(viewer: &Running, path: &str) -> String {
        let upload = lock(&viewer.view).upload.clone().unwrap();
        let ReceivedContent::Folder(folder) = &upload.content else {
            panic!("the viewer holds no folder");
        };
        fs::read_to_string(folder.path.join(path)).unwrap()
    }

    fn found_under(folder: &Path, name: &str) -> Option<PathBuf> {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .find_map(|entry| {
                if entry.file_name() == name {
                    return Some(entry.path());
                }
                found_under(&entry.path(), name)
            })
    }

    #[cfg(windows)]
    fn held(file: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt as _;
        let mut alone = File::options();
        alone.read(true).share_mode(0).open(file).unwrap()
    }

    #[cfg(unix)]
    fn held(file: &Path) -> impl Drop + use<> {
        use std::os::unix::fs::PermissionsExt as _;
        struct Held(PathBuf);
        impl Drop for Held {
            fn drop(&mut self) {
                let released = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o600));
                assert!(released.is_ok() || !self.0.exists(), "{released:?}");
            }
        }
        fs::set_permissions(file, fs::Permissions::from_mode(0o0)).unwrap();
        Held(file.to_owned())
    }

    #[cfg(windows)]
    fn content_held(file: &Path) -> impl FnOnce() + use<> {
        let held = File::options().read(true).write(true).open(file).unwrap();
        held.lock().unwrap();
        move || held.unlock().unwrap()
    }

    #[cfg(unix)]
    fn content_held(file: &Path) -> impl FnOnce() + use<> {
        let (file, content) = (file.to_owned(), fs::read(file).unwrap());
        fs::write(&file, b"").unwrap();
        move || fs::write(file, content).unwrap()
    }

    #[test]
    fn a_file_that_cannot_be_read_for_a_moment_never_replaces_a_complete_copy() {
        let bench = Bench::open();
        bench.receive("first", &["whole"]);
        let start = Instant::now();
        assert_eq!(bench.save(start), Ok(true));
        let second = bench.receive("second", &["kept", "sub/busy"]);
        let busy = held(&second.join("sub/busy"));
        for tenth in 0..50 {
            let tried = bench.save(start + Duration::from_millis(100) * tenth);
            assert!(matches!(tried, Err(NotSaved::ForNow(_))), "{tried:?}");
        }
        let after_a_sleep = bench.save(start + Duration::from_secs(8 * 3600));
        assert!(matches!(after_a_sleep, Err(NotSaved::ForNow(_))));
        assert_eq!(shown(&bench.restored()), ["whole"]);
        drop(busy);
        assert_eq!(bench.save(start), Ok(true));
        assert_eq!(bench.viewer.left_out_at(start), LeftOut::Nothing);
        let restored = bench.restored();
        assert_eq!(shown(&restored), ["kept", "sub/"]);
        assert_eq!(content(&restored, "sub/busy"), "content of sub/busy");
    }

    #[test]
    fn a_file_that_stays_unreadable_is_named_and_comes_back_when_it_can_be_read() {
        let bench = Bench::open();
        bench.receive("first", &["whole"]);
        let mut now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let second = bench.receive("second", &["kept", "sub/lost"]);
        let lost = held(&second.join("sub/lost"));
        for _ in 1..TRIES_BEFORE_IT_IS_LOST {
            assert!(matches!(bench.save(now), Err(NotSaved::ForNow(_))));
            now += RETRY;
        }
        assert_eq!(bench.save(now), Ok(true));
        let named = ["Unreadable, not saved · sub/lost", "kept", "sub/"];
        assert_eq!(shown(&bench.viewer), named);
        let restored = bench.restored();
        assert_eq!(shown(&restored), named);
        assert_eq!(content(&restored, "kept"), "content of kept");
        assert_eq!(restored.left_out_at(now), LeftOut::Nothing);
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::UnreadableForLong);

        drop(lost);
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::ReadableAgain);
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.viewer), ["kept", "sub/"]);
        let restored = bench.restored();
        assert_eq!(shown(&restored), ["kept", "sub/"]);
        assert_eq!(content(&restored, "sub/lost"), "content of sub/lost");
    }

    #[test]
    fn a_restored_viewer_keeps_the_name_of_a_lost_file_through_its_own_saves() {
        let mut bench = Bench::open();
        let folder = bench.receive("folder", &["kept", "lost"]);
        let lost = held(&folder.join("lost"));
        let now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let named = ["Unreadable, not saved · lost", "kept"];
        bench.viewer = bench.restored();
        for _ in 0..2 {
            assert_eq!(bench.save(now), Ok(true));
            assert_eq!(shown(&bench.viewer), named);
            assert_eq!(shown(&bench.restored()), named);
        }
        let upload = lock(&bench.viewer.view).upload.clone().unwrap();
        lock(&upload.keeping).kept = None;
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.restored()), named);
        drop(lost);
    }

    #[test]
    fn a_file_saved_once_is_never_lost_by_a_later_save() {
        let bench = Bench::open();
        let folder = bench.receive("folder", &["kept", "lost"]);
        let mut now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let lost = held(&folder.join("lost"));
        for navigator in [false, true] {
            lock(&bench.viewer.view).saved.navigator = navigator;
            for _ in 0..TRIES_BEFORE_IT_IS_LOST {
                assert_eq!(bench.save(now), Ok(true));
                now += RETRY;
            }
            let restored = bench.restored();
            assert_eq!(lock(&restored.view).saved.navigator, navigator);
            assert_eq!(shown(&restored), ["kept", "lost"]);
            assert_eq!(content(&restored, "lost"), "content of lost");
        }
        drop(lost);
    }

    #[test]
    fn a_file_removed_or_cut_before_its_first_save_is_named_and_can_come_back() {
        let bench = Bench::open();
        let folder = bench.receive("folder", &["cut", "kept", "sub/removed"]);
        let now = Instant::now();
        fs::remove_file(folder.join("sub/removed")).unwrap();
        fs::write(folder.join("cut"), "").unwrap();
        assert_eq!(bench.save(now), Ok(true));
        let named = [
            "Unreadable, not saved · cut",
            "Unreadable, not saved · sub/removed",
            "kept",
            "sub/",
        ];
        assert_eq!(shown(&bench.viewer), named);
        assert_eq!(shown(&bench.restored()), named);
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::UnreadableForNow);
        for file in ["cut", "sub/removed"] {
            fs::write(folder.join(file), format!("content of {file}")).unwrap();
        }
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::ReadableAgain);
        assert_eq!(bench.save(now), Ok(true));
        let restored = bench.restored();
        assert_eq!(shown(&restored), ["cut", "kept", "sub/"]);
        assert_eq!(content(&restored, "sub/removed"), "content of sub/removed");
    }

    #[test]
    fn a_partial_copy_only_gives_way_to_one_that_holds_more() {
        let bench = Bench::open();
        let folder = bench.receive("folder", &["a", "b", "c"]);
        let now = Instant::now();
        let (a, b) = (held(&folder.join("a")), held(&folder.join("b")));
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(
            shown(&bench.restored()),
            [
                "Unreadable, not saved · a",
                "Unreadable, not saved · b",
                "c"
            ]
        );
        drop(b);
        assert_eq!(bench.save(now), Ok(true));
        let without_a = ["Unreadable, not saved · a", "b", "c"];
        assert_eq!(shown(&bench.restored()), without_a);

        drop(a);
        let b = held(&folder.join("b"));
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::UnreadableForNow);
        assert_eq!(bench.save(now), Ok(true));
        let restored = bench.restored();
        assert_eq!(shown(&restored), without_a);
        assert_eq!(content(&restored, "b"), "content of b");
        drop(b);
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.restored()), ["a", "b", "c"]);
    }

    #[test]
    fn a_received_file_that_cannot_be_read_is_named_until_it_can() {
        let mut bench = Bench::open();
        let file = bench.receive("notes.txt", &[]);
        let release = content_held(&file);
        let mut now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let named = ["Unreadable, not saved · notes.txt"];
        assert_eq!(shown(&bench.viewer), named);
        let restored = bench.restored();
        assert_eq!(shown(&restored), named);
        assert_eq!(restored.frame().current.unwrap().title(), "notes.txt");
        release();
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::ReadableAgain);
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.restored()), ["content of notes.txt"]);

        bench.viewer = bench.restored();
        let release = content_held(&bench.saved_content());
        for _ in 0..TRIES_BEFORE_IT_IS_LOST * 2 {
            assert!(matches!(bench.save(now), Err(NotSaved::ForNow(_))));
            now += RETRY;
        }
        release();
        assert_eq!(shown(&bench.restored()), ["content of notes.txt"]);
    }

    #[test]
    fn what_a_restored_viewer_lost_is_not_told_of_the_next_item() {
        let mut bench = Bench::open();
        let file = bench.receive("notes.txt", &[]);
        let release = content_held(&file);
        let now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        bench.viewer = bench.restored();
        let other = bench.home.path().join("other.txt");
        fs::write(&other, "other content\n").unwrap();
        let item = Item {
            path: Some(other),
            ..Item::default()
        };
        let viewer = &bench.viewer;
        viewer.replace(&mut lock(&viewer.view), vec![item], 0, None);
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.viewer), ["other content"]);
        assert_eq!(shown(&bench.restored()), ["other content"]);
        release();
    }

    #[test]
    fn what_is_missing_is_listed_first_page_by_page_and_cannot_disguise_itself() {
        let mut missing = Missing::default();
        for path in [
            "root/\u{202e}gpj.exe",
            "root/sub/\u{1b}[31mred",
            "root/present",
        ] {
            missing.add(path);
        }
        missing.total += 7;
        let folder = tempfile::tempdir().unwrap();
        for name in ["present", "other"] {
            fs::write(folder.path().join(name), "").unwrap();
        }
        let mut lines = Vec::new();
        let mut at = Some(0);
        while let Some(from) = at {
            let page = super::super::preview::directory(
                folder.path(),
                (&missing, &Missing::default()),
                from,
                2,
                80,
            )
            .unwrap();
            assert!(page.lines.len() <= 2);
            lines.extend(page.lines);
            at = page.next;
        }
        assert_eq!(
            lines,
            [
                "Unreadable, not saved · \u{fffd}gpj.exe",
                "Unreadable, not saved · sub/\u{fffd}[31mred",
                "Unreadable, not saved · present",
                "7 more unreadable, not saved",
                "other",
            ]
        );
    }

    #[test]
    fn a_drop_never_saved_comes_back_after_a_restart_behind_whatever_was_saved_before() {
        for before in [None, Some("nothing"), Some("a path"), Some("a folder")] {
            for is_released in [true, false] {
                let mut bench = Bench::open();
                let mut now = Instant::now();
                match before {
                    Some("a path") => {
                        let item = Item {
                            path: Some(bench.home.path().to_owned()),
                            ..Item::default()
                        };
                        let viewer = &bench.viewer;
                        viewer.replace(&mut lock(&viewer.view), vec![item], 0, None);
                    }
                    Some("a folder") => drop(bench.receive("before", &["whole"])),
                    _ => {}
                }
                if before.is_some() {
                    assert_eq!(bench.save(now), Ok(true));
                }
                if before != Some("a path") {
                    bench.restart();
                }
                let folder = bench.receive("folder", &["busy", "kept"]);
                let busy = held(&folder.join("busy"));
                let saved = bench.save(now);
                assert_eq!(saved.is_ok(), before != Some("a folder"), "{saved:?}");
                let named = ["Unreadable, not saved · busy", "kept"];
                assert_eq!(shown(&bench.viewer), named, "{before:?}");
                let mut busy = Some(busy);
                if is_released {
                    busy.take();
                }
                for _ in 0..3 {
                    bench.restart();
                    assert_eq!(bench.viewer.frame().current.unwrap().title(), "folder");
                    if !is_released {
                        let _ = bench.save(now);
                        assert_eq!(shown(&bench.viewer), named, "{before:?}");
                        now += RETRY;
                    }
                }
                drop(busy);
                assert_eq!(bench.save(now), Ok(true));
                for _ in 0..2 {
                    assert_eq!(shown(&bench.viewer), ["busy", "kept"], "{before:?}");
                    assert_eq!(content(&bench.viewer, "busy"), "content of busy");
                    bench.restart();
                }
            }
        }
    }

    #[test]
    fn a_file_never_saved_comes_back_after_a_crash() {
        let mut bench = Bench::open();
        let file = bench.receive("notes.txt", &[]);
        std::mem::forget(Arc::clone(&bench.viewer));
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["content of notes.txt"]);
        assert!(file.exists());
        assert_eq!(bench.save(Instant::now()), Ok(true));
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["content of notes.txt"]);
        assert!(!file.exists());
    }

    #[test]
    fn what_is_no_longer_kept_is_told_and_leaves_what_was_saved_before() {
        for (age, too_old) in [(29, false), (31, true)] {
            let mut bench = Bench::open();
            let now = Instant::now();
            bench.receive("before", &["whole"]);
            assert_eq!(bench.save(now), Ok(true));
            let folder = bench.receive("folder", &["kept"]);
            let note = bench.home.path().join("drops/unsaved/1");
            let mut told: serde_json::Value =
                serde_json::from_slice(&fs::read(&note).unwrap()).unwrap();
            let received_at = told["received_at"].as_u64().unwrap() - age * 24 * 60 * 60;
            told["received_at"] = received_at.into();
            fs::write(&note, told.to_string()).unwrap();
            bench.restart();
            assert_eq!(folder.exists(), !too_old);
            let expected = if too_old { "whole" } else { "kept" };
            assert_eq!(shown(&bench.viewer), [expected]);
            let notice = bench.viewer.frame().notice;
            let lost = "What could not be saved of the received \"folder\" is no longer kept.";
            assert_eq!(notice.as_deref(), too_old.then_some(lost));
        }
    }

    fn change_note(bench: &Bench, change: impl FnOnce(&mut serde_json::Value)) {
        let note = bench.home.path().join("drops/unsaved/1");
        let mut told = serde_json::from_slice(&fs::read(&note).unwrap()).unwrap();
        change(&mut told);
        fs::write(&note, told.to_string()).unwrap();
    }

    #[test]
    fn what_a_note_cannot_check_is_told_even_after_a_save() {
        let mut bench = Bench::open();
        bench.receive("folder", &["a", "b", "c"]);
        change_note(&bench, |note| {
            let named = note["folder"]["named"].as_array_mut().unwrap();
            named.truncate(2);
            named.push(serde_json::json!({"path": "folder/../../1", "size": 1, "seal": "x"}));
        });
        for _ in 0..3 {
            bench.restart();
            assert_eq!(shown(&bench.viewer), ["a", "b", "c"]);
            let notice = bench.viewer.frame().notice.unwrap();
            assert!(notice.ends_with(": 2 received entries."), "{notice}");
            assert_eq!(bench.save(Instant::now()), Ok(true));
        }
        bench.receive("next", &["d"]);
        assert_eq!(bench.viewer.frame().notice, None);
    }

    #[test]
    fn a_note_of_an_earlier_version_brings_its_content_back_unchecked() {
        for (name, files, lines) in [
            ("notes.txt", &[][..], &["content of notes.txt"][..]),
            ("folder", &["a", "b"], &["a", "b"]),
        ] {
            let mut bench = Bench::open();
            let content = bench.receive(name, files);
            fs::write(content.with_file_name("desktop.ini"), "").unwrap();
            change_note(&bench, |note| {
                let fields = note.as_object_mut().unwrap();
                for added in ["surface", "name", "seal"] {
                    fields.remove(added).unwrap();
                }
                if let Some(folder) = fields["folder"].as_object_mut() {
                    for arrived in folder["named"].as_array_mut().unwrap() {
                        arrived.as_object_mut().unwrap().remove("seal");
                    }
                }
            });
            bench.restart();
            assert_eq!(shown(&bench.viewer), lines);
            let notice = bench.viewer.frame().notice.unwrap();
            assert!(notice.starts_with("Not checked"), "{notice}");
        }
    }

    #[cfg(windows)]
    fn link_to_folder(target: &Path, link: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(unix)]
    fn link_to_folder(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn a_link_in_place_of_a_kept_folder_hides_no_lost_file() {
        let bench = Bench::open();
        let folder = bench.receive("folder", &["kept", "sub/lost"]);
        let elsewhere = bench.home.path().join("elsewhere");
        fs::rename(folder.join("sub"), &elsewhere).unwrap();
        link_to_folder(&elsewhere, &folder.join("sub"));
        assert_eq!(bench.save(Instant::now()), Ok(true));
        let lines = shown(&bench.viewer);
        let lost = "Unreadable, not saved · sub/lost";
        assert!(lines.iter().any(|line| line == lost), "{lines:?}");
        let later = Instant::now() + RETRY;
        assert_ne!(bench.viewer.left_out_at(later), LeftOut::ReadableAgain);
    }

    #[test]
    fn a_note_that_cannot_be_read_stops_no_other_and_deletes_nothing() {
        let mut bench = Bench::open();
        let file = bench.receive("notes.txt", &[]);
        let notes = bench.home.path().join("drops/unsaved");
        let busy = held(&notes.join("1"));
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["No file is open."]);
        let notice = bench.viewer.frame().notice.unwrap();
        assert!(notice.contains("cannot be opened yet"), "{notice}");
        assert!(file.exists());
        assert_eq!(bench.save(Instant::now()), Ok(true));
        drop(busy);
        assert_eq!(
            bench.viewer.left_out_at(Instant::now()),
            LeftOut::ReadableAgain
        );
        assert_eq!(shown(&bench.viewer), ["content of notes.txt"]);
        fs::create_dir(notes.join("2")).unwrap();
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["content of notes.txt"]);
    }

    #[test]
    fn a_new_item_takes_the_place_of_one_that_waits() {
        let mut bench = Bench::open();
        let old = bench.receive("old.txt", &[]);
        bench.stop();
        let busy = held(&old);
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["No file is open."]);
        bench.receive("new.txt", &[]);
        drop(busy);
        assert_eq!(bench.viewer.left_out_at(Instant::now()), LeftOut::Nothing);
        for _ in 0..2 {
            assert_eq!(shown(&bench.viewer), ["content of new.txt"]);
            assert_eq!(bench.viewer.frame().notice, None);
            bench.restart();
        }
        assert!(!old.exists());
    }

    #[test]
    fn only_content_that_is_not_saved_whole_is_synced_where_it_is_kept() {
        for is_whole in [true, false] {
            let bench = Bench::open();
            let folder = bench.receive("folder", &["busy", "kept"]);
            let busy = (!is_whole).then(|| held(&folder.join("busy")));
            assert_eq!(bench.save(Instant::now()), Ok(true));
            let upload = lock(&bench.viewer.view).upload.clone().unwrap();
            let is_synced = upload.is_synced.load(std::sync::atomic::Ordering::Acquire);
            assert_eq!(is_synced, !is_whole);
            drop(busy);
        }
    }

    #[test]
    fn a_copy_saved_whole_is_preferred_to_what_a_crash_left_beside_it() {
        let mut bench = Bench::open();
        let file = bench.receive("notes.txt", &[]);
        let note = bench.home.path().join("drops/unsaved/1");
        let told = fs::read(&note).unwrap();
        assert_eq!(bench.save(Instant::now()), Ok(true));
        bench.stop();
        fs::write(&note, told).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, vec![0; 21]).unwrap();
        bench.restart();
        assert_eq!(shown(&bench.viewer), ["content of notes.txt"]);
        assert_eq!(bench.viewer.frame().notice, None);
        assert!(!note.exists());
    }

    #[test]
    fn a_viewer_that_is_closed_or_shows_something_else_keeps_nothing_behind() {
        for is_closed in [true, false] {
            let mut bench = Bench::open();
            let folder = bench.receive("folder", &["kept"]);
            if is_closed {
                bench.viewer.removed();
            } else {
                let viewer = &bench.viewer;
                viewer.replace(&mut lock(&viewer.view), Vec::new(), 0, None);
            }
            bench.stop();
            assert!(!folder.exists());
            bench.restart();
            assert_eq!(shown(&bench.viewer), ["No file is open."]);
        }
    }

    #[test]
    fn a_save_that_fails_protects_no_copy() {
        let bench = Bench::open();
        let now = Instant::now();
        bench.receive("first", &["whole"]);
        let failed = bench.save_named(now, |_| Err(NotSaved::ForNow("no".into())));
        assert!(failed.is_err());
        let folder = bench.receive("second", &["busy", "kept"]);
        let busy = held(&folder.join("busy"));
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(
            shown(&bench.restored()),
            ["Unreadable, not saved · busy", "kept"]
        );
        drop(busy);
    }

    #[test]
    fn a_damaged_copy_is_never_saved_again_in_place_of_a_folder_that_can_be_read() {
        for is_committed in [true, false] {
            let bench = Bench::open();
            let now = Instant::now();
            bench.receive("folder", &["kept"]);
            let damage = || {
                let content = bench.saved_content();
                let length = fs::metadata(&content).unwrap().len();
                fs::write(&content, vec![b'x'; usize::try_from(length).unwrap()]).unwrap();
            };
            let saved = bench.save_named(now, |_| {
                if is_committed {
                    return Ok(());
                }
                damage();
                Err(NotSaved::ForNow("no".into()))
            });
            assert_eq!(saved.is_ok(), is_committed);
            if is_committed {
                damage();
            }
            assert_eq!(bench.save(now), Ok(true));
            assert_eq!(content(&bench.restored(), "kept"), "content of kept");
        }
    }

    #[test]
    fn an_archive_that_tells_what_failed_is_enough_to_name_it() {
        let mut bench = Bench::open();
        let folder = bench.receive("folder", &["kept", "lost"]);
        let lost = held(&folder.join("lost"));
        let now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let state = bench.saved_content().with_file_name("viewer.json");
        let mut earlier: serde_json::Value =
            serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        for newer in ["received_missing", "received_from"] {
            assert!(earlier.as_object_mut().unwrap().remove(newer).is_some());
        }
        fs::write(&state, earlier.to_string()).unwrap();
        let named = ["Unreadable, not saved · lost", "kept"];
        bench.viewer = bench.restored();
        assert_eq!(shown(&bench.viewer), named);
        assert_eq!(bench.save(now), Ok(true));
        assert_eq!(shown(&bench.restored()), named);
        drop(lost);
    }

    #[test]
    fn a_file_too_far_in_the_list_to_be_named_comes_back_too() {
        let bench = Bench::open();
        let names: Vec<String> = (0..MOST_PATHS + 2).map(|index| index.to_string()).collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        let folder = bench.receive("folder", &files);
        let mut busy: BTreeMap<String, _> = names
            .iter()
            .map(|name| (format!("folder/{name}"), held(&folder.join(name))))
            .collect();
        let now = Instant::now();
        assert_eq!(bench.save(now), Ok(true));
        let last = |viewer: &Running| {
            let page = |offset| {
                let frame = super::super::Frame {
                    offset,
                    ..viewer.frame()
                };
                frame.page(MOST_PATHS + 10, 100).unwrap()
            };
            page(0).lines.last().unwrap().clone()
        };
        assert_eq!(last(&bench.restored()), "2 more unreadable, not saved");
        let missing = Arc::clone(&lock(&bench.viewer.view).missing);
        busy.retain(|path, _| missing.paths.contains(path));
        assert_eq!(busy.len(), MOST_PATHS);
        assert_eq!(bench.viewer.left_out_at(now), LeftOut::ReadableAgain);
        assert_eq!(bench.save(now), Ok(true));
        let restored = bench.restored();
        assert!(!last(&restored).contains("unreadable"));
        assert!(restored.frame().missing.unnamed() == 0);
        drop(busy);
    }

    #[test]
    fn a_long_list_of_missing_files_stays_small_and_is_still_compared() {
        let listed = |count: usize| {
            let mut missing = Missing::default();
            for index in 0..count {
                missing.add(&format!("root/{index}"));
            }
            missing
        };
        let (many, more) = (listed(MOST_PATHS + 5), listed(MOST_PATHS + 6));
        assert_eq!((many.paths.len(), many.unnamed()), (MOST_PATHS, 5));
        assert!(many.is_within(&listed(MOST_PATHS + 5)));
        assert!(!more.is_within(&many) && many.is_within(&more));
        assert!(listed(3).is_within(&many) && !many.is_within(&listed(3)));
        assert!(!many.is_within(&more.clone().read_back()));
        assert!(listed(3).is_within(&Missing::whole("root")));
        let mut long = Missing::default();
        long.add(&"x".repeat(MOST_TEXT + 1));
        assert!(long.paths.is_empty() && !long.is_empty());
    }

    const LARGE: u64 = 100_000_000;

    fn call(viewer: &Running, method: &str, item: Value) -> Result<Value, ServeError> {
        let Value::Object(args) = json!({"items": [item]}) else {
            unreachable!()
        };
        let caller = SurfaceCaller {
            client_id: Some("viewer-tests".into()),
            principal: paneflow_api::Principal::External,
            connection: crate::layout_authority::ConnectionId::INTERNAL,
            ticket_issuer: None,
        };
        viewer.call_with_caller(method, args, Some(caller))
    }

    fn stream_ended_at_once(viewer: &Running, asked: &Value) {
        let (link, bytes) = StreamLink::open(RETRY, &StreamMemory::new(1 << 20));
        link.end(EndCode::Aborted);
        viewer.stream(SurfaceStream {
            bytes,
            subprotocol: BYTES_SUBPROTOCOL.into(),
            reference: asked["send"][0]["ref"].as_str().unwrap().into(),
            client_id: "viewer-tests".into(),
            nonce: 0,
        });
    }

    fn what_leaves_is_gone(viewer: &Running) -> bool {
        let space = Arc::clone(&lock(&viewer.view).pending.as_ref().unwrap().space);
        space.wait_until_what_leaves_is_gone(0, &|| false)
    }

    struct FullServer {
        bench: Bench,
        other: Arc<Running>,
        _elsewhere: Space,
    }

    impl FullServer {
        fn open() -> Self {
            let bench = Bench::open();
            let stored = &bench.viewer.stored;
            let other = started_beside(
                &bench.home.path().join("other-drops"),
                None,
                false,
                Arc::clone(stored),
            );
            let elsewhere = Space::take(stored, MAX_STORED - LARGE, 0).unwrap();
            let mut file = std::fs::File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(bench.home.path().join("large"))
                .unwrap();
            file.write_all(b"large content").unwrap();
            let content = ReceivedContent::File {
                file: Mutex::new(file),
                temporary: None,
            };
            let space = Arc::new(Space::take(stored, LARGE, 0).unwrap());
            let item = Item {
                name: Some("large".into()),
                ..Item::default()
            };
            bench.viewer.replace(
                &mut lock(&bench.viewer.view),
                vec![item],
                0,
                Some(Received::of(content, space, 13)),
            );
            Self {
                bench,
                other,
                _elsewhere: elsewhere,
            }
        }

        fn drop_elsewhere(&self, size: u64) -> Result<Value, ServeError> {
            call(&self.other, "drop", json!({"name": "next", "size": size}))
        }

        fn has_received_elsewhere(&self) -> bool {
            self.bench.home.path().join("other-drops/journal").exists()
        }

        fn receives_elsewhere(&self) {
            let asked = self.drop_elsewhere(LARGE).unwrap();
            assert!(what_leaves_is_gone(&self.other));
            stream_ended_at_once(&self.other, &asked);
            assert!(self.has_received_elsewhere());
        }
    }

    fn a_drop_fits_while_a_save_reads_what(let_go: fn(&Running, &Path)) -> FullServer {
        let full = FullServer::open();
        let (viewer, other) = (&full.bench.viewer, &full.other);
        let large = lock(&viewer.view).upload.clone().unwrap();
        full.drop_elsewhere(1).unwrap_err();
        std::thread::scope(|scope| {
            let reading = lock(&large.keeping);
            let holders = Arc::strong_count(&large);
            let save = scope.spawn(|| full.bench.save(Instant::now()));
            while Arc::strong_count(&large) == holders {
                std::thread::yield_now();
            }
            let_go(viewer, full.bench.home.path());

            let asked = full.drop_elsewhere(LARGE);
            let one_more = Space::take(&viewer.stored, 1, 0).map(drop);
            let is_gone = asked.is_ok() && what_leaves_is_gone(other);
            if let Ok(asked) = &asked {
                stream_ended_at_once(other, asked);
            }
            drop(reading);
            save.join().unwrap().unwrap();
            asked.unwrap();
            one_more.expect_err("the server is full again");
            assert!(!is_gone, "a save still reads the content");
            assert!(!full.has_received_elsewhere(), "the limit is exceeded");
        });
        full
    }

    #[test]
    fn a_drop_fits_while_a_save_reads_what_another_drop_replaced() {
        let full = a_drop_fits_while_a_save_reads_what(|viewer, _| {
            call(viewer, "drop", json!({"kind": "data", "data": ""})).unwrap();
        });
        full.receives_elsewhere();
    }

    #[test]
    fn a_drop_fits_while_a_save_reads_what_an_opened_file_replaced() {
        let full = a_drop_fits_while_a_save_reads_what(|viewer, path| {
            call(viewer, "open", json!({"path": path})).unwrap();
        });
        full.receives_elsewhere();
    }

    #[test]
    fn a_drop_fits_while_a_save_reads_what_a_closed_viewer_showed() {
        let mut full = a_drop_fits_while_a_save_reads_what(|viewer, _| viewer.removed());
        full.bench.stop();
        full.receives_elsewhere();
    }

    #[test]
    fn a_save_that_is_not_recorded_yet_does_not_hold_the_content_that_was_replaced() {
        let full = FullServer::open();
        let viewer = &full.bench.viewer;
        let saved = full.bench.save_named(Instant::now(), |_| {
            call(viewer, "drop", json!({"kind": "data", "data": ""})).unwrap();
            full.drop_elsewhere(LARGE).unwrap();
            assert!(what_leaves_is_gone(&full.other));
            Ok(())
        });
        assert_eq!(saved, Ok(true));
        assert_eq!(full.bench.save(Instant::now()), Ok(true));
        assert_eq!(shown(&full.bench.restored()), [""; 0]);
    }
}
