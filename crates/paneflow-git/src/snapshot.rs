use std::collections::{BTreeSet, HashMap};
#[cfg(unix)]
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use crate::command::{GitProfile, git};

const PRIVATE_INDEX_MTIME: Duration = Duration::from_secs(4_294_000_000);
const LOCATE_STDOUT_CAP: u64 = 64 * 1024;
const LISTING_STDOUT_CAP: u64 = 512 * 1024 * 1024;
const READ_ATTEMPTS: usize = 3;
const CACHE_CAPACITY: usize = 64;
const REPOSITORY_KINDS: [&str; 2] = ["worktree-", "config-"];

pub(crate) const COPIED_ENTRY: &str = "known-";

const STALE_SCRATCH_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SCRATCH_DIR_NAME: &str = "git-probe-scratch";

pub const MODE_TYPE_MASK: u32 = 0o170000;
pub const GITLINK_TYPE: u32 = 0o160000;
const ASSUME_VALID_FLAG: u32 = 0x8000;
const INTENT_TO_ADD_FLAG: u32 = 1 << 29;
const SKIP_WORKTREE_FLAG: u32 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFormat {
    Sha1,
    Sha256,
}

impl ObjectFormat {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "sha1" => Some(Self::Sha1),
            "sha256" => Some(Self::Sha256),
            _ => None,
        }
    }

    pub fn null_oid(self) -> &'static str {
        match self {
            Self::Sha1 => "0000000000000000000000000000000000000000",
            Self::Sha256 => "0000000000000000000000000000000000000000000000000000000000000000",
        }
    }

    pub fn empty_tree(self) -> &'static str {
        match self {
            Self::Sha1 => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
            Self::Sha256 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub prefix: Vec<u8>,
    pub toplevel: PathBuf,
    pub git_dir: PathBuf,
    pub index: PathBuf,
    pub objects: PathBuf,
    pub object_format: ObjectFormat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub path: Vec<u8>,
    pub mode: u32,
    pub oid: String,
    pub stage: u8,
    pub recorded_size: u32,
    pub recorded_mtime: u32,
    pub flags: u32,
}

impl IndexEntry {
    pub fn is_gitlink(&self) -> bool {
        self.mode & MODE_TYPE_MASK == GITLINK_TYPE
    }

    pub fn intent_to_add(&self) -> bool {
        self.flags & INTENT_TO_ADD_FLAG != 0
    }

    pub fn skips_worktree(&self) -> bool {
        self.flags & SKIP_WORKTREE_FLAG != 0
    }

    pub fn assumed_unchanged(&self) -> bool {
        self.flags & ASSUME_VALID_FLAG != 0
    }

    pub fn worktree_is_compared(&self) -> bool {
        self.stage == 0
            && !self.is_gitlink()
            && !self.intent_to_add()
            && !self.skips_worktree()
            && !self.assumed_unchanged()
    }

    fn racy_against(&self, index_seconds: u32) -> bool {
        index_seconds != 0 && self.worktree_is_compared() && self.recorded_mtime >= index_seconds
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt as _;
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )
            },
        }
    }

    fn index_seconds(&self) -> u32 {
        self.modified
            .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs() as u32)
    }
}

struct PrivateFile(PathBuf);

impl Drop for PrivateFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct SnapshotState {
    stamp: Option<Stamp>,
    private_index: PrivateFile,
    entries: Vec<IndexEntry>,
    racy: Vec<usize>,
    outside: Option<String>,
}

#[derive(Clone)]
pub struct IndexSnapshot {
    cwd: PathBuf,
    location: Arc<Location>,
    state: Arc<SnapshotState>,
    filters: Arc<FilterDrivers>,
}

struct FilterDrivers {
    cwd: PathBuf,
    resolved: OnceLock<Result<BTreeSet<String>, String>>,
}

impl FilterDrivers {
    fn remember_in(&self, command: &mut Command) -> Result<(), String> {
        let drivers = self.resolved.get_or_init(|| {
            crate::command::filter_drivers_in(Some(&self.cwd))
                .map_err(|error| error.of("git config"))
        });
        crate::command::remember_the_filters_of(command, drivers.as_ref().map_err(Clone::clone)?);
        Ok(())
    }
}

impl std::fmt::Debug for IndexSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IndexSnapshot")
            .field("location", &self.location)
            .field("entries", &self.state.entries.len())
            .field("racy", &self.state.racy.len())
            .finish()
    }
}

impl IndexSnapshot {
    pub fn take(cwd: &Path, deadline: Instant) -> Result<Self, String> {
        let location = locate(cwd, deadline)?;
        let filters = Arc::new(FilterDrivers {
            cwd: cwd.to_path_buf(),
            resolved: OnceLock::new(),
        });
        let state = snapshot_state(cwd, &location, &filters, deadline)?;
        if let Some(name) = &state.outside
            && crate::hardening::a_sandbox_reaches(cwd)
        {
            return Err(format!(
                "{}, and its index names a file outside of it: {name:?}",
                crate::hardening::SANDBOX_REACHES_IT
            ));
        }
        Ok(Self {
            cwd: cwd.to_path_buf(),
            location,
            state,
            filters,
        })
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn location(&self) -> &Location {
        &self.location
    }

    pub fn entries(&self) -> &[IndexEntry] {
        &self.state.entries
    }

    pub fn racy_entries(&self) -> impl Iterator<Item = &IndexEntry> {
        self.state
            .racy
            .iter()
            .map(|index| &self.state.entries[*index])
    }

    pub fn stages(&self, path: &[u8]) -> &[IndexEntry] {
        let entries = &self.state.entries;
        let start = entries.partition_point(|entry| entry.path.as_slice() < path);
        let end = start + entries[start..].partition_point(|entry| entry.path.as_slice() == path);
        &entries[start..end]
    }

    pub fn stage_zero(&self, path: &[u8]) -> Option<&IndexEntry> {
        self.stages(path).iter().find(|entry| entry.stage == 0)
    }

    pub fn private_index_path(&self) -> &Path {
        &self.state.private_index.0
    }

    pub fn apply(&self, command: &mut Command) {
        command.env("GIT_INDEX_FILE", self.private_index_path());
    }

    pub fn remember_the_filters_in(&self, command: &mut Command) -> Result<(), String> {
        self.filters.remember_in(command)
    }

    pub fn git<S: AsRef<std::ffi::OsStr>>(&self, args: &[S]) -> Result<Command, String> {
        let mut command = git(GitProfile::Probe, args);
        command.current_dir(&self.cwd);
        self.apply(&mut command);
        self.remember_the_filters_in(&mut command)?;
        Ok(command)
    }
}

pub(crate) fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "the git probe ran out of time".to_string())
}

pub(crate) fn stdout_of(command: Command, deadline: Instant, cap: u64) -> Result<Vec<u8>, String> {
    let label = describe(&command);
    let asked_in = command.get_current_dir().map(Path::to_path_buf);
    let output = crate::command::run(command, remaining(deadline)?, cap)
        .map_err(|error| error.of(&label))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "{label} failed: {}",
            crate::command::why_git_failed(&output.stderr, asked_in.as_deref())
        ))
    }
}

pub(crate) fn describe(command: &Command) -> String {
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let subcommand = args
        .iter()
        .position(|arg| !arg.starts_with('-') && !arg.contains('='))
        .map_or("git", |index| args[index].as_str());
    format!("git {subcommand}")
}

struct HeldLocation {
    discovered: Option<PathBuf>,
    location: Arc<Location>,
}

fn location_cache() -> &'static Mutex<HashMap<PathBuf, HeldLocation>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, HeldLocation>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn discovered_git_dir(cwd: &Path) -> Option<PathBuf> {
    crate::repo::find_git_dir(cwd.to_str()?)
}

fn locate(cwd: &Path, deadline: Instant) -> Result<Arc<Location>, String> {
    let discovered = discovered_git_dir(cwd);
    if let Some(held) = location_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(cwd)
        && held.discovered == discovered
        && held.location.toplevel.is_dir()
        && held.location.git_dir.is_dir()
    {
        return Ok(held.location.clone());
    }
    let mut command = git(
        GitProfile::Probe,
        [
            "rev-parse",
            "--path-format=absolute",
            "--show-prefix",
            "--show-toplevel",
            "--git-dir",
            "--git-path",
            "index",
            "--git-path",
            "objects",
            "--show-object-format",
        ],
    );
    command.current_dir(cwd);
    let stdout = stdout_of(command, deadline, LOCATE_STDOUT_CAP)?;
    let text = String::from_utf8(stdout).map_err(|_| "git rev-parse printed a non-UTF-8 path")?;
    let lines: Vec<&str> = text.lines().collect();
    let [prefix, toplevel, git_dir, index, objects, format] = lines[..] else {
        return Err(format!(
            "git rev-parse printed {} lines, not 6",
            lines.len()
        ));
    };
    let location = Arc::new(Location {
        prefix: prefix.as_bytes().to_vec(),
        toplevel: PathBuf::from(toplevel),
        git_dir: PathBuf::from(git_dir),
        index: PathBuf::from(index),
        objects: PathBuf::from(objects),
        object_format: ObjectFormat::parse(format)
            .ok_or_else(|| format!("unknown object format {format}"))?,
    });
    let mut cache = location_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(
        cwd.to_path_buf(),
        HeldLocation {
            discovered,
            location: location.clone(),
        },
    );
    Ok(location)
}

fn state_cache() -> &'static Mutex<HashMap<PathBuf, Arc<SnapshotState>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<SnapshotState>>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn current_stamp(index: &Path) -> Result<Option<Stamp>, String> {
    match std::fs::metadata(index) {
        Ok(metadata) => Ok(Some(Stamp::of(&metadata))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot stat {}: {error}", index.display())),
    }
}

fn snapshot_state(
    cwd: &Path,
    location: &Location,
    filters: &FilterDrivers,
    deadline: Instant,
) -> Result<Arc<SnapshotState>, String> {
    let stamp = current_stamp(&location.index)?;
    if let Some(held) = state_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&location.index)
        .cloned()
        && held.stamp == stamp
        && (held.stamp.is_none() || held.private_index.0.is_file())
    {
        return Ok(held);
    }
    let (stamp, bytes) = read_index(&location.index)?;
    let private_index = write_private_index(bytes.as_deref())?;
    let entries = list_entries(cwd, &private_index.0, filters, deadline)?;
    let index_seconds = stamp.as_ref().map_or(0, Stamp::index_seconds);
    let racy = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.racy_against(index_seconds))
        .map(|(index, _)| index)
        .collect();
    let outside = entries
        .iter()
        .find(|entry| names_a_place_outside(&entry.path))
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned());
    let state = Arc::new(SnapshotState {
        stamp,
        private_index,
        entries,
        racy,
        outside,
    });
    let mut cache = state_cache().lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(location.index.clone(), state.clone());
    Ok(state)
}

pub(crate) fn names_a_place_outside(path: &[u8]) -> bool {
    let separates = |byte: &u8| *byte == b'/' || (cfg!(windows) && *byte == b'\\');
    let path = path.strip_suffix(b"/").unwrap_or(path);
    path.split(separates)
        .any(|name| matches!(name, b"" | b"." | b".."))
        || (cfg!(windows) && path.get(1) == Some(&b':'))
}

fn read_index(index: &Path) -> Result<(Option<Stamp>, Option<Vec<u8>>), String> {
    for _ in 0..READ_ATTEMPTS {
        let mut file = match paneflow_home::open_regular_for_reading(index) {
            Ok((file, _)) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
            Err(error) => return Err(format!("cannot open {}: {error}", index.display())),
        };
        let metadata = |file: &std::fs::File| {
            file.metadata()
                .map(|metadata| Stamp::of(&metadata))
                .map_err(|error| format!("cannot stat {}: {error}", index.display()))
        };
        let before = metadata(&file)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {}: {error}", index.display()))?;
        if metadata(&file)? == before {
            return Ok((Some(before), Some(bytes)));
        }
    }
    Err(format!(
        "{} kept changing while it was read",
        index.display()
    ))
}

fn write_private_index(bytes: Option<&[u8]>) -> Result<PrivateFile, String> {
    let file = PrivateFile(scratch_path("index")?);
    if let Some(bytes) = bytes {
        std::fs::write(&file.0, bytes)
            .map_err(|error| format!("cannot write {}: {error}", file.0.display()))?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file.0)
            .and_then(|handle| handle.set_modified(SystemTime::UNIX_EPOCH + PRIVATE_INDEX_MTIME))
            .map_err(|error| format!("cannot date {}: {error}", file.0.display()))?;
    }
    Ok(file)
}

pub(crate) fn scratch_path(kind: &str) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let created = seconds(SystemTime::now());
    Ok(scratch_dir()?.join(format!(
        "{kind}-{created}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )))
}

pub(crate) fn private_scratch_folder(kind: &str) -> std::io::Result<PathBuf> {
    let folder = scratch_path(kind).map_err(std::io::Error::other)?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    Ok(folder)
}

const COPIES_OF_SETTINGS: &str = "settings_copy";

const PROGRAMS_THAT_REFUSE: &str = "refusing_programs";

#[cfg(unix)]
pub(crate) fn write_programs_that_refuse(
    programs: &[(OsString, String)],
) -> std::io::Result<PathBuf> {
    let folder = private_scratch_folder(PROGRAMS_THAT_REFUSE)?;
    let written = programs.iter().try_for_each(|(name, text)| {
        let program = folder.join(name);
        write_private_file(&program, text.as_bytes())?;
        let is_run_by_its_owner = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&program, is_run_by_its_owner)
    });
    if let Err(error) = written {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(error);
    }
    Ok(folder)
}

#[cfg(unix)]
pub(crate) fn date_the_use_of(folder: &Path) {
    let dated = std::fs::File::open(folder).and_then(|file| file.set_modified(SystemTime::now()));
    if let Err(error) = dated {
        log::warn!("git: cannot date {}: {error}", folder.display());
    }
}

const LOCK_OF_A_FOLDER: &str = "lock";

const TIME_TO_LOCK_A_FOLDER: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(crate) struct PrivateFolder {
    folder: PathBuf,
    kept: AtomicU64,
    lock: Option<std::fs::File>,
}

impl PrivateFolder {
    pub(crate) fn for_settings() -> Result<Self, String> {
        sweep_abandoned_copies(&scratch_dir()?, seconds(SystemTime::now()));
        let folder = private_scratch_folder(COPIES_OF_SETTINGS).map_err(cannot_copy)?;
        let mut kept = Self {
            folder,
            kept: AtomicU64::new(0),
            lock: None,
        };
        let lock = std::fs::File::create(kept.folder.join(LOCK_OF_A_FOLDER));
        let lock = lock.map_err(cannot_copy)?;
        lock.lock().map_err(cannot_copy)?;
        kept.lock = Some(lock);
        Ok(kept)
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn keep(&self, contents: &[u8]) -> Result<PathBuf, String> {
        let number = self.kept.fetch_add(1, Ordering::Relaxed);
        let file = self.folder.join(number.to_string());
        write_private_file(&file, contents).map_err(cannot_copy)?;
        Ok(file)
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        self.lock = None;
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            log::warn!("git: cannot remove {}: {error}", self.folder.display());
        }
    }
}

fn cannot_copy(error: impl std::fmt::Display) -> String {
    format!("Paneflow cannot copy your Git settings: {error}")
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

pub(crate) fn sweep_when_paneflow_starts(dir: &Path, now: u64) {
    sweep_stale(dir, now);
    sweep_abandoned_copies(dir, now);
}

fn sweep_abandoned_copies(dir: &Path, now: u64) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_old = name.to_str().is_some_and(|name| {
            name.starts_with(COPIES_OF_SETTINGS)
                && created_seconds(name).is_some_and(|created| {
                    now.saturating_sub(created) >= TIME_TO_LOCK_A_FOLDER.as_secs()
                })
        });
        let folder = entry.path();
        let is_in_use = || {
            std::fs::File::open(folder.join(LOCK_OF_A_FOLDER))
                .is_ok_and(|lock| lock.try_lock().is_err())
        };
        if is_old && !is_in_use() {
            let _ = std::fs::remove_dir_all(&folder);
        }
    }
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(contents)
}

fn scratch_dir() -> Result<PathBuf, String> {
    static DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = scratch_parent().join(SCRATCH_DIR_NAME);
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        sweep_when_paneflow_starts(&dir, seconds(SystemTime::now()));
        Ok(dir)
    })
    .clone()
}

fn created_seconds(name: &str) -> Option<u64> {
    name.split('-').nth(1)?.parse().ok()
}

fn may_hold_work(folder: &Path) -> bool {
    let is_a_repository = folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| REPOSITORY_KINDS.iter().any(|kind| name.starts_with(kind)));
    is_a_repository
        && [".git", "repository"]
            .iter()
            .map(|name| folder.join(name))
            .any(|git_dir| stores_objects(&git_dir) || a_checkout_names(&git_dir, folder))
}

fn own_folder(path: PathBuf) -> Option<PathBuf> {
    path.symlink_metadata()
        .is_ok_and(|found| found.is_dir())
        .then_some(path)
}

fn stores_objects(git_dir: &Path) -> bool {
    own_folder(git_dir.join("objects")).is_some_and(|objects| {
        std::fs::read_dir(objects).map_or(true, |mut entries| {
            entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() != "info"))
        })
    })
}

fn a_checkout_names(git_dir: &Path, folder: &Path) -> bool {
    own_folder(git_dir.join("worktrees"))
        .and_then(|worktrees| std::fs::read_dir(worktrees).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with(COPIED_ENTRY)
        })
        .filter_map(|entry| {
            let pointer = entry.path().join("gitdir");
            let named = crate::pointers::read(&pointer).ok()??;
            let named =
                crate::pointers::place_named_in(&pointer, &entry.path(), named.trim_end()).ok()?;
            named.parent().map(Path::to_path_buf)
        })
        .filter(|checkout| !crate::worktree::path_starts_with(checkout, folder))
        .filter_map(|checkout| crate::worktree::worktree_git_dir(&checkout))
        .any(|named| crate::worktree::path_starts_with(&named, folder))
}

pub(crate) fn sweep_stale(dir: &Path, now: u64) {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in listing.flatten() {
        let name = entry.file_name();
        let name = name.to_str();
        if name.is_some_and(|name| name.starts_with(COPIES_OF_SETTINGS)) {
            continue;
        }
        let is_past = |then: u64| now.saturating_sub(then) > STALE_SCRATCH_AGE.as_secs();
        let path = entry.path();
        let was_used_lately = || {
            name.is_some_and(|name| name.starts_with(PROGRAMS_THAT_REFUSE))
                && path
                    .metadata()
                    .and_then(|folder| folder.modified())
                    .is_ok_and(|used| !is_past(seconds(used)))
        };
        let stale = name.and_then(created_seconds).is_none_or(is_past) && !was_used_lately();
        if stale && may_hold_work(&path) {
            log::warn!(
                "git: {} is kept, because it may hold commits or a worktree may use it",
                path.display()
            );
        } else if stale {
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

#[cfg(not(any(test, feature = "test-support")))]
fn scratch_parent() -> PathBuf {
    paneflow_home::cache_dir().unwrap_or_else(std::env::temp_dir)
}

#[cfg(any(test, feature = "test-support"))]
fn scratch_parent() -> PathBuf {
    crate::fixture::private_temp_root().join("cache")
}

fn list_entries(
    cwd: &Path,
    private_index: &Path,
    filters: &FilterDrivers,
    deadline: Instant,
) -> Result<Vec<IndexEntry>, String> {
    let mut command = git(
        GitProfile::Probe,
        ["ls-files", "--stage", "--debug", "-z", "--full-name"],
    );
    command.current_dir(cwd);
    command.env("GIT_INDEX_FILE", private_index);
    filters.remember_in(&mut command)?;
    let stdout = stdout_of(command, deadline, LISTING_STDOUT_CAP)?;
    parse_debug_listing(&stdout)
}

fn take_line<'a>(rest: &mut &'a [u8]) -> Result<&'a str, String> {
    let end = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or("an ls-files debug block is truncated")?;
    let line = std::str::from_utf8(&rest[..end]).map_err(|_| "a debug line is not UTF-8")?;
    *rest = &rest[end + 1..];
    Ok(line)
}

fn debug_field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split('\t')
        .find_map(|part| part.trim().strip_prefix(name))
        .map(str::trim)
}

pub(crate) fn parse_debug_listing(listing: &[u8]) -> Result<Vec<IndexEntry>, String> {
    let mut entries = Vec::new();
    let mut rest = listing;
    while !rest.is_empty() {
        let header_end = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or("an ls-files record has no NUL terminator")?;
        let header = &rest[..header_end];
        rest = &rest[header_end + 1..];
        let tab = header
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("an ls-files record has no tab")?;
        let meta =
            std::str::from_utf8(&header[..tab]).map_err(|_| "an ls-files record is not ASCII")?;
        let path = header[tab + 1..].to_vec();
        let mut fields = meta.split(' ');
        let (Some(mode), Some(oid), Some(stage), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(format!("unexpected ls-files record {meta}"));
        };
        let _ctime = take_line(&mut rest)?;
        let mtime_line = take_line(&mut rest)?;
        let _dev = take_line(&mut rest)?;
        let _uid = take_line(&mut rest)?;
        let size_line = take_line(&mut rest)?;
        let recorded_mtime = debug_field(mtime_line, "mtime:")
            .and_then(|value| value.split(':').next())
            .and_then(|seconds| seconds.parse().ok())
            .ok_or_else(|| format!("no mtime in {mtime_line:?}"))?;
        let recorded_size = debug_field(size_line, "size:")
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| format!("no size in {size_line:?}"))?;
        let flags = debug_field(size_line, "flags:")
            .and_then(|value| u32::from_str_radix(value, 16).ok())
            .ok_or_else(|| format!("no flags in {size_line:?}"))?;
        entries.push(IndexEntry {
            path,
            mode: u32::from_str_radix(mode, 8).map_err(|_| format!("bad mode {mode}"))?,
            oid: oid.to_string(),
            stage: stage.parse().map_err(|_| format!("bad stage {stage}"))?,
            recorded_size,
            recorded_mtime,
            flags,
        });
    }
    Ok(entries)
}
