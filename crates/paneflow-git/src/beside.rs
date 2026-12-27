use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::command::{GitProfile, REFUSING_FILTER_SETTINGS, git};
use crate::hardening::{
    KnownRepository, SANDBOX_REACHES_IT, SETTINGS_PANEFLOW_DECIDES, is_sparse_checkout_setting,
    known_repository, listed_folders, refuse_withheld_filters_in_a_new_checkout,
};
use crate::private_config::{Setting, config_file, printed, rendered, replace_all, tracking_in};
use crate::snapshot::{COPIED_ENTRY, write_private_file};
use crate::work_tree::{WorkTreeHold, is_a_plain_name, shown};
use crate::worktree::{
    ADD_DEADLINE, GIT_DEADLINE, HOW_TO_CLEAR_IT, INCLUDE_FILE, IncludeCopy, OWNER_MARKER_FILE,
    answer, copy_into_new_file, ensure_real_dirs, included_by_default, probe_git,
    resolve_base_commit, retry_while_held,
};
use crate::worktree_content::path_from_bytes;
use paneflow_home::held::{Folder, NewFile};

const SMALL_FILE_CAP: u64 = 4 * 1024 * 1024;

const LISTING_STDOUT_CAP: u64 = 256 * 1024 * 1024;

const LOCK_PATIENCE: Duration = Duration::from_secs(1);

const LOCK_RETRY_DELAY: Duration = Duration::from_millis(50);

const MOST_WORKTREES_OF_ONE_NAME: usize = 1000;

const MOST_TRIES: usize = 3;

const MOST_NAMES_SHOWN: usize = 5;

const DEEPEST_FOLDER: usize = 128;

const DELETE_ATTEMPTS: usize = 6;
const MOST_LOST_FOLDERS: usize = 8;

const DELETE_RETRY_DELAY: Duration = Duration::from_millis(250);

const WORKTREES: &str = "worktrees";

const CONFIG: &str = "config";

const HEAD: &str = "HEAD";

const GITDIR: &str = "gitdir";

const LOCKED: &str = "locked";

const WHY_LOCKED: &[u8] = b"initializing";

const CLOSE_IT: &str = "Close the sandboxed pane, then try again";

const WHAT_A_CHECKOUT_IS_ON: &[(&str, &[&str])] = &[
    ("", &["HEAD", "BISECT_LOG", "BISECT_START"]),
    (
        "rebase-apply",
        &["applying", "rebasing", "head-name", "onto"],
    ),
    (
        "rebase-merge",
        &["interactive", "head-name", "onto", "update-refs"],
    ),
];

#[derive(Clone, Copy, Debug)]
pub(crate) enum CheckedOut<'a> {
    NewBranch {
        name: &'a str,
        base: Option<&'a str>,
    },
    Branch(&'a str),
    Detached(&'a str),
}

impl CheckedOut<'_> {
    fn branch(&self) -> Option<&str> {
        match self {
            Self::NewBranch { name, .. } | Self::Branch(name) => Some(name),
            Self::Detached(_) => None,
        }
    }
}

struct Start {
    commit: String,
    reference: Option<String>,
}

impl Start {
    fn of(repo: &Path, checked_out: &CheckedOut<'_>) -> Result<Self, String> {
        let named = match checked_out {
            CheckedOut::NewBranch { base, .. } => base.unwrap_or("HEAD").to_string(),
            CheckedOut::Branch(name) => format!("refs/heads/{name}"),
            CheckedOut::Detached(commit) => (*commit).to_string(),
        };
        let commit = resolve_base_commit(repo, Some(&named))?;
        let reference = probe_git(
            repo,
            &["rev-parse", "--symbolic-full-name", &named],
            GIT_DEADLINE,
        )?;
        let is_a_branch =
            reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/");
        Ok(Self {
            commit,
            reference: is_a_branch.then_some(reference),
        })
    }
}

#[derive(Default)]
struct Undo {
    steps: Vec<Box<dyn FnOnce() -> Result<(), String>>>,
    unless: Option<Box<dyn FnOnce() -> Option<String>>>,
}

impl Undo {
    fn with(&mut self, step: impl FnOnce() -> Result<(), String> + 'static) {
        self.steps.push(Box::new(step));
    }

    fn unless(&mut self, kept: impl FnOnce() -> Option<String> + 'static) {
        self.unless = Some(Box::new(kept));
    }

    fn run(self, reason: String) -> String {
        if let Some(kept) = self.unless.and_then(|kept| kept()) {
            return format!("{reason}. {kept}");
        }
        let left: Vec<String> = self
            .steps
            .into_iter()
            .rev()
            .filter_map(|step| step().err())
            .collect();
        if left.is_empty() {
            reason
        } else {
            format!(
                "{reason}. Paneflow could not undo everything it had made: {}",
                left.join("; ")
            )
        }
    }
}

pub(crate) fn add(
    hold: &WorkTreeHold,
    checked_out: &CheckedOut<'_>,
    owner: &str,
) -> Result<String, String> {
    let mut undo = Undo::default();
    add_undoing(hold, checked_out, owner, &mut undo).map_err(|reason| {
        let reason = undo.run(reason);
        if reason.contains(SANDBOX_REACHES_IT) {
            reason
        } else {
            format!("{SANDBOX_REACHES_IT}, and {reason}")
        }
    })
}

fn add_undoing(
    hold: &WorkTreeHold,
    checked_out: &CheckedOut<'_>,
    owner: &str,
    undo: &mut Undo,
) -> Result<String, String> {
    let repo = hold.repository();
    let known = known_repository(repo)?;
    if hold.git_directory() != Some(&known.located) {
        return Err("it changed while Paneflow checked it".to_string());
    }
    let keeps_a_table = |setting: &Setting| {
        setting.key == "extensions.refstorage"
            && setting
                .value
                .as_deref()
                .is_some_and(|value| value != "files")
    };
    if known.settings.iter().any(keeps_a_table) {
        return Err(format!(
            "it keeps its branches in the reftable format, where Paneflow cannot add one safely while a sandboxed pane is open. {CLOSE_IT}"
        ));
    }
    let common = Rc::new(folder_a_pane_can_write(&known.located.common_dir)?);
    let start = Start::of(repo, checked_out)?;
    if let CheckedOut::NewBranch { name, .. } = checked_out {
        refuse_a_taken_branch(repo, name)?;
    }
    let private = Rc::new(PrivateRepository::new(repo, &common, &known, &start)?);
    refuse_withheld_filters_in_a_new_checkout(&private.git_dir, &start.commit, &known)?;
    let checkout = hold.work_tree();
    let entry = private.register(checkout, checked_out, &start)?;
    let written = Written {
        private: Rc::clone(&private),
        entry: entry.clone(),
        has_begun: Rc::default(),
    };
    let has_begun = Rc::clone(&written.has_begun);
    make_the_folder(checkout, written, undo)?;
    refuse_a_listed_path(repo, checkout)?;
    while_publishing();
    let (registered, locked) = register(&common, &entry, undo)?;
    a_step_is_done();
    point(checkout, registered.path(), undo)?;
    a_step_is_done();
    has_begun.set(true);
    private.populate(checkout, &entry)?;
    private.complete(&entry, &known.settings, owner)?;
    private.refuse_new_objects()?;

    let branch = checked_out
        .branch()
        .map(|name| LockedBranch::lock(&common, name, &private, undo))
        .transpose();
    while_publishing();
    match checked_out {
        CheckedOut::NewBranch { name, .. } => refuse_a_taken_branch(repo, name)?,
        CheckedOut::Branch(name) => {
            if resolve_base_commit(repo, Some(&format!("refs/heads/{name}")))? != start.commit {
                return Err(format!(
                    "the branch '{name}' moved while Paneflow checked it out. Try again"
                ));
            }
        }
        CheckedOut::Detached(_) => {}
    }
    let branch = branch?;
    while_publishing();
    fill(&registered, &entry, checkout).map_err(|error| error.to_string())?;
    while_publishing();
    if let (CheckedOut::NewBranch { name, .. }, Some(branch)) = (checked_out, &branch) {
        branch.publish(&common, name, &private, undo)?;
    }
    while_publishing();
    registered
        .discard(&locked)
        .map_err(|error| error.to_string())?;
    drop(locked);
    a_step_is_done();
    make_it_usable(&registered, &entry, undo)?;
    let (used, commit) = (checkout.to_path_buf(), start.commit.clone());
    let of = repo.to_path_buf();
    let made = MadeByPaneflow::of(&registered, &entry, branch.as_ref())?;
    let lock = branch
        .as_ref()
        .map(|branch| (Rc::clone(&branch.folder), Rc::clone(&branch.lock)));
    undo.unless(move || {
        if made.is_unchanged() {
            return None;
        }
        let why = match commit_registered_in(&of, made.registered.path()) {
            Ok(now) if now == commit => return None,
            Ok(_) => "it is already on another commit".to_string(),
            Err(error) => format!("Paneflow cannot tell whether it has a new commit: {error}"),
        };
        let unlocked = lock.map_or(Ok(()), |(folder, lock)| release(&folder, &lock));
        let left = unlocked.err().map(|left| format!(", and {left}"));
        Some(format!(
            "The worktree at {} is left, because {why}{}",
            shown(&used),
            left.unwrap_or_default()
        ))
    });
    a_step_is_done();
    refuse_unless_git_lists(repo, checkout, checked_out.branch())?;
    if let Some(branch) = branch {
        branch.release()?;
    }
    a_step_is_done();
    if let Err(error) = private.keep_the_tracking(&common) {
        log::warn!(
            "git: cannot record what the new branch tracks in {}: {error}",
            shown(common.path())
        );
    }
    Ok(start.commit)
}

struct MadeByPaneflow {
    registered: Rc<Folder>,
    files: Vec<(Rc<Folder>, OsString, Vec<u8>)>,
}

impl MadeByPaneflow {
    fn of(
        registered: &Rc<Folder>,
        entry: &Path,
        branch: Option<&LockedBranch>,
    ) -> Result<Self, String> {
        let head = std::fs::read(entry.join(HEAD)).map_err(|error| error.to_string())?;
        let head = (Rc::clone(registered), HEAD.into(), head);
        let branch = branch.map(|branch| {
            (
                Rc::clone(&branch.folder),
                branch.last_name.clone(),
                branch.contents.clone(),
            )
        });
        Ok(Self {
            registered: Rc::clone(registered),
            files: std::iter::once(head).chain(branch).collect(),
        })
    }

    fn is_unchanged(&self) -> bool {
        self.files.iter().all(|(folder, name, contents)| {
            let cap = u64::try_from(contents.len()).unwrap_or(u64::MAX);
            folder
                .read(name, cap)
                .is_ok_and(|now| now.as_ref() == Some(contents))
        })
    }
}

fn commit_registered_in(repo: &Path, entry: &Path) -> Result<String, String> {
    let mut git_dir = OsString::from("--git-dir=");
    git_dir.push(entry);
    let asked = ["rev-parse", "--verify", "HEAD"];
    let mut command = git(
        GitProfile::Probe,
        [git_dir].into_iter().chain(asked.map(Into::into)),
    );
    command.current_dir(repo);
    answer(command, &asked, GIT_DEADLINE)
}

#[cfg(not(test))]
fn while_publishing() {}

#[cfg(test)]
fn while_publishing() {
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::WhilePublishing);
}

#[cfg(not(test))]
fn while_a_folder_is_in_use() {}

#[cfg(test)]
fn while_a_folder_is_in_use() {
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::WhileAFolderIsInUse);
}

#[cfg(not(test))]
fn before_the_folder_is_used() {}

#[cfg(test)]
fn before_the_folder_is_used() {
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFolderIsUsed);
}

#[cfg(not(test))]
fn a_step_is_done() {}

#[cfg(test)]
fn a_step_is_done() {
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BetweenSteps);
}

fn folder_a_pane_can_write(path: &Path) -> Result<Folder, String> {
    let folder = Folder::at(path).map_err(|error| error.to_string())?;
    let found = folder.final_path().map_err(|error| error.to_string())?;
    let can_be_written = listed_folders()
        .map_err(|error| error.to_string())?
        .iter()
        .any(|listed| paneflow_home::is_spelled_inside(listed, &found));
    if can_be_written {
        Ok(folder)
    } else {
        Err(format!(
            "{} is outside the folder of the pane, which could make Git change it. {CLOSE_IT}",
            shown(path)
        ))
    }
}

fn refuse_a_taken_branch(repo: &Path, name: &str) -> Result<(), String> {
    let wanted = format!("refs/heads/{name}");
    let above: Vec<&str> = wanted
        .match_indices('/')
        .skip(2)
        .map(|(at, _)| &wanted[..at])
        .collect();
    let args: Vec<&str> = ["for-each-ref", "--format=%(refname)", &wanted]
        .into_iter()
        .chain(above.iter().copied())
        .collect();
    let below = format!("{wanted}/");
    let listed = probe_git(repo, &args, GIT_DEADLINE)?;
    let taken = listed
        .lines()
        .find(|found| *found == wanted || found.starts_with(&below) || above.contains(found));
    match taken {
        None => Ok(()),
        Some(found) if found == wanted => Err(format!("the branch '{name}' already exists")),
        Some(found) => Err(format!(
            "the branch '{name}' cannot exist beside '{}'",
            found.trim_start_matches("refs/heads/")
        )),
    }
}

fn make_the_folder(checkout: &Path, written: Written, undo: &mut Undo) -> Result<(), String> {
    let cannot = |error| format!("{} cannot be created: {error}", shown(checkout));
    if let Some(parent) = checkout.parent() {
        std::fs::create_dir_all(parent).map_err(cannot)?;
    }
    let is_new = match std::fs::create_dir(checkout) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists && is_an_empty_folder(checkout) => {
            false
        }
        made => made.map(|()| true).map_err(cannot)?,
    };
    let made = checkout.to_path_buf();
    undo.with(move || written.take_back(&made, is_new));
    a_step_is_done();
    Ok(())
}

struct Written {
    private: Rc<PrivateRepository>,
    entry: PathBuf,
    has_begun: Rc<Cell<bool>>,
}

impl Written {
    fn take_back(&self, checkout: &Path, is_new: bool) -> Result<(), String> {
        let deleted = if self.has_begun.get() {
            self.unchanged_files(checkout).and_then(|unchanged| {
                retry_while_held(DELETE_ATTEMPTS, DELETE_RETRY_DELAY, || {
                    unchanged
                        .delete_from(checkout)
                        .map_err(|error| error.to_string())
                })
            })
        } else {
            Ok(())
        };
        if is_new {
            let gone =
                retry_while_held(
                    DELETE_ATTEMPTS,
                    DELETE_RETRY_DELAY,
                    || match std::fs::remove_dir(checkout) {
                        Err(error)
                            if !matches!(
                                error.kind(),
                                ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                            ) =>
                        {
                            Err(error.to_string())
                        }
                        _ => Ok(()),
                    },
                );
            gone.map_err(|error| format!("the folder {} is left ({error})", shown(checkout)))?;
        }
        let left = what_is_left_in(checkout);
        if left.is_empty() {
            return Ok(());
        }
        let why = deleted.err().map(|error| format!(" ({error})"));
        Err(format!(
            "{} still holds what Paneflow did not write or cannot delete{}: {}",
            shown(checkout),
            why.unwrap_or_default(),
            left.join(", ")
        ))
    }

    fn unchanged_files(&self, checkout: &Path) -> Result<Unchanged, String> {
        let git = |args: &[&str]| self.private.output_in(args, checkout, &self.entry);
        if !self.entry.join("index").exists() {
            match std::fs::remove_file(self.entry.join("index.lock")) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.to_string()),
                _ => git(&["read-tree", "HEAD"])?,
            };
        }
        let listed = names_in(&git(&["ls-files", "-z"])?);
        let folders = listed
            .iter()
            .flat_map(|path| path.ancestors())
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .collect();
        let found: Vec<(PathBuf, Metadata)> = listed
            .into_iter()
            .filter(|path| is_reached_through_real_folders(checkout, path))
            .filter_map(|path| {
                let metadata = checkout.join(&path).symlink_metadata().ok()?;
                (!metadata.is_dir()).then_some((path, metadata))
            })
            .collect();
        if let Err(error) = git(&["update-index", "-q", "--refresh"]) {
            log::debug!("git: {error}");
        }
        let changed: BTreeSet<PathBuf> = names_in(&git(&["diff-files", "--name-only", "-z"])?)
            .into_iter()
            .collect();
        let unchanged = found
            .into_iter()
            .filter(|(path, _)| !changed.contains(path))
            .collect();
        Ok(Unchanged {
            files: unchanged,
            folders,
        })
    }
}

fn names_in(listed: &[u8]) -> Vec<PathBuf> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(path_from_bytes)
        .collect()
}

fn is_reached_through_real_folders(checkout: &Path, path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .all(|above| is_a_real_folder(&checkout.join(above)))
}

fn is_a_real_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_dir())
}

struct Unchanged {
    files: Vec<(PathBuf, Metadata)>,
    folders: BTreeSet<PathBuf>,
}

impl Unchanged {
    fn delete_from(&self, checkout: &Path) -> std::io::Result<()> {
        let mut outcome = Ok(());
        for (path, seen) in &self.files {
            let file = checkout.join(path);
            let is_the_same = is_reached_through_real_folders(checkout, path)
                && file.symlink_metadata().is_ok_and(|now| {
                    now.file_type() == seen.file_type()
                        && now.len() == seen.len()
                        && now.modified().ok() == seen.modified().ok()
                });
            if is_the_same {
                outcome = outcome.and(std::fs::remove_file(&file));
            }
        }
        for folder in self.folders.iter().rev() {
            let path = checkout.join(folder);
            if !is_reached_through_real_folders(checkout, folder) || !is_a_real_folder(&path) {
                continue;
            }
            match std::fs::remove_dir(&path) {
                Err(error) if error.kind() != ErrorKind::DirectoryNotEmpty => {
                    outcome = outcome.and(Err(error));
                }
                _ => {}
            }
        }
        outcome
    }
}

fn what_is_left_in(checkout: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut folders = vec![checkout.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries: Vec<PathBuf> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        if entries.is_empty() && folder != checkout {
            names.push(folder);
            continue;
        }
        for entry in entries {
            if is_a_real_folder(&entry) {
                folders.push(entry);
            } else {
                names.push(entry);
            }
        }
        if names.len() > MOST_NAMES_SHOWN {
            break;
        }
    }
    names.sort();
    let has_more = names.len() > MOST_NAMES_SHOWN;
    names.truncate(MOST_NAMES_SHOWN);
    let mut shown: Vec<String> = names
        .iter()
        .map(|path| path.strip_prefix(checkout).unwrap_or(path))
        .map(|path| path.display().to_string())
        .collect();
    if has_more {
        shown.push("and more".to_string());
    }
    shown
}

fn is_an_empty_folder(path: &Path) -> bool {
    is_a_real_folder(path)
        && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

fn refuse_a_listed_path(repo: &Path, checkout: &Path) -> Result<(), String> {
    let listed = probe_git(repo, &["worktree", "list", "--porcelain"], GIT_DEADLINE)?;
    let is_listed = crate::worktree::parse_worktree_porcelain(&listed)
        .iter()
        .any(|entry| paneflow_home::is_the_same_folder(&entry.path, checkout));
    if is_listed {
        return Err(format!(
            "Git still lists a worktree at {}. {HOW_TO_CLEAR_IT}",
            shown(checkout)
        ));
    }
    Ok(())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(kind: &str) -> std::io::Result<Self> {
        crate::snapshot::private_scratch_folder(kind).map(Self)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            log::debug!("git: cannot remove {}: {error}", self.0.display());
        }
    }
}

struct PrivateRepository {
    _scratch: Scratch,
    root: PathBuf,
    git_dir: PathBuf,
    config: String,
    settings_of_the_user: PathBuf,
    repository: PathBuf,
    shown_as: PathBuf,
}

impl PrivateRepository {
    fn new(
        repo: &Path,
        common: &Folder,
        known: &KnownRepository,
        start: &Start,
    ) -> Result<Self, String> {
        let cannot = |error: std::io::Error| {
            format!("Paneflow cannot prepare a private copy of its settings: {error}")
        };
        let scratch = Scratch::new("worktree").map_err(cannot)?;
        let root = scratch.0.clone();
        let mut private = Self {
            _scratch: scratch,
            git_dir: root.join(".git"),
            config: String::new(),
            settings_of_the_user: root.join("settings-of-the-user"),
            root,
            repository: repo.to_path_buf(),
            shown_as: common.path().to_path_buf(),
        };
        for folder in ["info", "objects/info", "refs", WORKTREES] {
            std::fs::create_dir_all(private.git_dir.join(folder)).map_err(cannot)?;
        }
        private.config = private.settings(known).map_err(cannot)?;
        write_private_file(&private.git_dir.join(CONFIG), private.config.as_bytes())
            .map_err(cannot)?;
        let of_the_user = rendered(known.settings_of_the_user.iter()).map_err(cannot)?;
        write_private_file(&private.settings_of_the_user, of_the_user.as_bytes())
            .map_err(cannot)?;
        private.share_the_objects_of(common)?;
        private.copy_what_git_reads(common, &known.located.git_dir)?;
        private.keep_the_references(repo, start)?;
        Ok(private)
    }

    fn settings(&self, known: &KnownRepository) -> std::io::Result<String> {
        let decided = |key: String, value: String| Setting {
            key,
            value: Some(value),
            of_one_worktree: false,
        };
        let mut settings: Vec<Setting> = known
            .settings
            .iter()
            .filter(|setting| setting.key != "index.sparse")
            .filter(|setting| !setting.of_one_worktree || is_sparse_checkout_setting(&setting.key))
            .cloned()
            .collect();
        settings.extend(
            SETTINGS_PANEFLOW_DECIDES
                .iter()
                .map(|(key, value)| decided((*key).to_string(), (*value).to_string())),
        );
        let no_hooks = crate::command::no_hooks_path().display().to_string();
        settings.push(decided("core.hookspath".to_string(), no_hooks));
        for (key, rules) in &known.rules {
            let copy = self.root.join(key);
            write_private_file(&copy, rules)?;
            settings.push(decided((*key).to_string(), copy.display().to_string()));
        }
        for driver in &known.withheld_filters {
            for (name, value) in REFUSING_FILTER_SETTINGS {
                let key = format!("filter.{driver}.{name}");
                settings.push(decided(key, (*value).to_string()));
            }
        }
        rendered(settings.iter())
    }

    fn share_the_objects_of(&self, common: &Folder) -> Result<(), String> {
        let mut objects = printed(&common.path().join("objects"));
        if objects.contains(&b'\n') || objects.starts_with(b"\"") {
            return Err("its path holds a character Git cannot share objects through".to_string());
        }
        objects.push(b'\n');
        std::fs::write(self.git_dir.join("objects/info/alternates"), objects)
            .map_err(|error| error.to_string())
    }

    fn copy_what_git_reads(&self, common: &Folder, git_dir: &Path) -> Result<(), String> {
        copy_one(common, "shallow", &self.git_dir)?;
        if let Some(info) = inside(common, "info")? {
            copy_one(&info, "attributes", &self.git_dir.join("info"))?;
        }
        let own = Folder::at(git_dir).map_err(|error| error.to_string())?;
        if let Some(info) = inside(&own, "info")? {
            copy_one(&info, "sparse-checkout", &self.git_dir.join("info"))?;
        }
        copy_what_it_is_on(common, &self.git_dir)?;
        let Some(worktrees) = inside(common, WORKTREES)? else {
            return Ok(());
        };
        let names = worktrees.names().map_err(|error| error.to_string())?;
        for (number, name) in names.iter().enumerate() {
            let Ok(worktree) = worktrees.folder(name) else {
                continue;
            };
            let copy = self
                .git_dir
                .join(WORKTREES)
                .join(format!("{COPIED_ENTRY}{number}"));
            std::fs::create_dir(&copy)
                .and_then(|()| std::fs::write(copy.join("commondir"), "../..\n"))
                .map_err(|error| error.to_string())?;
            copy_one(&worktree, "gitdir", &copy)?;
            copy_what_it_is_on(&worktree, &copy)?;
        }
        Ok(())
    }

    fn keep_the_references(&self, repo: &Path, start: &Start) -> Result<(), String> {
        let list = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/replace",
        ];
        let mut references = probe_git(repo, &list, GIT_DEADLINE)?;
        if let Some(reference) = &start.reference {
            references.push_str(&format!("\n{reference} {}", start.commit));
        }
        let written: String = references
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| format!("create {line}\n"))
            .collect();
        if written.is_empty() {
            return Ok(());
        }
        self.run(&["update-ref", "--stdin"], written.into_bytes())
    }

    fn run(&self, args: &[&str], stdin: Vec<u8>) -> Result<(), String> {
        self.run_with(args, stdin, &[]).map(drop)
    }

    fn run_with(
        &self,
        args: &[&str],
        stdin: Vec<u8>,
        variables: &[(&str, &Path)],
    ) -> Result<Vec<u8>, String> {
        let mut command = git(GitProfile::UserAction, args);
        self.confine(&mut command);
        command.envs(variables.iter().copied());
        let (output, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
            command,
            stdin,
            ADD_DEADLINE,
            LISTING_STDOUT_CAP,
        )
        .map_err(|error| error.of(&format!("git {}", args[0])))?;
        if truncated {
            return Err(format!("git {} listed too much", args[0]));
        }
        if output.status.success() {
            return Ok(output.stdout);
        }
        let mut stderr = output.stderr;
        let repository = self.shown_as.parent().unwrap_or(&self.shown_as);
        for private in [&self.root, &crate::repo::canonicalize_or(&self.root)] {
            let private_git_dir = private.join(".git");
            replace_all(
                &mut stderr,
                &printed(&private_git_dir),
                &printed(&self.shown_as),
            );
            replace_all(&mut stderr, &printed(private), &printed(repository));
        }
        Err(format!(
            "git {} failed: {}",
            args[0],
            crate::command::why_git_failed(&stderr, None)
        ))
    }

    fn confine(&self, command: &mut Command) {
        if let Some(env) = crate::directory_env::directory_env(&self.repository) {
            command.envs(env.iter().map(|(key, value)| (key, value)));
        }
        command
            .current_dir(&self.root)
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_CONFIG_GLOBAL", &self.settings_of_the_user)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_NO_LAZY_FETCH", "1");
    }

    fn register(
        &self,
        checkout: &Path,
        checked_out: &CheckedOut<'_>,
        start: &Start,
    ) -> Result<PathBuf, String> {
        let place = self
            .root
            .join("place")
            .join(checkout.file_name().unwrap_or_default());
        let path = place.to_string_lossy();
        let from = start.reference.as_deref().unwrap_or(&start.commit);
        let args: &[&str] = match checked_out {
            CheckedOut::NewBranch { name, .. } => &[
                "worktree",
                "add",
                "--no-checkout",
                "-b",
                name,
                "--",
                &path,
                from,
            ],
            CheckedOut::Branch(name) => &["worktree", "add", "--no-checkout", "--", &path, name],
            CheckedOut::Detached(commit) => &[
                "worktree",
                "add",
                "--no-checkout",
                "--detach",
                "--",
                &path,
                commit,
            ],
        };
        self.run(args, Vec::new())?;
        crate::worktree::worktree_git_dir(&place)
            .and_then(|named| Some(self.git_dir.join(WORKTREES).join(named.file_name()?)))
            .filter(|entry| entry.is_dir())
            .ok_or_else(|| "git did not say where it registered the worktree".to_string())
    }

    fn populate(&self, checkout: &Path, entry: &Path) -> Result<(), String> {
        let args = ["reset", "--hard", "--no-recurse-submodules"];
        self.output_in(&args, checkout, entry).map(drop)
    }

    fn output_in(&self, args: &[&str], checkout: &Path, entry: &Path) -> Result<Vec<u8>, String> {
        let of_the_worktree = [("GIT_DIR", entry), ("GIT_WORK_TREE", checkout)];
        self.run_with(args, Vec::new(), &of_the_worktree)
    }

    fn complete(&self, entry: &Path, settings: &[Setting], owner: &str) -> Result<(), String> {
        let sparse = settings
            .iter()
            .filter(|setting| setting.of_one_worktree && is_sparse_checkout_setting(&setting.key));
        let sparse = rendered(sparse).map_err(|error| error.to_string())?;
        if !sparse.is_empty() {
            std::fs::write(entry.join("config.worktree"), sparse)
                .map_err(|error| error.to_string())?;
        }
        std::fs::write(entry.join(OWNER_MARKER_FILE), owner).map_err(|error| error.to_string())
    }

    fn refuse_new_objects(&self) -> Result<(), String> {
        let written = std::fs::read_dir(self.git_dir.join("objects"))
            .map_err(|error| error.to_string())?
            .flatten()
            .any(|entry| entry.file_name() != "info");
        if written {
            return Err("git stored new objects for this worktree".to_string());
        }
        Ok(())
    }

    fn keep_the_tracking(&self, common: &Folder) -> Result<(), String> {
        let config = self.git_dir.join(CONFIG);
        let now = std::fs::read(&config).map_err(|error| error.to_string())?;
        if now == self.config.as_bytes() {
            return Ok(());
        }
        let before = self.root.join("written");
        write_private_file(&before, self.config.as_bytes()).map_err(|error| error.to_string())?;
        let known = tracking_in(&before)?;
        let tracked: BTreeSet<(String, String)> =
            tracking_in(&config)?.difference(&known).cloned().collect();
        let changes: Vec<[&str; 3]> = tracked
            .iter()
            .map(|(key, value)| ["--add", key.as_str(), value.as_str()])
            .collect();
        change_the_configuration(common, &self.root.join("copy"), |copy| {
            for change in &changes {
                config_file(copy, change)?;
            }
            Ok(())
        })
    }
}

fn change_the_configuration(
    common: &Folder,
    copy: &Path,
    change: impl Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let (name, lock) = (OsStr::new(CONFIG), OsStr::new("config.lock"));
    let read = || {
        common
            .read_with_metadata(name, SMALL_FILE_CAP)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "it has no configuration".to_string())
    };
    for _ in 0..MOST_TRIES {
        let (found, metadata) = read()?;
        write_private_file(copy, &found).map_err(|error| error.to_string())?;
        change(copy)?;
        let changed = std::fs::read(copy).map_err(|error| error.to_string())?;
        if changed == found {
            return Ok(());
        }
        let file = common
            .new_file_like(lock, &changed, &metadata)
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => {
                    format!("it is locked. {}", how_to_unlock(&common.path().join(lock)))
                }
                _ => error.to_string(),
            })?;
        a_step_is_done();
        let published = read().and_then(|(now, metadata_now)| {
            if now != found || metadata_now.permissions() != metadata.permissions() {
                return Ok(false);
            }
            common
                .publish(&file, name, true)
                .map(|()| true)
                .map_err(|error| error.to_string())
        });
        if published == Ok(true) {
            return Ok(());
        }
        common.discard(&file).map_err(|error| error.to_string())?;
        published?;
    }
    Err("its configuration keeps changing".to_string())
}

pub(crate) fn delete_untouched_branch(
    repo: &Path,
    branch: &str,
    commit: &str,
) -> Result<(), String> {
    let hold = crate::work_tree::hold_git_directory(repo)?;
    let repo = hold.repository();
    let reference = format!("refs/heads/{branch}");
    let points_to = || {
        let list = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &reference,
        ];
        let listed = probe_git(repo, &list, GIT_DEADLINE)?;
        Ok::<_, String>(listed.lines().find_map(|line| {
            let (name, commit) = line.split_once(' ')?;
            (name == reference).then(|| commit.to_string())
        }))
    };
    match points_to()? {
        None => return Ok(()),
        Some(now) if now != commit => {
            return Err("it no longer points to the commit Paneflow gave it".to_string());
        }
        Some(_) => {}
    }
    let listed = probe_git(repo, &["worktree", "list", "--porcelain"], GIT_DEADLINE)?;
    let used = crate::worktree::parse_worktree_porcelain(&listed)
        .into_iter()
        .find(|entry| entry.branch.as_deref() == Some(branch));
    if let Some(entry) = used {
        return Err(format!("it is checked out at {}", shown(&entry.path)));
    }
    let common_dir = crate::hardening::located_in(repo)?
        .ok_or("its repository is gone")?
        .common_dir;
    let common = Folder::at(&common_dir).map_err(|error| error.to_string())?;
    if is_used_by_an_operation(&common, branch)? {
        return Err("a rebase or a bisect uses it".to_string());
    }
    crate::worktree::run_git(
        repo,
        &["update-ref", "-d", &reference, commit],
        GIT_DEADLINE,
    )?;
    if points_to()?.is_some() {
        return Err("Git still lists it".to_string());
    }
    if let Err(error) = forget_the_tracking_of(&common, branch) {
        log::warn!(
            "git: cannot remove what the branch {branch} tracked from {}: {error}",
            shown(common.path())
        );
    }
    Ok(())
}

fn forget_the_tracking_of(common: &Folder, branch: &str) -> Result<(), String> {
    let folder = Scratch::new("tracking").map_err(|error| error.to_string())?;
    let (section, prefix) = (format!("branch.{branch}"), format!("branch.{branch}."));
    change_the_configuration(common, &folder.0.join("copy"), |copy| {
        let is_tracked = tracking_in(copy)?
            .iter()
            .any(|(key, _)| key.starts_with(&prefix));
        if is_tracked {
            config_file(copy, &["--remove-section", &section])?;
        }
        Ok(())
    })
}

fn is_used_by_an_operation(common: &Folder, branch: &str) -> Result<bool, String> {
    if names_the_branch(common, branch)? {
        return Ok(true);
    }
    let Some(worktrees) = inside(common, WORKTREES)? else {
        return Ok(false);
    };
    for name in worktrees.names().map_err(|error| error.to_string())? {
        if let Some(worktree) = inside(&worktrees, &name)?
            && names_the_branch(&worktree, branch)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn names_the_branch(git_dir: &Folder, branch: &str) -> Result<bool, String> {
    let reference = format!("refs/heads/{branch}");
    for (folder, files) in WHAT_A_CHECKOUT_IS_ON {
        let nested = if folder.is_empty() {
            None
        } else {
            match inside(git_dir, folder)? {
                None => continue,
                found => found,
            }
        };
        for file in files.iter().filter(|file| **file != "HEAD") {
            let read = nested
                .as_ref()
                .unwrap_or(git_dir)
                .read(OsStr::new(file), SMALL_FILE_CAP)
                .map_err(|error| error.to_string())?;
            let named = String::from_utf8_lossy(&read.unwrap_or_default())
                .lines()
                .any(|line| line == reference || (*file == "BISECT_START" && line == branch));
            if named {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn inside(folder: &Folder, name: impl AsRef<OsStr>) -> Result<Option<Folder>, String> {
    match folder.folder(name.as_ref()) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        opened => opened.map(Some).map_err(|error| error.to_string()),
    }
}

fn copy_one(from: &Folder, name: &str, to: &Path) -> Result<(), String> {
    let read = from
        .read(OsStr::new(name), SMALL_FILE_CAP)
        .map_err(|error| error.to_string())?;
    if let Some(bytes) = read {
        std::fs::write(to.join(name), bytes).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn copy_what_it_is_on(from: &Folder, to: &Path) -> Result<(), String> {
    for (folder, files) in WHAT_A_CHECKOUT_IS_ON {
        let nested = if folder.is_empty() {
            None
        } else {
            match inside(from, folder)? {
                None => continue,
                found => found,
            }
        };
        let to = to.join(folder);
        std::fs::create_dir_all(&to).map_err(|error| error.to_string())?;
        for file in *files {
            copy_one(nested.as_ref().unwrap_or(from), file, &to)?;
        }
    }
    Ok(())
}

struct LockedBranch {
    folder: Rc<Folder>,
    last_name: OsString,
    contents: Vec<u8>,
    lock: Rc<RefCell<Option<NewFile>>>,
}

fn while_in_use<T>(mut open: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 1..DELETE_ATTEMPTS {
        match open() {
            Err(error) if error.kind() == ErrorKind::ResourceBusy => {
                while_a_folder_is_in_use();
                std::thread::sleep(DELETE_RETRY_DELAY);
            }
            outcome => return outcome,
        }
    }
    open()
}

fn folder_holding(
    from: &Rc<Folder>,
    names: &[&str],
    undo: &mut Undo,
) -> std::io::Result<Rc<Folder>> {
    let mut at = Rc::clone(from);
    for name in names {
        let (folder, is_new) = while_in_use(|| at.folder_or_new(OsStr::new(name)))?;
        if is_new {
            let (parent, name) = (Rc::clone(&at), OsString::from(name));
            let made = folder.identity()?;
            undo.with(
                move || match while_in_use(|| parent.delete_known_if_empty(&name, &made)) {
                    Err(error) if error.kind() != ErrorKind::DirectoryNotEmpty => {
                        Err(format!("a folder is left ({error})"))
                    }
                    _ => Ok(()),
                },
            );
        }
        at = Rc::new(folder);
    }
    Ok(at)
}

fn make_in<T>(
    from: &Rc<Folder>,
    names: &[&str],
    undo: &mut Undo,
    mut make: impl FnMut(&Folder) -> std::io::Result<T>,
) -> std::io::Result<(Rc<Folder>, T)> {
    let mut make_once = || -> std::io::Result<_> {
        let folder = folder_holding(from, names, undo)?;
        before_the_folder_is_used();
        let made = make(&folder)?;
        Ok((folder, made))
    };
    for _ in 1..MOST_LOST_FOLDERS {
        match make_once() {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            outcome => return outcome,
        }
    }
    make_once()
}

fn names_of(kept_in: &[&'static str], branch: &str) -> (Vec<String>, String) {
    let mut names: Vec<String> = kept_in
        .iter()
        .copied()
        .chain(["refs", "heads"])
        .chain(branch.split('/'))
        .map(str::to_string)
        .collect();
    let last = names.pop().unwrap_or_default();
    (names, last)
}

fn how_to_unlock(lock: &Path) -> String {
    format!(
        "Wait for the Git command that is changing it. If none is running, a crash left {}: delete that file, then try again",
        shown(lock)
    )
}

impl LockedBranch {
    fn lock(
        common: &Rc<Folder>,
        branch: &str,
        private: &PrivateRepository,
        undo: &mut Undo,
    ) -> Result<Self, String> {
        let contents = std::fs::read(private.git_dir.join("refs/heads").join(branch))
            .map_err(|error| format!("git did not write the branch '{branch}': {error}"))?;
        let (folders, last) = names_of(&[], branch);
        let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
        let lock_name = OsString::from(format!("{last}.lock"));
        let deadline = Instant::now() + LOCK_PATIENCE;
        let (folder, lock) = make_in(common, &folders, undo, |folder| {
            loop {
                match folder.new_file(&lock_name, &contents) {
                    Err(error)
                        if error.kind() == ErrorKind::AlreadyExists
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(LOCK_RETRY_DELAY);
                    }
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                        return Ok(Err(how_to_unlock(&folder.path().join(&lock_name))));
                    }
                    made => return made.map(Ok),
                }
            }
        })
        .map_err(|error| error.to_string())?;
        let lock = lock.map_err(|advice| format!("the branch '{branch}' is locked. {advice}"))?;
        let locked = Self {
            folder,
            last_name: last.into(),
            contents,
            lock: Rc::new(RefCell::new(Some(lock))),
        };
        let (folder, lock) = (Rc::clone(&locked.folder), Rc::clone(&locked.lock));
        undo.with(move || release(&folder, &lock));
        Ok(locked)
    }

    fn publish(
        &self,
        common: &Rc<Folder>,
        branch: &str,
        private: &PrivateRepository,
        undo: &mut Undo,
    ) -> Result<(), String> {
        let Some(lock) = self.lock.take() else {
            return Err(format!("the branch '{branch}' is no longer locked"));
        };
        if let Err(error) = self.folder.publish(&lock, &self.last_name, false) {
            self.lock.replace(Some(lock));
            return Err(error.to_string());
        }
        a_step_is_done();
        let folder = Rc::clone(&self.folder);
        let (name, contents) = (self.last_name.clone(), self.contents.clone());
        let shown_name = branch.to_string();
        undo.with(move || match folder.delete_file_holding(&name, &contents) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!(
                "the branch '{shown_name}' is left, because it changed"
            )),
            Err(error) => Err(format!("the branch '{shown_name}' is left ({error})")),
        });
        if let Err(error) = keep_its_log(common, branch, private, undo) {
            log::warn!("git: cannot record the creation of {branch}: {error}");
        }
        Ok(())
    }

    fn release(&self) -> Result<(), String> {
        release(&self.folder, &self.lock)
    }
}

fn release(folder: &Folder, lock: &RefCell<Option<NewFile>>) -> Result<(), String> {
    match lock.take() {
        None => Ok(()),
        Some(lock) => folder
            .discard(&lock)
            .map_err(|error| format!("a lock is left ({error})")),
    }
}

fn keep_its_log(
    common: &Rc<Folder>,
    branch: &str,
    private: &PrivateRepository,
    undo: &mut Undo,
) -> std::io::Result<()> {
    let log = private.git_dir.join("logs/refs/heads").join(branch);
    let contents = match std::fs::read(log) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        read => read?,
    };
    let (folders, last) = names_of(&["logs"], branch);
    let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
    let last = OsString::from(last);
    let (folder, _) = make_in(common, &folders, undo, |folder| {
        folder.new_file(&last, &contents)
    })?;
    undo.with(move || {
        folder
            .delete_file_holding(&last, &contents)
            .map(drop)
            .map_err(|error| format!("a log is left ({error})"))
    });
    Ok(())
}

fn register(
    common: &Rc<Folder>,
    entry: &Path,
    undo: &mut Undo,
) -> Result<(Rc<Folder>, NewFile), String> {
    let wanted = entry.file_name().unwrap_or_default();
    let (worktrees, made) = make_in(common, &[WORKTREES], undo, |worktrees| {
        (0..MOST_WORKTREES_OF_ONE_NAME)
            .find_map(|number| {
                let mut name = wanted.to_os_string();
                if number > 0 {
                    name.push(number.to_string());
                }
                match worktrees.new_folder(&name) {
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => None,
                    made => Some(made.and_then(|made| Ok((made.identity()?, name, made)))),
                }
            })
            .transpose()
    })
    .map_err(|error| error.to_string())?;
    let (made, name, registered) = made.ok_or("too many worktrees have this name")?;
    let registered = Rc::new(registered);
    let place = registered.path().to_path_buf();
    undo.with(move || {
        retry_while_held(DELETE_ATTEMPTS, DELETE_RETRY_DELAY, || {
            worktrees
                .delete_known_whole(&name, &made)
                .map_err(|error| format!("{} is left ({error})", shown(&place)))
        })
    });
    a_step_is_done();
    let locked = registered
        .new_file(OsStr::new(LOCKED), WHY_LOCKED)
        .map_err(|error| error.to_string())?;
    Ok((registered, locked))
}

fn fill(registered: &Folder, entry: &Path, checkout: &Path) -> std::io::Result<()> {
    copy_entry(entry, registered, &[HEAD, GITDIR])?;
    let pointer = crate::repo::canonicalize_or(checkout).join(".git");
    let contents = [printed(&pointer).as_slice(), b"\n"].concat();
    registered.new_file(OsStr::new(GITDIR), &contents).map(drop)
}

fn make_it_usable(registered: &Rc<Folder>, entry: &Path, undo: &mut Undo) -> Result<(), String> {
    let contents = std::fs::read(entry.join(HEAD)).map_err(|error| error.to_string())?;
    let made = registered
        .new_file(OsStr::new(HEAD), &contents)
        .map_err(|error| error.to_string())?;
    drop(made);
    let registered = Rc::clone(registered);
    undo.with(move || {
        registered
            .delete_file_holding(OsStr::new(HEAD), &contents)
            .map(drop)
            .map_err(|error| format!("{} is left ({error})", shown(registered.path())))
    });
    Ok(())
}

fn copy_entry(from: &Path, to: &Folder, left_out: &[&str]) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if left_out.iter().any(|left_out| name == *left_out) {
            continue;
        }
        a_step_is_done();
        if entry.file_type()?.is_dir() {
            copy_entry(&entry.path(), &to.new_folder(&name)?, &[])?;
        } else {
            to.new_file(&name, &std::fs::read(entry.path())?)?;
        }
    }
    Ok(())
}

fn point(checkout: &Path, registered: &Path, undo: &mut Undo) -> Result<(), String> {
    use std::io::Write as _;
    let pointer = checkout.join(".git");
    let contents = [b"gitdir: ", printed(registered).as_slice(), b"\n"].concat();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pointer)
        .and_then(|mut file| {
            let written = file.write_all(&contents);
            drop(file);
            if written.is_err() {
                let _ = std::fs::remove_file(&pointer);
            }
            written
        })
        .map_err(|error| format!("{} cannot be written: {error}", shown(&pointer)))?;
    undo.with(move || {
        retry_while_held(DELETE_ATTEMPTS, DELETE_RETRY_DELAY, || {
            if std::fs::read(&pointer).is_ok_and(|now| now == contents) {
                std::fs::remove_file(&pointer)
                    .map_err(|error| format!("{} is left ({error})", shown(&pointer)))?;
            }
            Ok(())
        })
    });
    Ok(())
}

fn refuse_unless_git_lists(
    repo: &Path,
    checkout: &Path,
    branch: Option<&str>,
) -> Result<(), String> {
    crate::worktree::registered_git_dir(repo, checkout)?;
    let listed = probe_git(repo, &["worktree", "list", "--porcelain"], GIT_DEADLINE)?;
    let (new, others): (Vec<_>, Vec<_>) = crate::worktree::parse_worktree_porcelain(&listed)
        .into_iter()
        .partition(|entry| paneflow_home::is_the_same_folder(&entry.path, checkout));
    if !matches!(new.as_slice(), [entry] if entry.branch.as_deref() == branch) {
        return Err(format!(
            "git does not list {} as Paneflow made it",
            shown(checkout)
        ));
    }
    let taken = others
        .iter()
        .find(|entry| branch.is_some() && entry.branch.as_deref() == branch);
    match (branch, taken) {
        (Some(branch), Some(entry)) => Err(format!(
            "the branch '{branch}' was just checked out at {}",
            shown(&entry.path)
        )),
        _ => Ok(()),
    }
}

pub(crate) fn copy_include_files(hold: &WorkTreeHold) -> IncludeCopy {
    let mut outcome = IncludeCopy::default();
    let listed = folder_a_pane_can_write(hold.repository()).and_then(|from| {
        let entries = included(&from).map_err(|error| error.to_string())?;
        Ok((from, entries))
    });
    let (from, entries) = match listed {
        Ok(listed) => listed,
        Err(error) => {
            outcome
                .failures
                .push(format!("could not copy files into the worktree: {error}"));
            return outcome;
        }
    };
    for entry in entries {
        match copy_included(&from, &entry, hold.work_tree()) {
            Ok(true) => outcome.copied.push(entry),
            Ok(false) => {}
            Err(error) => outcome
                .failures
                .push(format!("could not copy {entry} into the worktree: {error}")),
        }
    }
    outcome
}

fn included(from: &Folder) -> std::io::Result<BTreeSet<String>> {
    let listed = from.read(OsStr::new(INCLUDE_FILE), SMALL_FILE_CAP)?;
    Ok(match listed {
        Some(listed) => crate::worktree::parse_worktree_include(&String::from_utf8_lossy(&listed))
            .into_iter()
            .collect(),
        None => {
            let names = from.names()?;
            let names = names
                .iter()
                .filter(|name| from.folder(name).is_err())
                .map(|name| name.to_string_lossy().into_owned());
            included_by_default(names).into_iter().collect()
        }
    })
}

fn copy_included(from: &Folder, entry: &str, checkout: &Path) -> std::io::Result<bool> {
    let entry = Path::new(entry.trim_end_matches(['/', '\\']));
    let target = checkout.join(entry);
    let mut names: Vec<&OsStr> = entry
        .components()
        .filter(|component| *component != std::path::Component::CurDir)
        .map(|component| component.as_os_str())
        .collect();
    let Some(last) = names.pop() else {
        return Ok(false);
    };
    if target.symlink_metadata().is_ok() {
        return Ok(false);
    }
    let mut above = None;
    for name in names {
        match above.as_ref().unwrap_or(from).folder(name) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            opened => above = Some(opened?),
        }
    }
    let above = above.as_ref().unwrap_or(from);
    if matches!(above.folder(last), Err(error) if error.kind() == ErrorKind::NotFound) {
        return Ok(false);
    }
    if let Some(parent) = entry.parent() {
        ensure_real_dirs(checkout, parent)?;
    }
    copy_held(above, last, &target, 0).map(|()| true)
}

fn copy_held(from: &Folder, name: &OsStr, to: &Path, depth: usize) -> std::io::Result<()> {
    if depth > DEEPEST_FOLDER || !name.to_str().is_some_and(is_a_plain_name) {
        return Err(ErrorKind::InvalidFilename.into());
    }
    let mut file = match from.file(name) {
        Ok(file) => file,
        Err(not_a_file) => {
            let folder = from.folder(name).map_err(|_| not_a_file)?;
            std::fs::create_dir(to)?;
            for name in folder.names()? {
                copy_held(&folder, &name, &to.join(&name), depth + 1)?;
            }
            return Ok(());
        }
    };
    let permissions = file.metadata()?.permissions();
    copy_into_new_file(&mut file, to, permissions)
}
