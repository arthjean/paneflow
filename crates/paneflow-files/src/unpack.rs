use std::ffi::OsStr;
use std::fs::{self, File, FileTimes};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_home::held::{Folder, Held, Names, NewFile, cause};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::archive::{Broken, Entry, Kind, Reader, Stamp};
use crate::budget::{NoMemory, Share};
use crate::counted::{Counted, CountedMap};
use crate::local::{folder_named, opened, shown};
use crate::names::{check_name, quoted};
use crate::pack::{DEEPEST, Totals};
use crate::problem::{Problem, Reason, is_full};
use crate::reach::{Reach, below};
use crate::rename::while_it_is_held;
use crate::staging::{Closed, Staging, remove_tree};

const CHUNK: usize = 64 * 1024;
const ROOM_CHECK: u64 = 16 * 1024 * 1024;
const ENTRY_ON_DISK: u64 = 4096;
const MOST_FAILURES_TOLD: usize = 10_000;
const MOST_TEXT_TOLD: usize = 16 * 1024 * 1024;
const COPIES_OF_A_PATH: usize = 12;
const COPIES_OF_A_TARGET: usize = 10;
const KEPT_FOR_A_LEVEL: usize = 512;

#[derive(Debug)]
pub struct Destination {
    folder: Arc<Folder>,
    name: Option<String>,
}

impl Destination {
    pub fn find(path: &Path, must_be_a_folder: bool, roots: u64) -> Result<Self, Problem> {
        if fs::metadata(path).is_ok_and(|told| told.is_dir()) {
            return Ok(Self {
                folder: Arc::new(opened(path)?),
                name: None,
            });
        }
        let refuse = |why: &str| {
            Err(Problem::new(
                Reason::BadPath,
                format!("{} {why}", shown(path)),
            ))
        };
        if must_be_a_folder {
            folder_named(path)?;
        }
        if roots != 1 {
            return refuse("is not a folder, and several files cannot share one name");
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return refuse("is not a place for a file");
        };
        let Some(name) = name.to_str() else {
            return refuse("is not UTF-8");
        };
        check_name(name)?;
        Ok(Self {
            folder: Arc::new(opened(folder)?),
            name: Some(name.to_string()),
        })
    }

    pub fn named(&self, name: &str) -> Result<Self, Problem> {
        check_name(name)?;
        Ok(Self {
            folder: Arc::clone(&self.folder),
            name: Some(name.to_string()),
        })
    }

    pub fn path(&self) -> PathBuf {
        match &self.name {
            Some(name) => self.folder.path().join(name),
            None => self.folder.path().to_path_buf(),
        }
    }

    pub fn check(&self, size: u64, left_free: u64, replace: bool) -> Result<(), Problem> {
        if let Some(name) = &self.name
            && !replace
            && matches!(self.folder.kind_of(OsStr::new(name)), Ok(Some(_)))
        {
            return Err(Problem::new(
                Reason::Exists,
                format!("{} already exists", shown(&self.path())),
            ));
        }
        self.check_room(size, left_free)
    }

    fn check_room(&self, size: u64, left_free: u64) -> Result<(), Problem> {
        let Ok(free) = self.folder.free_space() else {
            return Ok(());
        };
        if size.saturating_add(left_free) <= free {
            return Ok(());
        }
        Err(Problem::new(
            Reason::NoSpace,
            format!(
                "the copy needs {size} bytes and must leave {left_free} free, but {} has {free} free",
                shown(self.folder.path())
            ),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub path: String,
    #[serde(flatten)]
    pub problem: Problem,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub placed: u64,
    pub failed: u64,
    pub failures: Vec<Failure>,
    #[serde(skip)]
    text_told: usize,
}

impl Report {
    fn fail(&mut self, share: &Share, path: &str, entries: u64, problem: Problem) {
        self.failed += entries;
        let text = path.len() + problem.message.len();
        if self.failures.len() < MOST_FAILURES_TOLD
            && self.text_told + text <= MOST_TEXT_TOLD
            && share.make_room(&mut self.failures, 1).is_ok()
            && share.take(path.len() + problem.message.capacity()).is_ok()
        {
            self.text_told += text;
            self.failures.push(Failure {
                path: path.to_string(),
                problem,
            });
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("{0}")]
    Broken(String),
    #[error("{0}")]
    NoSpace(String),
    #[error(transparent)]
    NoMemory(#[from] NoMemory),
    #[error("the copy was cut: {0}")]
    Cut(io::Error),
    #[error("{0}")]
    Failed(String),
}

impl From<Broken> for Refusal {
    fn from(broken: Broken) -> Self {
        match broken {
            Broken::Malformed(why) => Self::Broken(why),
            Broken::Read(error) => Self::Cut(error),
            Broken::NoMemory(refused) => Self::NoMemory(refused),
        }
    }
}

fn broken<T>(why: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::Broken(why.into()))
}

#[derive(Clone, Copy)]
enum Known {
    Made { mode: u32, modified: Option<Stamp> },
    Failed,
}

struct Link {
    path: String,
    target: String,
    to_folder: bool,
}

#[derive(Debug)]
pub struct Placed {
    share: Arc<Share>,
    folder: Arc<Folder>,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub path: String,
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<String>,
}

fn told_as_text(seal: Sha256) -> String {
    use std::fmt::Write as _;

    seal.finalize()
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

pub fn seal_of(mut content: impl Read) -> io::Result<String> {
    let mut seal = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    loop {
        match content.read(&mut buffer) {
            Ok(0) => return Ok(told_as_text(seal)),
            Ok(count) => seal.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub entries: u64,
    pub named: Vec<Arrived>,
    #[serde(skip)]
    text: usize,
}

impl Inventory {
    const MOST_NAMED: usize = 10_000;
    const MOST_TEXT: usize = 1024 * 1024;

    fn add(&mut self, path: &str, kind: &Kind) {
        self.entries += 1;
        if self.named.len() < Self::MOST_NAMED && self.text + path.len() <= Self::MOST_TEXT {
            self.text += path.len();
            self.named.push(Arrived {
                path: path.to_owned(),
                size: match kind {
                    Kind::File { size } => Some(*size),
                    _ => None,
                },
                seal: None,
            });
        }
    }

    fn seal(&mut self, path: &str, seal: Sha256) {
        if let Some(last) = self.named.last_mut().filter(|last| last.path == path) {
            last.seal = Some(told_as_text(seal));
        }
    }

    fn take_back(&mut self, path: &str) {
        self.entries = self.entries.saturating_sub(1);
        if self.named.last().is_some_and(|last| last.path == path) {
            self.named.pop();
        }
    }
}

pub struct RetainedFile {
    pub file: File,
    pub name: String,
    pub seal: Option<String>,
    pub staging: Closed,
}

pub struct RetainedFolder {
    pub path: PathBuf,
    pub inventory: Inventory,
    pub staging: Closed,
}

impl RetainedFile {
    pub fn left_in(
        home: &Path,
        journal: &Path,
        id: &str,
        name: String,
        seal: Option<String>,
    ) -> Result<Option<Self>, Problem> {
        let Some(staging) = Closed::left_in(home, journal, id)? else {
            return Ok(None);
        };
        let Some((folder, Held::Other)) = staging.holding(&name)? else {
            return Ok(None);
        };
        let path = folder.path().join(&name);
        if fs::symlink_metadata(&path).is_ok_and(|told| !told.is_file()) {
            return Ok(None);
        }
        let file = folder
            .file(OsStr::new(&name))
            .map_err(|error| Problem::of(&error, &shown(&path)))?;
        Ok(Some(Self {
            file,
            name,
            seal,
            staging,
        }))
    }
}

impl RetainedFolder {
    pub fn left_in(
        home: &Path,
        journal: &Path,
        id: &str,
        name: &str,
        inventory: Inventory,
    ) -> Result<Option<Self>, Problem> {
        let Some(staging) = Closed::left_in(home, journal, id)? else {
            return Ok(None);
        };
        let Some((folder, Held::Folder)) = staging.holding(name)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            path: folder.path().join(name),
            inventory,
            staging,
        }))
    }

    pub fn find_changed(&self, unchecked: &mut Vec<Arrived>) -> Vec<String> {
        let Ok(tree) = self.staging.tree() else {
            return Vec::new();
        };
        let mut tree = Reach::new(Arc::new(tree));
        let mut changed = Vec::new();
        unchecked.retain(|arrived| {
            let (Some(size), Some(seal)) = (arrived.size, &arrived.seal) else {
                return false;
            };
            let read = tree.above(&arrived.path).and_then(|(folder, name)| {
                let file = folder.file(name)?;
                if file.metadata()?.len() != size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                seal_of(file)
            });
            let Ok(read) = read else {
                return true;
            };
            if read != *seal {
                changed.push(arrived.path.clone());
            }
            false
        });
        changed
    }
}

pub struct Staged {
    largest_file: Option<u64>,
    inventory: Option<Inventory>,
    share: Arc<Share>,
    destination: Destination,
    staging: Staging,
}

pub struct Received {
    share: Arc<Share>,
    inventory: Inventory,
    destination: Destination,
    staging: Staging,
    folders: CountedMap<String, Known>,
    report: Report,
    told: u64,
}

struct Placing {
    share: Arc<Share>,
    from: Reach,
    to: Reach,
    destination: PathBuf,
    folders: CountedMap<String, Known>,
    report: Report,
    replace: bool,
}

pub struct Parked {
    share: Arc<Share>,
    destination: Destination,
    staging: Closed,
    folders: CountedMap<String, Known>,
    report: Report,
    told: u64,
}

struct Receiving<'a, R> {
    share: Arc<Share>,
    reader: Reader<R>,
    tree: Reach,
    destination: &'a Destination,
    announced: Totals,
    largest_file: Option<u64>,
    inventory: Option<Inventory>,
    left_free: u64,
    seen: Totals,
    written: u64,
    folders: CountedMap<String, Known>,
    links: Counted<Link>,
    longest_path: usize,
    longest_target: usize,
    deepest: usize,
    last_file: Option<String>,
    report: Report,
    told: u64,
}

fn checked(path: &str) -> Result<&str, Refusal> {
    if path.starts_with('/') {
        return broken(format!("{} is not a relative path", quoted(path)));
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    if path
        .split('/')
        .any(|part| matches!(part, "" | "." | "..") || part.contains('\0'))
    {
        return broken(format!("{} has a part that is not a name", quoted(path)));
    }
    if path.split('/').count() > DEEPEST {
        return broken(format!("{} is too deep", quoted(path)));
    }
    Ok(path)
}

fn path_under(destination: &Destination, path: &str) -> Result<String, Refusal> {
    let path = checked(path)?;
    let Some(name) = &destination.name else {
        return Ok(path.to_string());
    };
    let inside = path.find('/').map_or("", |at| &path[at..]);
    Ok([name, inside].concat())
}

impl<R: Read> Receiving<'_, R> {
    fn receive(&mut self) -> Result<(), Refusal> {
        self.stretch(0)?;
        while let Some(entry) = self.reader.next_entry()? {
            if let Kind::Failed(problem) = entry.kind {
                self.told_failed(&entry.path, problem)?;
                continue;
            }
            self.last_file = None;
            self.take(entry)?;
        }
        if self.seen.entries == 0 && self.report.failed == 0 {
            return broken("the tar holds nothing");
        }
        let links = std::mem::replace(&mut self.links, Counted::new(&self.share));
        for link in links.iter() {
            self.make_link(link)?;
        }
        Ok(())
    }

    fn stretch(&mut self, path: usize) -> Result<(), NoMemory> {
        let path = self.destination.folder.path().as_os_str().len() + 1 + path;
        if path > self.longest_path {
            self.share
                .take(COPIES_OF_A_PATH * (path - self.longest_path))?;
            self.longest_path = path;
        }
        Ok(())
    }

    fn stretch_target(&mut self, target: usize) -> Result<(), NoMemory> {
        if target > self.longest_target {
            self.share
                .take(COPIES_OF_A_TARGET * (target - self.longest_target))?;
            self.longest_target = target;
        }
        Ok(())
    }

    fn told_failed(&mut self, path: &str, problem: Problem) -> Result<(), Refusal> {
        self.stretch(path.len())?;
        let path = path_under(self.destination, path)?;
        if self.last_file.take().is_some_and(|last| last == path) {
            self.tree
                .above(&path)
                .and_then(|(folder, name)| folder.delete_file(name))
                .map_err(|error| Refusal::Failed(format!("{path}: {}", cause(&error))))?;
            if let Some(inventory) = &mut self.inventory {
                inventory.take_back(&path);
            }
        }
        self.report.fail(&self.share, &path, 1, problem);
        self.told += 1;
        if self.report.failed > self.announced.entries.saturating_add(crate::MOST_ENTRIES) {
            return broken("the tar tells too many failures");
        }
        Ok(())
    }

    fn take(&mut self, entry: Entry) -> Result<(), Refusal> {
        self.stretch(entry.path.len())?;
        let path = path_under(self.destination, &entry.path)?;
        self.seen.entries += 1;
        if self.seen.entries > self.announced.entries {
            return broken(format!(
                "the tar has more than the {} entries announced",
                self.announced.entries
            ));
        }
        let (above, name) = path.rsplit_once('/').unwrap_or(("", &path));
        if above.is_empty() {
            self.seen.roots += 1;
            if self.seen.roots > self.announced.roots {
                return broken(format!(
                    "the tar has more than the {} top-level entries announced",
                    self.announced.roots
                ));
            }
        } else {
            match self.folders.get(above) {
                Some(Known::Made { .. }) => {}
                Some(Known::Failed) => {
                    self.report.failed += 1;
                    if entry.kind == Kind::Folder {
                        self.keep_folder(path, Known::Failed)?;
                    }
                    return Ok(());
                }
                None => {
                    return broken(format!(
                        "{} is not inside a folder that comes before it",
                        quoted(&path)
                    ));
                }
            }
        }
        if let Kind::File { size } = entry.kind {
            if let Some(most) = self.largest_file.filter(|most| size > *most) {
                return broken(format!(
                    "{path:?} has {size} bytes, and a file may have at most {most}"
                ));
            }
            self.seen.size = self.seen.size.saturating_add(size);
            if self.seen.size > self.announced.size {
                return broken(format!(
                    "the tar has more than the {} bytes announced",
                    self.announced.size
                ));
            }
        }
        self.count_on_disk(ENTRY_ON_DISK)?;
        self.share.take(Names::most_memory_for(name.len()))?;
        if let Err(problem) = check_name(name) {
            return self.fail(&path, &entry.kind, problem);
        }
        if let Some(inventory) = &mut self.inventory {
            inventory.add(&path, &entry.kind);
        }
        match entry.kind {
            Kind::Folder => self.make_folder(path, entry.mode, entry.modified),
            Kind::File { size } => self.write_file(path, size, entry.mode, entry.modified),
            Kind::Link { target, to_folder } => {
                self.stretch_target(target.len())?;
                let text = path.capacity() + target.capacity();
                let link = Link {
                    path,
                    target,
                    to_folder,
                };
                Ok(self.links.push(link, text)?)
            }
            Kind::Failed(_) => Ok(()),
        }
    }

    fn fail(&mut self, path: &str, kind: &Kind, problem: Problem) -> Result<(), Refusal> {
        if *kind == Kind::Folder && self.folders.get(path).is_some() {
            return broken(format!("{} appears twice in the tar", quoted(path)));
        }
        self.report.fail(&self.share, path, 1, problem);
        if *kind == Kind::Folder {
            self.keep_folder(path.to_string(), Known::Failed)?;
        }
        Ok(())
    }

    fn keep_folder(&mut self, path: String, known: Known) -> Result<(), Refusal> {
        let depth = path.split('/').count();
        if depth > self.deepest {
            let base = self.destination.folder.path().as_os_str().len();
            self.share
                .take((depth - self.deepest) * (base + KEPT_FOR_A_LEVEL))?;
            self.deepest = depth;
        }
        self.share.take(path.len())?;
        let text = path.capacity();
        self.folders.insert(path, known, text)?;
        Ok(())
    }

    fn count_on_disk(&mut self, size: u64) -> Result<(), Refusal> {
        let before = self.written / ROOM_CHECK;
        self.written = self.written.saturating_add(size);
        if self.written / ROOM_CHECK > before {
            self.destination
                .check_room(0, self.left_free)
                .map_err(|problem| Refusal::NoSpace(problem.message))?;
        }
        Ok(())
    }

    fn refused(&mut self, path: &str, error: &io::Error) -> Result<Problem, Refusal> {
        if is_full(error) {
            return Err(Refusal::NoSpace(format!("{path}: {}", cause(error))));
        }
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Ok(Problem::of(error, path));
        }
        let is_the_same_name = self
            .tree
            .above(path)
            .and_then(|(folder, name)| Ok(folder.list()?.iter().any(|there| there == name)))
            .unwrap_or(false);
        if is_the_same_name {
            return broken(format!("{} appears twice in the tar", quoted(path)));
        }
        Ok(Problem::new(
            Reason::Exists,
            format!("{path}: another entry of the copy has the same name on this disk"),
        ))
    }

    fn make_folder(
        &mut self,
        path: String,
        mode: u32,
        modified: Option<Stamp>,
    ) -> Result<(), Refusal> {
        let made = self
            .tree
            .above(&path)
            .and_then(|(folder, name)| folder.new_private_folder(name).map(drop));
        if let Err(error) = made {
            let problem = self.refused(&path, &error)?;
            return self.fail(&path, &Kind::Folder, problem);
        }
        self.keep_folder(path, Known::Made { mode, modified })
    }

    fn write_file(
        &mut self,
        path: String,
        size: u64,
        mode: u32,
        modified: Option<Stamp>,
    ) -> Result<(), Refusal> {
        let kind = Kind::File { size };
        let made = self
            .tree
            .above(&path)
            .and_then(|(folder, name)| folder.new_private_file(name));
        let file = match made {
            Ok(file) => file,
            Err(error) => {
                let problem = self.refused(&path, &error)?;
                return self.fail(&path, &kind, problem);
            }
        };
        let mut buffer = vec![0; usize::try_from(size).map_or(CHUNK, |size| size.min(CHUNK))];
        let mut seal = self.inventory.is_some().then(Sha256::new);
        loop {
            let count = self.reader.data(&mut buffer)?;
            if count == 0 {
                break;
            }
            if let Err(error) = file.file().write_all(&buffer[..count]) {
                let problem = self.refused(&path, &error)?;
                self.discard(&path, &file)?;
                return self.fail(&path, &kind, problem);
            }
            if let Some(seal) = &mut seal {
                seal.update(&buffer[..count]);
            }
            self.count_on_disk(count as u64)?;
        }
        if let (Some(inventory), Some(seal)) = (&mut self.inventory, seal) {
            inventory.seal(&path, seal);
        }
        keep_marks(file.file(), mode, modified);
        self.last_file = Some(path);
        Ok(())
    }

    fn discard(&mut self, path: &str, file: &NewFile) -> Result<(), Refusal> {
        self.tree
            .above(path)
            .and_then(|(folder, _)| folder.discard(file))
            .map_err(|error| Refusal::Failed(format!("{path}: {}", cause(&error))))
    }

    fn make_link(&mut self, link: &Link) -> Result<(), Refusal> {
        let to_folder = link.to_folder || self.leads_to_a_folder(link);
        let made = self
            .tree
            .above(&link.path)
            .and_then(|(folder, name)| folder.new_link(name, &link.target, to_folder));
        if let Err(error) = made {
            let problem = if cause(&error).raw_os_error() == LINKS_NEED_A_PRIVILEGE {
                Problem::new(
                    Reason::Unsupported,
                    "Windows lets this account create no symbolic link; turn on Developer Mode",
                )
            } else {
                self.refused(&link.path, &error)?
            };
            self.report.fail(&self.share, &link.path, 1, problem);
        }
        Ok(())
    }

    fn leads_to_a_folder(&self, link: &Link) -> bool {
        if link.target.starts_with('/') {
            return false;
        }
        let mut at = String::with_capacity(link.path.len() + 1 + link.target.len());
        at.push_str(link.path.rsplit_once('/').map_or("", |(above, _)| above));
        for part in link.target.split('/') {
            match part {
                "" | "." => {}
                ".." if at.is_empty() => return false,
                ".." => at.truncate(at.rfind('/').unwrap_or(0)),
                name => {
                    if !at.is_empty() {
                        at.push('/');
                    }
                    at.push_str(name);
                }
            }
        }
        self.folders.get(at.as_str()).is_some()
    }
}

const LINKS_NEED_A_PRIVILEGE: Option<i32> = if cfg!(windows) { Some(1314) } else { None };

fn keep_marks(file: &File, mode: u32, modified: Option<Stamp>) {
    if let Some(time) = modified.and_then(Stamp::time) {
        let _ = file.set_times(FileTimes::new().set_modified(time));
    }
    #[cfg(unix)]
    let _ = file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode));
    #[cfg(not(unix))]
    if mode & 0o200 == 0
        && let Ok(told) = file.metadata()
        && told.is_file()
    {
        let mut permissions = told.permissions();
        permissions.set_readonly(true);
        let _ = file.set_permissions(permissions);
    }
}

impl Staged {
    pub fn beside(
        destination: Destination,
        journal: Option<&Path>,
        share: Arc<Share>,
    ) -> Result<Self, Problem> {
        let staging = Staging::beside(Arc::clone(&destination.folder), journal)
            .map_err(|error| Problem::of(&error, &shown(destination.folder.path())))?;
        Ok(Self {
            largest_file: None,
            inventory: None,
            share,
            destination,
            staging,
        })
    }

    #[must_use]
    pub fn with_files_up_to(self, largest_file: Option<u64>) -> Self {
        Self {
            largest_file,
            ..self
        }
    }

    #[must_use]
    pub fn with_an_inventory(self) -> Self {
        Self {
            inventory: Some(Inventory::default()),
            ..self
        }
    }

    pub fn receive(
        self,
        from: impl Read,
        announced: Totals,
        left_free: u64,
    ) -> Result<Received, Refusal> {
        let mut receiving = Receiving {
            reader: Reader::sharing(from, Arc::clone(&self.share)),
            share: Arc::clone(&self.share),
            tree: Reach::new(Arc::clone(self.staging.folder())),
            destination: &self.destination,
            announced,
            largest_file: self.largest_file,
            inventory: self.inventory,
            left_free,
            seen: Totals::default(),
            written: 0,
            folders: CountedMap::new(&self.share),
            links: Counted::new(&self.share),
            longest_path: 0,
            longest_target: 0,
            deepest: 0,
            last_file: None,
            report: Report::default(),
            told: 0,
        };
        receiving.receive()?;
        let Receiving {
            folders,
            report,
            told,
            inventory,
            ..
        } = receiving;
        Ok(Received {
            inventory: inventory.unwrap_or_default(),
            folders,
            report,
            told,
            share: self.share,
            destination: self.destination,
            staging: self.staging,
        })
    }
}

impl Received {
    pub fn retain_only_file(self) -> Result<RetainedFile, Problem> {
        if let Some(problem) = self.first_failure() {
            return Err(problem.clone());
        }
        let folder = self.staging.folder();
        let failed = |error: &io::Error| Problem::of(error, &shown(folder.path()));
        let mut names = folder.list().map_err(|error| failed(&error))?;
        let (Some(name), None) = (names.pop(), names.pop()) else {
            return Err(Problem::new(
                Reason::BadPath,
                "the copy must hold one regular file",
            ));
        };
        let file = folder.file(&name).map_err(|error| failed(&error))?;
        Ok(RetainedFile {
            file,
            name: name.to_string_lossy().into_owned(),
            seal: self.inventory.named.into_iter().find_map(|told| told.seal),
            staging: self.staging.close(),
        })
    }

    pub fn retain_only_folder(self) -> Result<RetainedFolder, Problem> {
        if let Some(problem) = self.first_failure() {
            return Err(problem.clone());
        }
        self.retain_folder_without_what_was_told_failed()
    }

    pub fn retain_folder_without_what_was_told_failed(self) -> Result<RetainedFolder, Problem> {
        if self.report.failed > self.told {
            return Err(self.first_failure().cloned().unwrap_or_else(|| {
                Problem::new(Reason::Failed, "a part of the copy could not be written")
            }));
        }
        let folder = self.staging.folder();
        let failed = |error: &io::Error| Problem::of(error, &shown(folder.path()));
        let mut names = folder.list().map_err(|error| failed(&error))?;
        let (Some(name), None) = (names.pop(), names.pop()) else {
            return Err(Problem::new(
                Reason::BadPath,
                "the copy must hold one folder",
            ));
        };
        if !matches!(folder.kind_of(&name), Ok(Some(Held::Folder))) {
            return Err(Problem::new(
                Reason::BadPath,
                "the copy must hold one folder",
            ));
        }
        Ok(RetainedFolder {
            path: folder.path().join(name),
            inventory: self.inventory,
            staging: self.staging.close(),
        })
    }

    pub const fn failed(&self) -> u64 {
        self.report.failed
    }

    pub fn failures(&self) -> &[Failure] {
        &self.report.failures
    }

    pub fn first_failure(&self) -> Option<&Problem> {
        self.report.failures.first().map(|failure| &failure.problem)
    }

    fn placing(self, replace: bool) -> (Placing, Staging) {
        let Self {
            share,
            destination,
            staging,
            folders,
            report,
            told: _,
            inventory: _,
        } = self;
        let placing = Placing {
            share,
            from: Reach::new(Arc::clone(staging.folder())),
            to: Reach::new(Arc::clone(&destination.folder)),
            destination: destination.folder.path().to_path_buf(),
            folders,
            report,
            replace,
        };
        (placing, staging)
    }

    pub fn is_a_folder(&self) -> bool {
        let folder = self.staging.folder();
        let names = folder.list().unwrap_or_default();
        !names.is_empty()
            && names
                .iter()
                .all(|name| matches!(folder.kind_of(name), Ok(Some(Held::Folder))))
    }

    pub fn park(self) -> Parked {
        Parked {
            share: self.share,
            destination: self.destination,
            staging: self.staging.close(),
            folders: self.folders,
            told: self.told,
            report: self.report,
        }
    }

    fn place_under_a_free_name(self) -> Result<Placed, Problem> {
        if let Some(problem) = self.first_failure() {
            return Err(problem.clone());
        }
        let to = Arc::clone(&self.destination.folder);
        let (mut placing, staging) = self.placing(false);
        let failed = |error: &io::Error| Problem::of(error, &shown(to.path()));
        let mut names = placing.names_in("").map_err(|error| failed(&error))?;
        let (Some(name), None) = (names.pop(), names.pop()) else {
            return Err(Problem::new(
                Reason::Failed,
                "the copy does not hold exactly one entry",
            ));
        };
        let name = name.to_string_lossy().into_owned();
        let name = name.as_str();
        let is_a_folder = placing.is_a_folder(name);
        if is_a_folder {
            placing.settle_inside(name);
        }
        placing.from.let_go();
        for number in 1..=MOST_NUMBERED {
            let free = numbered(name, number, is_a_folder);
            let moved = while_it_is_held(|| {
                staging
                    .folder()
                    .move_to(OsStr::new(name), &to, OsStr::new(&free), false)
            });
            match moved {
                Ok(()) => {
                    if let Some(known) = placing.folders.get(name) {
                        known.mark(&mut placing.to, &free);
                    }
                    return Ok(Placed {
                        share: Arc::clone(&placing.share),
                        folder: to,
                        name: free,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failed(&error)),
            }
        }
        Err(Problem::new(
            Reason::Exists,
            format!("{name:?} and its {MOST_NUMBERED} next names are taken"),
        ))
    }

    pub fn place(self, replace: bool) -> Result<Report, Problem> {
        let (mut placing, staging) = self.placing(replace);
        let names = placing
            .names_in("")
            .map_err(|error| Problem::of(&error, &shown(staging.folder().path())))?;
        placing.each_below("", names, Placing::place_entry);
        Ok(placing.report)
    }
}

impl Parked {
    pub const MOST_MEMORY: usize = 1024;

    pub fn place_under_a_free_name(self) -> Result<Placed, Problem> {
        let folder = shown(self.destination.folder.path());
        let staging = self.staging.open();
        let received = Received {
            inventory: Inventory::default(),
            share: self.share,
            destination: self.destination,
            staging: staging.map_err(|error| Problem::of(&error, &folder))?,
            folders: self.folders,
            report: self.report,
            told: self.told,
        };
        received.place_under_a_free_name()
    }
}

const MOST_NUMBERED: u32 = 10_000;

pub fn numbered(name: &str, number: u32, is_a_folder: bool) -> String {
    if number == 1 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, extension)) if !is_a_folder && !stem.is_empty() => {
            format!("{stem} {number}.{extension}")
        }
        _ => format!("{name} {number}"),
    }
}

impl Placed {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> PathBuf {
        self.folder.path().join(&self.name)
    }

    pub fn undo(self) -> Result<(), Problem> {
        let name = OsStr::new(&self.name);
        let undone = match self.folder.kind_of(name) {
            Ok(Some(Held::Folder)) => remove_tree(|unlocking| {
                self.folder
                    .delete_whole_named_in(name, unlocking, &|bytes| self.share.take(bytes).is_ok())
            }),
            Ok(Some(Held::Other)) => {
                let _ = self.folder.unlock(name);
                while_it_is_held(|| self.folder.delete_file(name))
            }
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        undone.map_err(|error| Problem::of(&error, &shown(&self.path())))
    }
}

impl Placing {
    fn names_in(&mut self, path: &str) -> io::Result<Names> {
        let mut names = self.from.at(path)?.list()?;
        names.sort_to_pop_in_order();
        Ok(names)
    }

    fn each_below(&mut self, path: &str, mut names: Names, mut each: impl FnMut(&mut Self, &str)) {
        while let Some(name) = names.pop() {
            each(self, &below(path, &name.to_string_lossy()));
        }
    }

    fn is_a_folder(&mut self, path: &str) -> bool {
        self.from
            .above(path)
            .and_then(|(folder, name)| folder.kind_of(name))
            .is_ok_and(|kind| kind == Some(Held::Folder))
    }

    fn taken_by(&mut self, path: &str) -> io::Result<Option<Held>> {
        let (folder, name) = self.to.above(path)?;
        folder.kind_of(name)
    }

    fn entries_in(&mut self, path: &str) -> u64 {
        if path.split('/').count() > DEEPEST || !self.is_a_folder(path) {
            return 1;
        }
        let names = self.names_in(path).unwrap_or_default();
        let mut entries = 1;
        self.each_below(path, names, |placing, path| {
            entries += placing.entries_in(path);
        });
        entries
    }

    fn shown(&self, path: &str) -> String {
        let mut place = self.destination.clone();
        place.extend(path.split('/'));
        shown(&place)
    }

    fn place_entry(&mut self, path: &str) {
        if self.is_a_folder(path) {
            self.place_folder(path);
        } else {
            self.place_file(path);
        }
    }

    fn give_up(&mut self, path: &str, problem: Problem) {
        let entries = self.entries_in(path);
        self.report.fail(&self.share, path, entries, problem);
    }

    fn fail(&mut self, path: &str, error: &io::Error) {
        let problem = Problem::of(error, &self.shown(path));
        self.give_up(path, problem);
    }

    fn refuse(&mut self, path: &str, why: &str) {
        let problem = Problem::new(Reason::Exists, format!("{} {why}", self.shown(path)));
        self.give_up(path, problem);
    }

    fn move_there(&mut self, path: &str, in_place_of_another: bool) -> io::Result<()> {
        while_it_is_held(|| {
            let (from, name) = self.from.above(path)?;
            let (to, _) = self.to.above(path)?;
            from.move_to(name, to, name, in_place_of_another)
        })
    }

    fn place_file(&mut self, path: &str) {
        let moved = match self.move_there(path, false) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !self.replace {
                    return self.refuse(path, "already exists and was kept");
                }
                if matches!(self.taken_by(path), Ok(Some(Held::Folder))) {
                    return self.refuse(path, "is a folder, which a file never replaces");
                }
                let _ = self
                    .from
                    .above(path)
                    .and_then(|(folder, name)| folder.file(name))
                    .and_then(|file| file.sync_all());
                self.move_there(path, true)
            }
            moved => moved,
        };
        match moved {
            Ok(()) => self.report.placed += 1,
            Err(error) => self.fail(path, &error),
        }
    }

    fn place_folder(&mut self, path: &str) {
        const NOT_A_FOLDER: &str = "is not a folder, and a folder never replaces it";

        let mut is_new = false;
        match self.taken_by(path) {
            Ok(Some(Held::Folder)) => {}
            Ok(Some(Held::Other)) => return self.refuse(path, NOT_A_FOLDER),
            Ok(None) => {
                let entries = self.entries_in(path);
                self.settle_inside(path);
                match self.move_there(path, false) {
                    Ok(()) => {
                        self.settle(path);
                        self.report.placed += entries;
                        return;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        if !matches!(self.taken_by(path), Ok(Some(Held::Folder))) {
                            return self.refuse(path, NOT_A_FOLDER);
                        }
                    }
                    Err(moving) => {
                        let made = self
                            .to
                            .above(path)
                            .and_then(|(folder, name)| folder.new_private_folder(name));
                        if made.is_err() {
                            return self.fail(path, &moving);
                        }
                        is_new = true;
                    }
                }
            }
            Err(error) => return self.fail(path, &error),
        }
        if let Ok((folder, name)) = self.from.above(path) {
            let _ = folder.unlock(name);
        }
        match self.names_in(path) {
            Ok(names) => {
                self.report.placed += 1;
                self.each_below(path, names, Self::place_entry);
            }
            Err(error) => self.fail(path, &error),
        }
        if is_new {
            self.settle(path);
        }
    }

    fn settle_inside(&mut self, path: &str) {
        let names = self.names_in(path).unwrap_or_default();
        self.each_below(path, names, |placing, path| {
            if let Some(known) = placing.folders.get(path).copied()
                && placing.is_a_folder(path)
            {
                placing.settle_inside(path);
                known.mark(&mut placing.from, path);
            }
        });
    }

    fn settle(&mut self, path: &str) {
        if let Some(known) = self.folders.get(path) {
            known.mark(&mut self.to, path);
        }
    }
}

impl Known {
    fn mark(self, tree: &mut Reach, path: &str) {
        if let Self::Made { mode, modified } = self
            && let Ok(folder) = tree.at(path).and_then(Folder::to_mark)
        {
            keep_marks(&folder, mode, modified);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Budget;

    #[test]
    fn a_full_disk_ends_the_copy_and_another_error_fails_one_file() {
        let folder = tempfile::tempdir().unwrap();
        let destination = Destination::find(folder.path(), true, 1).unwrap();
        let share = Arc::new(Arc::new(Budget::default()).share().unwrap());
        let mut receiving = Receiving {
            reader: Reader::new(io::empty()),
            share: Arc::clone(&share),
            tree: Reach::new(Arc::clone(&destination.folder)),
            destination: &destination,
            announced: Totals::default(),
            largest_file: None,
            inventory: None,
            left_free: 0,
            seen: Totals::default(),
            written: 0,
            folders: CountedMap::new(&share),
            links: Counted::new(&share),
            longest_path: 0,
            longest_target: 0,
            deepest: 0,
            last_file: None,
            report: Report::default(),
            told: 0,
        };
        for full in [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded] {
            let ended = receiving.refused("a", &full.into());
            assert!(matches!(ended, Err(Refusal::NoSpace(_))), "{full}");
        }
        let failed = receiving.refused("a", &io::ErrorKind::PermissionDenied.into());
        assert_eq!(failed.unwrap().reason, Reason::AccessDenied);
    }
}
