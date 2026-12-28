use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{Duration, SystemTime};

use paneflow_home::{FolderIdentity, held::KnownFiles};

use crate::beside::CheckedOut;
use crate::command::{ANSWER_IN_ENGLISH, GitProfile, REACH_DEEP_FOLDERS, git};
use crate::confinement::{links_that_lead_out, refuse_a_way_out};
use crate::deletion::{self, GitDirectory, Kept, NotRemoved, SetAside, is_about_unsaved_work};
use crate::hardening::{
    FilteredFiles, give_the_sparse_checkout_of, refuse_files_of_withheld_filters,
};
use crate::pointers::{self, place_named_in, without_line_end};
use crate::private_config::printed;
use crate::reference_tables::ReferenceTables;
use crate::saved_files::{Files, Seed, hides_files_from_status, index_records, parse_listing};
use crate::snapshot::{IndexSnapshot, names_a_place_outside, private_scratch_folder};
use crate::unsaved::{Removed, refuse_what_no_snapshot_saves};
use crate::work_tree::{self, WorkTreeHold};
use crate::worktree_content::path_from_bytes;

pub(crate) const GIT_DEADLINE: Duration = crate::command::time_allowed(Duration::from_secs(10));
pub(crate) const ADD_DEADLINE: Duration = crate::command::time_allowed(Duration::from_secs(120));
pub(crate) const STDOUT_CAP: u64 = 256 * 1024;
const LISTING_STDOUT_CAP: u64 = 512 * 1024 * 1024;
const COMMITS_TO_NAME: usize = 3;
const REMOVE_ATTEMPTS: usize = 6;
const REMOVE_RETRY_DELAY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TeardownPolicy {
    #[default]
    Auto,
    Keep,
}

impl TeardownPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            TeardownPolicy::Auto => "auto",
            TeardownPolicy::Keep => "keep",
        }
    }

    pub fn from_record(raw: &str) -> Self {
        if raw == "auto" {
            TeardownPolicy::Auto
        } else {
            TeardownPolicy::Keep
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedWorktree {
    pub path: PathBuf,
    pub repo_root: PathBuf,
    pub branch: String,
    pub teardown: TeardownPolicy,
}

pub fn migrate_owner_markers(entries: &[WorktreeEntry]) {
    for entry in entries {
        migrate_owner_marker(&entry.path);
    }
}

fn write_owner_marker(worktree_path: &Path, repo_root: &Path, branch: &str) -> Result<(), String> {
    let marker = owner_marker_path(worktree_path).ok_or_else(|| {
        format!(
            "cannot locate the git dir of {}: no `.git` pointer file",
            worktree_path.display()
        )
    })?;
    std::fs::write(&marker, owner_marker(repo_root, branch))
        .map_err(|e| format!("cannot write owner marker {}: {e}", marker.display()))
}

fn owner_marker(repo_root: &Path, branch: &str) -> String {
    format!(
        "owner=paneflow\nrepo_root={}\nbranch={}\n",
        repo_root.display(),
        branch
    )
}

pub fn managed_worktree_from_record(
    path_raw: &str,
    repo_root_raw: &str,
    branch_raw: &str,
    teardown_raw: &str,
) -> Option<ManagedWorktree> {
    let record = record(path_raw, repo_root_raw, branch_raw, teardown_raw)?;
    Some(ManagedWorktree {
        path: record.path,
        repo_root: record.repo_root,
        branch: record.branch,
        teardown: TeardownPolicy::from_record(record.teardown),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
}

pub fn checkout_label(branch: Option<&str>, path: &Path, repo_root: &Path) -> String {
    if let Some(branch) = branch.filter(|b| !b.is_empty()) {
        return branch.to_string();
    }
    let name = path.file_name();
    if name.is_some()
        && name == repo_root.file_name()
        && let Some(parent) = path.parent().and_then(Path::file_name)
    {
        return parent.to_string_lossy().into_owned();
    }
    name.map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn branch_slug_or_default(branch: &str) -> String {
    let slug = branch_slug(branch);
    if slug.is_empty() {
        "branch".to_string()
    } else {
        slug
    }
}

fn branch_hash_suffix(branch: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in branch.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")[..8].to_string()
}

static WORKTREES_ROOT: RwLock<Option<PathBuf>> = RwLock::new(None);

pub fn set_worktrees_root(dir: Option<PathBuf>) {
    let mut root = WORKTREES_ROOT.write().unwrap_or_else(|e| e.into_inner());
    *root = dir;
}

pub fn default_worktrees_root() -> Option<PathBuf> {
    paneflow_home::worktrees_dir()
}

pub fn worktrees_root() -> Option<PathBuf> {
    WORKTREES_ROOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(default_worktrees_root)
}

fn repo_name(repo_root: &Path) -> String {
    repo_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string())
}

fn repo_identity_key(repo_root: &Path) -> String {
    pointers::canonical(repo_root)
        .map(without_verbatim_prefix)
        .unwrap_or_else(|_| repo_root.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn repo_dir_name(repo_root: &Path) -> String {
    format!(
        "{}-{}",
        repo_name(repo_root),
        branch_hash_suffix(&repo_identity_key(repo_root))
    )
}

fn legacy_worktrees_parent(repo_root: &Path) -> PathBuf {
    let parent = repo_root.parent().unwrap_or(repo_root);
    parent.join(format!("{}.worktrees", repo_name(repo_root)))
}

pub fn worktrees_parent(repo_root: &Path) -> PathBuf {
    match worktrees_root() {
        Some(root) => root.join(repo_dir_name(repo_root)),
        None => legacy_worktrees_parent(repo_root),
    }
}

fn in_paneflow_path_form(repo_root: &Path, path: PathBuf) -> PathBuf {
    let roots = [
        worktrees_parent(repo_root),
        legacy_worktrees_parent(repo_root),
        repo_root.to_path_buf(),
    ];
    for root in roots {
        if let Ok(rest) = path.strip_prefix(&root) {
            return root.join(rest);
        }
        let Ok(resolved) = pointers::canonical(&root) else {
            continue;
        };
        if let Ok(rest) = path.strip_prefix(without_verbatim_prefix(resolved)) {
            return root.join(rest);
        }
    }
    path
}

#[cfg(windows)]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(not(windows))]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

pub fn worktree_dir(repo_root: &Path, branch: &str) -> PathBuf {
    worktree_dir_under(&worktrees_parent(repo_root), branch)
}

pub fn worktree_dir_under(parent: &Path, branch: &str) -> PathBuf {
    parent.join(branch_slug_or_default(branch))
}

pub fn worktree_dir_hashed(repo_root: &Path, branch: &str) -> PathBuf {
    let slug = branch_slug_or_default(branch);
    worktrees_parent(repo_root).join(format!("{slug}-{}", branch_hash_suffix(branch)))
}

pub fn has_paneflow_worktree_shape(repo_root: &Path, branch: &str, path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Some(leaf) = path.file_name() else {
        return false;
    };
    let Some(parent) = path.parent().and_then(Path::file_name) else {
        return false;
    };
    let slug = branch_slug_or_default(branch);
    let leaf_matches = leaf == OsStr::new(&slug)
        || leaf == OsStr::new(&format!("{slug}-{}", branch_hash_suffix(branch)));
    let parent_matches = parent == OsStr::new(&repo_dir_name(repo_root))
        || parent == OsStr::new(&format!("{}.worktrees", repo_name(repo_root)));
    leaf_matches && parent_matches
}

pub fn is_paneflow_worktree_dir(repo_root: &Path, branch: &str, path: &Path) -> bool {
    path == worktree_dir(repo_root, branch) || path == worktree_dir_hashed(repo_root, branch)
}

pub fn created_at(worktree_path: &Path) -> Option<SystemTime> {
    owner_marker_path(worktree_path)
        .and_then(|marker| pointers::look(&marker, Path::metadata).ok())
        .and_then(|meta| meta.modified().ok())
}

const SNAPSHOT_NAMES_TO_TRY: usize = 50;

const LONGEST_SNAPSHOT_LABEL: usize = 48;

const PARENTS_AT_ONCE: usize = 100;

const SNAPSHOT_REF_PREFIX: &str = "refs/paneflow/snapshots/";
const STAGED_CHANGES: &str = "Paneflow snapshot of the staged changes";

const LEFT_BEHIND: &str = "Commits left behind on a detached HEAD";
const SNAPSHOT_IDENTITY: &[&str] = &[
    "-c",
    "user.name=Paneflow",
    "-c",
    "user.email=paneflow@localhost",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub reference: String,
    pub commit: String,
    pub head: String,
    pub branch: Option<String>,
    pub path: PathBuf,
    pub taken_at: u64,
}

impl Snapshot {
    pub fn label(&self) -> String {
        self.branch.clone().unwrap_or_else(|| {
            self.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.head.chars().take(7).collect())
        })
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct Checkout<'a> {
    path: &'a Path,
    git_dir: PathBuf,
}

impl Checkout<'_> {
    fn git(&self, profile: GitProfile, args: &[&str]) -> std::process::Command {
        let mut command = git(profile, args);
        command
            .current_dir(self.path)
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", self.path);
        command
    }

    fn head(&self) -> Result<String, String> {
        let args = ["rev-parse", "--verify", "HEAD"];
        answer(self.git(GitProfile::Probe, &args), &args, GIT_DEADLINE)
    }

    fn commit_of_head(&self) -> Result<Option<String>, String> {
        let args = ["rev-parse", "--verify", "--quiet", "HEAD"];
        found(self.git(GitProfile::Probe, &args), &args)
    }

    fn refuse_a_missing_head(&self) -> Result<(), String> {
        let head = self.commit_of_head()?;
        let Some(missing) = self.missing_among(&head.into_iter().collect())? else {
            return Ok(());
        };
        let log = self.reflog();
        let such_as = if pointers::is_file(&log) {
            format!(
                "the last one in {} that still exists",
                crate::work_tree::shown(&log)
            )
        } else {
            "the one another branch is on".to_string()
        };
        Err(format!(
            "HEAD names the commit {missing}, which is missing or damaged. Bring it back with git \
             fetch if a remote holds it. Otherwise choose another commit, such as {such_as}, and \
             run in this worktree: git update-ref HEAD <commit>, then try again"
        ))
    }

    fn missing_among(&self, commits: &BTreeSet<String>) -> Result<Option<String>, String> {
        if commits.is_empty() {
            return Ok(None);
        }
        let named = one_per_line(commits);
        let listed = self.list_fed_with(named, &["cat-file", "--batch-check"])?;
        let mut missing = listed.lines().filter_map(|line| line.split_once(' '));
        Ok(missing
            .find(|(_, found)| *found == "missing")
            .map(|(commit, _)| commit.to_string()))
    }

    fn head_to_save(&self) -> Result<String, String> {
        self.head().map_err(|error| {
            let Ok(Some(branch)) = self.branch() else {
                return error;
            };
            let why = format!(
                "its branch {branch} has no commit, or was deleted, so a snapshot has nothing to \
                 build on"
            );
            match self.commits_left_behind() {
                Ok(commits) if commits.is_empty() => format!(
                    "{why}. Commit the files in a terminal, or bring the branch back with: git \
                     update-ref refs/heads/<branch> <commit>, then try again"
                ),
                Ok(commits) => format!(
                    "{why}, and only the reflog or a private reference of this worktree still \
                     holds {}. Keep each one with: git branch <name> <commit>, then try again. You \
                     can delete that branch once the worktree is removed",
                    named_at_most(COMMITS_TO_NAME, &commits)
                ),
                Err(error) => error,
            }
        })
    }

    fn edits_set_aside(&self) -> Result<Vec<String>, String> {
        let mut commits = Vec::new();
        for file in ["rebase-merge/autostash", "rebase-apply/autostash"] {
            let path = self.git_dir.join(file);
            if let Some(commit) = pointers::read(&path)? {
                commits.push(commit.trim().to_string());
            }
        }
        let names_a_commit =
            |name: &str| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_hexdigit());
        if let Some(other) = commits.iter().find(|commit| !names_a_commit(commit)) {
            return Err(format!(
                "Git set edits aside in {other:?}, which is not a commit"
            ));
        }
        let find = ["rev-parse", "--verify", "--quiet", "MERGE_AUTOSTASH"];
        let found =
            crate::command::run(self.git(GitProfile::Probe, &find), GIT_DEADLINE, STDOUT_CAP)
                .map_err(|error| error.of("git rev-parse"))?;
        if found.status.success() {
            commits.push(String::from_utf8_lossy(&found.stdout).trim().to_string());
        } else if found.status.code() != Some(1) {
            succeeded(&found, "git rev-parse MERGE_AUTOSTASH")?;
        }
        Ok(commits)
    }

    fn commits_left_behind(&self) -> Result<Vec<String>, String> {
        let mut recorded = self.commits_recorded_here()?;
        recorded.extend(self.commits_of_private_references()?);
        if !recorded.is_empty() {
            let still_listed = self.commits_of_stashes()?;
            recorded.retain(|commit| !still_listed.contains(commit));
        }
        if recorded.is_empty() {
            return Ok(Vec::new());
        }
        let has_a_commit = self.commit_of_head()?.is_some();
        let held_by_none = |commits: String| {
            let list = ["rev-list", "--parents", "--ignore-missing", "--stdin"];
            let held = ["--not", "--branches", "--remotes", "--tags"];
            let head = has_a_commit.then_some("HEAD");
            let list: Vec<&str> = list.into_iter().chain(held).chain(head).collect();
            self.list_fed_with(commits, &list)
        };
        let mut commits = one_per_line(&recorded);
        if held_by_none(commits.clone())?.is_empty() {
            return Ok(Vec::new());
        }
        for commit in self.commits_in_reflogs_of_branches()? {
            commits.push_str(&format!("^{commit}\n"));
        }
        let listed = held_by_none(commits)?;
        let lines = || listed.lines().map(|line| line.split(' '));
        let parents: HashSet<&str> = lines().flat_map(|commits| commits.skip(1)).collect();
        Ok(lines()
            .filter_map(|mut commits| commits.next())
            .filter(|commit| !parents.contains(commit))
            .map(str::to_string)
            .collect())
    }

    fn reflog(&self) -> PathBuf {
        self.git_dir.join("logs").join("HEAD")
    }

    fn commits_recorded_here(&self) -> Result<BTreeSet<String>, String> {
        let mut commits = BTreeSet::new();
        let mut left = vec![self.git_dir.join("logs")];
        while let Some(log) = left.pop() {
            if !pointers::is_there(&log)? {
                continue;
            }
            let found = pointers::look(&log, Path::symlink_metadata)
                .map_err(|error| pointers::cannot_read(&log, &error))?;
            if found.is_dir() {
                left.extend(pointers::folder_entries(&log)?);
                continue;
            }
            let advice = || {
                format!(
                    "Look in {} for the commits you need, keep each one with: git branch <name> \
                     <commit>, then delete that file and try again",
                    crate::work_tree::shown(&log)
                )
            };
            let recorded = pointers::read_bytes_up_to(LISTING_STDOUT_CAP, &log)?
                .as_deref()
                .and_then(commits_in_a_reflog)
                .ok_or_else(|| {
                    format!(
                        "a reflog of this worktree is damaged, so a commit that only it holds \
                         would not show. {}",
                        advice()
                    )
                })?;
            if let Some(missing) = self.missing_among(&recorded)? {
                return Err(format!(
                    "a reflog of this worktree names the commit {missing}, which is missing or \
                     damaged. {}",
                    advice()
                ));
            }
            commits.extend(recorded);
        }
        if ReferenceTables::are_in(&self.git_dir)? {
            let objects = self.repository()?.join("objects");
            let format = self.object_format()?;
            let tables = ReferenceTables::copied_from(&self.git_dir, &objects, &format)?;
            commits.extend(tables.commits_in_reflogs()?);
        }
        Ok(commits)
    }

    fn commits_in_reflogs_of_branches(&self) -> Result<BTreeSet<String>, String> {
        let repository = self.repository()?;
        let list = ["for-each-ref", "--format=%(refname)", "refs/heads"];
        let branches = self.list_fed_with(String::new(), &list)?;
        let mut commits = BTreeSet::new();
        for branch in branches.lines() {
            let log = repository.join("logs").join(branch);
            let content = pointers::read_bytes_up_to(LISTING_STDOUT_CAP, &log);
            let content = content.ok().flatten().unwrap_or_default();
            let lines = content.split(|byte| *byte == b'\n');
            commits.extend(lines.filter_map(commits_in_a_line).flatten());
        }
        if ReferenceTables::are_in(&repository)? {
            let objects = repository.join("objects");
            let format = self.object_format()?;
            let tables = ReferenceTables::copied_from(&repository, &objects, &format)?;
            commits.extend(tables.commits_in_reflogs_of_branches()?);
        }
        Ok(commits)
    }

    fn repository(&self) -> Result<PathBuf, String> {
        crate::repo::resolve_main_git_dir(&self.git_dir)
            .filter(|shared| !same_directory(shared, &self.git_dir))
            .ok_or_else(|| "Paneflow cannot find the repository of this worktree".to_string())
    }

    fn object_format(&self) -> Result<String, String> {
        let ask = ["rev-parse", "--show-object-format"];
        answer(self.git(GitProfile::Probe, &ask), &ask, GIT_DEADLINE)
    }

    fn commits_of_stashes(&self) -> Result<BTreeSet<String>, String> {
        const ONLY_THE_STASH: &str = "--glob=refs/stas[h]";
        let list = ["log", "--walk-reflogs", "--format=%H", ONLY_THE_STASH, "--"];
        let command = self.git(GitProfile::Probe, &list);
        let listed = crate::command::run(command, ADD_DEADLINE, LISTING_STDOUT_CAP)
            .map_err(|error| error.of("git log"))?;
        succeeded(&listed, "git log --walk-reflogs")?;
        let listed = String::from_utf8_lossy(&listed.stdout);
        Ok(listed.lines().map(str::to_string).collect())
    }

    fn commits_of_private_references(&self) -> Result<BTreeSet<String>, String> {
        const BROKEN: &str = "broken ref";
        let list = [
            "for-each-ref",
            "--format=%(objectname)",
            "refs/bisect",
            "refs/rewritten",
            "refs/worktree",
        ];
        let mut command = self.git(GitProfile::Probe, &list);
        command.envs(ANSWER_IN_ENGLISH.iter().copied());
        let listed = crate::command::run(command, GIT_DEADLINE, LISTING_STDOUT_CAP)
            .map_err(|error| error.of("git for-each-ref"))?;
        succeeded(&listed, "git for-each-ref")?;
        let warned = String::from_utf8_lossy(&listed.stderr);
        if let Some(broken) = warned.lines().find(|line| line.contains(BROKEN)) {
            return Err(format!(
                "Git cannot read a private reference of this worktree: {broken}. If you do not \
                 need it, delete its file in {}, then try again",
                crate::work_tree::shown(&self.git_dir)
            ));
        }
        let commits = String::from_utf8_lossy(&listed.stdout);
        let commits = commits.lines().map(str::to_string).collect();
        match self.missing_among(&commits)? {
            Some(missing) => Err(format!(
                "a private reference of this worktree (refs/bisect, refs/rewritten or \
                 refs/worktree) names the commit {missing}, which is missing or damaged. If you do \
                 not need that reference, delete it in this worktree with: git update-ref -d \
                 <reference>, then try again"
            )),
            None => Ok(commits),
        }
    }

    fn list_fed_with(&self, stdin: String, list: &[&str]) -> Result<String, String> {
        let what = what_git_was_asked(list);
        let (listed, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
            self.git(GitProfile::Probe, list),
            stdin.into_bytes(),
            ADD_DEADLINE,
            LISTING_STDOUT_CAP,
        )
        .map_err(|error| error.of(&what))?;
        succeeded(&listed, &what)?;
        if truncated {
            return Err(format!("{what} listed too many commits"));
        }
        Ok(String::from_utf8_lossy(&listed.stdout).into_owned())
    }

    fn branch(&self) -> Result<Option<String>, String> {
        let args = ["symbolic-ref", "--quiet", "--short", "HEAD"];
        found(self.git(GitProfile::Probe, &args), &args)
    }
}

fn commits_in_a_reflog(content: &[u8]) -> Option<BTreeSet<String>> {
    if content.is_empty() {
        return Some(BTreeSet::new());
    }
    let lines = content.strip_suffix(b"\n")?.split(|byte| *byte == b'\n');
    let commits: Option<Vec<Vec<String>>> = lines.map(commits_in_a_line).collect();
    Some(commits?.into_iter().flatten().collect())
}

fn commits_in_a_line(line: &[u8]) -> Option<Vec<String>> {
    const LENGTHS: [usize; 2] = [40, 64];
    let mut words = line.splitn(3, |byte| *byte == b' ');
    let (before, after, _who) = (words.next()?, words.next()?, words.next()?);
    let is_whole =
        |commit: &[u8]| LENGTHS.contains(&commit.len()) && commit.iter().all(u8::is_ascii_hexdigit);
    if before.len() != after.len() || !is_whole(before) || !is_whole(after) {
        return None;
    }
    let is_a_commit = |commit: &&[u8]| commit.iter().any(|digit| *digit != b'0');
    let commits = [before, after].into_iter().filter(is_a_commit);
    Some(
        commits
            .map(|commit| String::from_utf8_lossy(commit).into_owned())
            .collect(),
    )
}

fn one_per_line(commits: &BTreeSet<String>) -> String {
    commits.iter().map(|commit| format!("{commit}\n")).collect()
}

fn named_at_most(most: usize, commits: &[String]) -> String {
    let named = commits.iter().take(most).map(String::as_str);
    let named = named.collect::<Vec<_>>().join(", ");
    match commits.len().saturating_sub(most) {
        0 => named,
        others => format!("{named} and {others} more"),
    }
}

struct SnapshotIndex<'a> {
    checkout: &'a Checkout<'a>,
    folder: PathBuf,
    files: HashSet<Vec<u8>>,
}

impl Drop for SnapshotIndex<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl<'a> SnapshotIndex<'a> {
    fn holding(checkout: &'a Checkout<'a>, files: &Files) -> Result<Self, String> {
        let folder = private_scratch_folder("saved")
            .map_err(|error| format!("Paneflow cannot prepare a private index: {error}"))?;
        let index = Self {
            checkout,
            folder,
            files: files.keys().cloned().collect(),
        };
        index.feed(&["-z", "--index-info"], index_records(files))?;
        Ok(index)
    }

    fn git(&self, args: &[&str]) -> std::process::Command {
        let whole_tree = [
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "core.safecrlf=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            REACH_DEEP_FOLDERS,
        ];
        let mut command = self
            .checkout
            .git(GitProfile::UserAction, &[&whole_tree, args].concat());
        command
            .env("GIT_INDEX_FILE", self.folder.join("index"))
            .envs(ANSWER_IN_ENGLISH.iter().copied());
        command
    }

    fn feed(&self, options: &[&str], stdin: Vec<u8>) -> Result<(), String> {
        let command = self.git(&[&["update-index"], options].concat());
        let (out, _) = crate::command::run_feeding_stdin_keeping_stdout_head(
            command,
            stdin,
            ADD_DEADLINE,
            STDOUT_CAP,
        )
        .map_err(|error| error.of("git update-index"))?;
        succeeded(&out, "git update-index")
    }

    fn leave_absent(&self, paths: &[Vec<u8>]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut names = paths.join(&0);
        names.push(0);
        self.feed(&["-z", "--skip-worktree", "--stdin"], names)
    }

    fn add_everything_but(&self, kept_out: &[Vec<u8>]) -> Result<(), String> {
        let from_stdin = ["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"];
        let mut stored = b".\0".to_vec();
        for path in kept_out {
            stored.extend_from_slice(b":(exclude,literal)");
            stored.extend_from_slice(path);
            stored.push(0);
        }
        let (out, _) = crate::command::run_feeding_stdin_keeping_stdout_head(
            self.git(&from_stdin),
            stored,
            ADD_DEADLINE,
            STDOUT_CAP,
        )
        .map_err(|error| error.of("git add -A"))?;
        succeeded(&out, "git add -A")?;
        let is_a_file = |name: &[u8]| self.files.contains(name);
        match crate::command::what_git_could_not_read(&out.stderr, is_a_file) {
            Some(unread) => Err(format!("git add -A could not read everything: {unread}")),
            None => Ok(()),
        }
    }

    fn files(&self) -> Result<Files, String> {
        let list = self.git(&["ls-files", "--stage", "-z"]);
        let out = crate::command::run(list, ADD_DEADLINE, LISTING_STDOUT_CAP)
            .map_err(|error| error.of("git ls-files"))?;
        succeeded(&out, "git ls-files")?;
        let files = parse_listing(&out.stdout)?;
        match files.keys().find(|path| names_a_place_outside(path)) {
            Some(path) => Err(format!(
                "a snapshot would hold a file outside of the worktree: {:?}",
                String::from_utf8_lossy(path)
            )),
            None => Ok(files),
        }
    }

    fn tree(&self) -> Result<String, String> {
        let args = ["write-tree"];
        answer(self.git(&args), &args, ADD_DEADLINE)
    }
}

fn succeeded(out: &paneflow_process::BoundedOutput, what: &str) -> Result<(), String> {
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "{what} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

fn is_held_by_a_reference(repo_root: &Path, commit: &str) -> Result<bool, String> {
    let list = [
        "for-each-ref",
        "--count=1",
        "--contains",
        commit,
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ];
    Ok(!probe_git(repo_root, &list, GIT_DEADLINE)?.is_empty())
}

fn holds_nothing_to_save(
    repo_root: &Path,
    worktree_path: &Path,
    left_out: &[String],
) -> Result<bool, String> {
    let checkout = Checkout {
        path: worktree_path,
        git_dir: registered_git_dir(repo_root, worktree_path)?,
    };
    checkout.refuse_a_missing_head()?;
    Ok(left_out.is_empty()
        && is_clean(worktree_path)?
        && !hides_files_from_status(worktree_path, GIT_DEADLINE)?
        && checkout.edits_set_aside()?.is_empty()
        && checkout.commits_left_behind()?.is_empty()
        && (checkout.branch()?.is_some() || is_held_by_a_reference(repo_root, &checkout.head()?)?))
}

fn snapshot_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    recorded_path: &Path,
    ways_out: &[String],
    restricted: bool,
) -> Result<Option<Snapshot>, String> {
    let checkout = Checkout {
        path: worktree_path,
        git_dir: registered_git_dir(repo_root, worktree_path)?,
    };
    let head = checkout.head_to_save()?;
    let branch = checkout.branch()?;
    let set_aside = checkout.edits_set_aside()?;
    let left_behind = checkout.commits_left_behind()?;
    let kept_out: Vec<String> = ways_out
        .iter()
        .map(|link| format!(":(exclude,literal){link}"))
        .collect();
    refuse_files_of_withheld_filters(
        worktree_path,
        FilteredFiles::StoredFrom {
            git_dir: &checkout.git_dir,
            kept_out: &kept_out,
        },
    )?;
    let committed = files_of(&checkout, &head)?;
    let read_index =
        || IndexSnapshot::take(worktree_path, std::time::Instant::now() + ADD_DEADLINE);
    let indexed = read_index()?;
    let read_seed = || {
        Seed::read(
            worktree_path,
            &committed,
            ways_out,
            restricted,
            ADD_DEADLINE,
        )
    };
    let seed = read_seed()?;
    let deadline = std::time::Instant::now() + ADD_DEADLINE;
    let followed = seed.with_submodules_at_their_commit(worktree_path, deadline)?;
    let submodules = followed.iter().filter(|(_, listed)| listed.is_gitlink());
    let links = ways_out.iter().map(|link| link.as_bytes().to_vec());
    let left_alone: Vec<Vec<u8>> = links
        .chain(submodules.map(|(path, _)| path.clone()))
        .collect();
    let index = SnapshotIndex::holding(&checkout, &followed)?;
    index.leave_absent(&seed.absent_by_choice)?;
    index.add_everything_but(&left_alone)?;
    let stored = index.files()?;
    seed.refuse_new_repositories_in(worktree_path, &stored)?;
    let tree = index.tree()?;
    drop(index);
    let tracks = |index: &IndexSnapshot| -> Vec<_> {
        let tracked = index.entries().iter();
        tracked
            .map(|entry| {
                (
                    entry.path.clone(),
                    entry.oid.clone(),
                    entry.mode,
                    entry.stage,
                )
            })
            .collect()
    };
    if tracks(&read_index()?) != tracks(&indexed) || (restricted && read_seed()? != seed) {
        return Err(format!(
            "the files in {} changed while Paneflow saved it",
            recorded_path.display()
        ));
    }
    let staged = seed.staged_with_the_submodule_commits_of(&stored);
    let head_tree = run_git(
        repo_root,
        &["rev-parse", "--verify", &format!("{head}^{{tree}}")],
        GIT_DEADLINE,
    )?;
    let staged = if staged == committed {
        head_tree.clone()
    } else {
        SnapshotIndex::holding(&checkout, &staged)?.tree()?
    };
    let nothing_to_save = tree == head_tree
        && set_aside.is_empty()
        && left_behind.is_empty()
        && staged == head_tree
        && ways_out.is_empty()
        && (branch.is_some() || is_held_by_a_reference(repo_root, &head)?);
    if nothing_to_save {
        return Ok(None);
    }
    let named_after = branch.as_deref().map_or_else(
        || {
            let folder = recorded_path.file_name().unwrap_or_default();
            folder.to_string_lossy()
        },
        Into::into,
    );
    let mut label = branch_slug_or_default(&named_after);
    label.truncate(LONGEST_SNAPSHOT_LABEL);
    let taken = |taken_at: u64| -> Result<String, String> {
        let date = format!("{taken_at} +0000");
        let commit_holding = |tree: &str, parents: &[&str], message: &str| {
            let parents = parents.iter().flat_map(|parent| ["-p", parent]);
            let args: Vec<&str> = SNAPSHOT_IDENTITY
                .iter()
                .copied()
                .chain(["commit-tree", tree])
                .chain(parents)
                .chain(["-m", message])
                .collect();
            let mut command = git(GitProfile::UserAction, &args);
            command
                .current_dir(repo_root)
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date);
            answer(command, &args, GIT_DEADLINE)
        };
        let staged_commit = if staged == head_tree && set_aside.is_empty() && left_behind.is_empty()
        {
            None
        } else {
            let mut kept = left_behind.clone();
            while kept.len() > PARENTS_AT_ONCE {
                let together: Vec<String> = kept.drain(..PARENTS_AT_ONCE).collect();
                let together: Vec<&str> = together.iter().map(String::as_str).collect();
                kept.push(commit_holding(&head_tree, &together, LEFT_BEHIND)?);
            }
            kept.insert(0, head.clone());
            let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
            Some(commit_holding(&staged, &kept, STAGED_CHANGES)?)
        };
        let parents: Vec<&str> = [&head]
            .into_iter()
            .chain(&staged_commit)
            .chain(&set_aside)
            .map(String::as_str)
            .collect();
        let message = format!(
            "Paneflow snapshot of {}\n\nPaneflow-Path: {}\nPaneflow-Branch: {}\nPaneflow-Head: {head}\nPaneflow-Taken-At: {taken_at}\n",
            branch.as_deref().unwrap_or("detached HEAD"),
            recorded_path.display(),
            branch.as_deref().unwrap_or(""),
        );
        commit_holding(&tree, &parents, &message)
    };
    let is_of_this_worktree = |known: &Snapshot| known.head == head && known.path == recorded_path;
    let earlier = list_snapshots(repo_root)?
        .into_iter()
        .find(is_of_this_worktree);
    if let Some(earlier) = earlier
        && taken(earlier.taken_at)? == earlier.commit
    {
        return Ok(Some(earlier));
    }
    let taken_at = unix_now();
    let commit = taken(taken_at)?;
    let reference = record_snapshot(repo_root, &format!("{label}-{taken_at}"), &commit)?;
    Ok(Some(Snapshot {
        reference,
        commit,
        head,
        branch,
        path: recorded_path.to_path_buf(),
        taken_at,
    }))
}

fn record_snapshot(repo_root: &Path, name: &str, commit: &str) -> Result<String, String> {
    const ONLY_IF_ABSENT: &str = "";
    let mut attempt = 1;
    loop {
        let reference = match attempt {
            1 => format!("{SNAPSHOT_REF_PREFIX}{name}"),
            _ => format!("{SNAPSHOT_REF_PREFIX}{name}-{attempt}"),
        };
        let create = ["update-ref", &reference, commit, ONLY_IF_ABSENT];
        let Err(error) = run_git(repo_root, &create, GIT_DEADLINE) else {
            return Ok(reference);
        };
        if reference_at(repo_root, &reference)?.as_deref() == Some(commit) {
            return Ok(reference);
        }
        if attempt == SNAPSHOT_NAMES_TO_TRY {
            return Err(error);
        }
        attempt += 1;
    }
}

pub fn list_snapshots(repo_root: &Path) -> Result<Vec<Snapshot>, String> {
    let stdout = probe_git(
        repo_root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(contents:body)%01",
            SNAPSHOT_REF_PREFIX,
        ],
        GIT_DEADLINE,
    )?;
    Ok(parse_snapshot_refs(&stdout))
}

pub fn parse_snapshot_refs(stdout: &str) -> Vec<Snapshot> {
    let mut out = Vec::new();
    for record in stdout.split('\u{1}') {
        let mut fields = record.trim_start_matches('\n').splitn(3, '\0');
        let (Some(reference), Some(commit), Some(body)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if reference.is_empty() {
            continue;
        }
        let mut path = None;
        let mut branch = None;
        let mut head = None;
        let mut taken_at = 0;
        for line in body.lines() {
            if let Some(v) = line.strip_prefix("Paneflow-Path: ") {
                path = Some(PathBuf::from(v.trim()));
            } else if let Some(v) = line.strip_prefix("Paneflow-Branch: ") {
                branch = Some(v.trim().to_string()).filter(|b| !b.is_empty());
            } else if let Some(v) = line.strip_prefix("Paneflow-Head: ") {
                head = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("Paneflow-Taken-At: ") {
                taken_at = v.trim().parse().unwrap_or(0);
            }
        }
        let (Some(path), Some(head)) = (path, head) else {
            continue;
        };
        out.push(Snapshot {
            reference: reference.to_string(),
            commit: commit.to_string(),
            head,
            branch,
            path,
            taken_at,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.taken_at));
    out
}

pub fn delete_snapshot(repo_root: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let hold = work_tree::hold_git_directory(repo_root)?;
    let repo_root = hold.repository();
    let delete = ["update-ref", "-d", &snapshot.reference, &snapshot.commit];
    run_git(repo_root, &delete, GIT_DEADLINE)
        .map(|_| ())
        .or_else(|error| {
            let find = ["for-each-ref", "--format=%(refname)", &snapshot.reference];
            match probe_git(repo_root, &find, GIT_DEADLINE) {
                Ok(found) if found.is_empty() => Ok(()),
                _ => Err(error),
            }
        })
}

pub fn restore_snapshot(repo_root: &Path, snapshot: &Snapshot) -> Result<PathBuf, String> {
    finish_earlier_removals(repo_root);
    let entries = list_worktrees(repo_root)?;
    let label = snapshot.label();
    let path = if !pointers::may_exist(&snapshot.path)
        && has_paneflow_worktree_shape(repo_root, &label, &snapshot.path)
    {
        snapshot.path.clone()
    } else {
        match plan_branch_checkout(&entries, repo_root, &label)? {
            BranchCheckout::Existing(path) | BranchCheckout::Create(path) => path,
        }
    };
    let hold = work_tree::hold(repo_root, &path)?;
    let (held_repo, held_path) = (hold.repository(), hold.work_tree());
    pointers::refuse_what_exists(held_path, "exists; remove it first, then restore again")?;
    for written in [&snapshot.head, &snapshot.commit] {
        refuse_files_of_withheld_filters(
            held_repo,
            FilteredFiles::WrittenByANewCheckoutOf(written),
        )?;
    }
    if let Some(parent) = held_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let path_s = held_path.to_string_lossy().into_owned();
    let over_a_dead_registration = has_lost_its_head(&hold, held_path).then_some("--force");
    let add: Vec<&str> = ["worktree", "add", "--detach"]
        .into_iter()
        .chain(over_a_dead_registration)
        .chain([path_s.as_str(), &snapshot.head])
        .collect();
    run_deep_git(held_repo, &add, ADD_DEADLINE)
        .map_err(|error| said_when_made(held_path, error))?;
    let finish = || -> Result<(), String> {
        name_its_git_directory(&hold)?;
        keep_sparse_checkout(&hold, held_repo, held_path);
        log_commits_left_behind(held_path, snapshot)?;
        if let Some(branch) = snapshot.branch.as_deref()
            && !entries
                .iter()
                .any(|entry| entry.branch.as_deref() == Some(branch))
            && reference_at(held_repo, &format!("refs/heads/{branch}"))?.as_ref()
                == Some(&snapshot.head)
        {
            run_deep_git(held_path, &["switch", "--quiet", branch], ADD_DEADLINE)?;
        }
        let tree = format!("{}^{{tree}}", snapshot.commit);
        run_deep_git(held_path, &["read-tree", "-m", "-u", &tree], ADD_DEADLINE)?;
        write_files_a_sparse_checkout_skips(held_path, snapshot)?;
        let staged = parents_of(held_repo, &snapshot.commit)?
            .get(1)
            .map(|staged| format!("{staged}^{{tree}}"));
        let reset = ["reset", "--quiet"].into_iter();
        let reset = reset.chain(staged.as_deref()).chain(["--", "."]);
        run_deep_git(held_path, &reset.collect::<Vec<_>>(), ADD_DEADLINE)?;
        write_owner_marker(held_path, repo_root, &label)?;
        for failure in copy_include_files(held_repo, held_path).failures {
            log::warn!("snapshot restore: {failure}");
        }
        give_back_edits_set_aside(held_repo, snapshot)
    };
    if let Err(e) = finish() {
        let _ = files_to_delete(&hold, held_repo).and_then(|files| {
            remove_held_checkout(&hold, held_repo, held_path, Removal::Forced, &files)
        });
        return Err(e);
    }
    let _ = delete_snapshot(held_repo, snapshot);
    Ok(path)
}

fn parents_of(repo: &Path, commit: &str) -> Result<Vec<String>, String> {
    let list = ["rev-list", "--parents", "--max-count=1", commit];
    let listed = probe_git(repo, &list, GIT_DEADLINE)?;
    Ok(listed.split(' ').skip(1).map(str::to_string).collect())
}

fn log_commits_left_behind(checkout: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let parents = parents_of(checkout, &snapshot.commit)?;
    let Some(staged) = parents.get(1) else {
        return Ok(());
    };
    let parents = parents_of(checkout, staged)?;
    let left_behind = parents.get(1..).unwrap_or_default();
    if left_behind.is_empty() {
        return Ok(());
    }
    for commit in left_behind.iter().chain([&snapshot.head]) {
        let log = [
            "update-ref",
            "--no-deref",
            "-m",
            LEFT_BEHIND,
            "HEAD",
            commit,
        ];
        run_git(checkout, &log, GIT_DEADLINE)?;
    }
    Ok(())
}

fn give_back_edits_set_aside(repo_root: &Path, snapshot: &Snapshot) -> Result<(), String> {
    for commit in parents_of(repo_root, &snapshot.commit)?.iter().skip(2) {
        let message = format!("autostash of {}", snapshot.label());
        let store = ["stash", "store", "--quiet", "-m", &message, commit];
        run_git(
            repo_root,
            &[SNAPSHOT_IDENTITY, &store].concat(),
            GIT_DEADLINE,
        )?;
    }
    Ok(())
}

fn write_files_a_sparse_checkout_skips(checkout: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let changed = [
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-renames",
        "--diff-filter=d",
        &snapshot.head,
        &snapshot.commit,
    ];
    let mut changed = git(GitProfile::Probe, changed);
    changed.current_dir(checkout);
    let changed = crate::command::run(changed, ADD_DEADLINE, LISTING_STDOUT_CAP)
        .map_err(|error| error.of("git diff-tree"))?;
    succeeded(&changed, "git diff-tree")?;
    let missing: Vec<&[u8]> = changed
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty() && !names_a_place_outside(path))
        .filter(|path| {
            checkout
                .join(path_from_bytes(path))
                .symlink_metadata()
                .is_err()
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let write = [
        "-c",
        REACH_DEEP_FOLDERS,
        "checkout-index",
        "--ignore-skip-worktree-bits",
        "-z",
        "--stdin",
    ];
    let mut write = git(GitProfile::UserAction, write);
    write.current_dir(checkout);
    let mut names = missing.join(&0);
    names.push(0);
    let (out, _) = crate::command::run_feeding_stdin_keeping_stdout_head(
        write,
        names,
        ADD_DEADLINE,
        STDOUT_CAP,
    )
    .map_err(|error| error.of("git checkout-index"))?;
    succeeded(&out, "git checkout-index")
}

pub fn retry_while_held<E>(
    attempts: usize,
    delay: Duration,
    mut remove: impl FnMut() -> Result<(), E>,
) -> Result<(), E> {
    let attempts = attempts.max(1);
    let mut outcome = remove();
    for _ in 1..attempts {
        if outcome.is_ok() {
            return outcome;
        }
        std::thread::sleep(delay);
        outcome = remove();
    }
    outcome
}

fn links_out_of(hold: &WorkTreeHold) -> Result<Vec<String>, String> {
    if !hold.is_restricted() {
        return Ok(Vec::new());
    }
    let git_dir = registered_git_dir(hold.repository(), hold.work_tree())?;
    links_that_lead_out(hold.work_tree(), &git_dir)
}

fn refuse_a_removal_that_loses_work(
    hold: &WorkTreeHold,
    left_out: &[String],
) -> Result<(), String> {
    let removed = Removed {
        checkout: hold.work_tree(),
        git_dir: &registered_git_dir(hold.repository(), hold.work_tree())?,
        left_out,
        restricted: hold.is_restricted(),
    };
    refuse_what_no_snapshot_saves(&removed, ADD_DEADLINE)
}

pub fn snapshot_and_remove(
    repo_root: &Path,
    worktree_path: &Path,
) -> Result<Option<Snapshot>, String> {
    snapshot_and_remove_known(repo_root, worktree_path, None).map_err(|kept| kept.why)
}

fn snapshot_and_remove_known(
    repo_root: &Path,
    worktree_path: &Path,
    known: Option<&FolderIdentity>,
) -> Result<Option<Snapshot>, NotRemoved> {
    let mut known = known.copied();
    remove_once_free(|| snapshot_and_remove_once(repo_root, worktree_path, &mut known))
}

fn remove_once_free<T>(mut remove: impl FnMut() -> Result<T, NotRemoved>) -> Result<T, NotRemoved> {
    let mut waits = REMOVE_ATTEMPTS - 1;
    loop {
        let refused = match remove() {
            Err(refused) if refused.may_pass => refused,
            outcome => return outcome,
        };
        loop {
            if waits == 0 {
                return Err(refused);
            }
            waits -= 1;
            std::thread::sleep(REMOVE_RETRY_DELAY);
            if !refused.in_use.as_ref().is_some_and(is_still_in_use) {
                break;
            }
        }
    }
}

fn snapshot_and_remove_once(
    repo_root: &Path,
    worktree_path: &Path,
    known: &mut Option<FolderIdentity>,
) -> Result<Option<Snapshot>, NotRemoved> {
    registered_git_dir(repo_root, worktree_path)?;
    let hold = work_tree::hold(repo_root, worktree_path)?;
    let checkout = KnownFolder::at(worktree_path)?.known_as(known.as_ref(), worktree_path)?;
    *known = Some(checkout.identity);
    let (held_repo, held_path) = (hold.repository(), hold.work_tree());
    migrate_owner_marker(held_path);
    if !has_owner_marker(held_path) {
        return Err(format!(
            "{} was not created by Paneflow - remove it with git worktree remove",
            worktree_path.display()
        )
        .into());
    }
    let files = files_to_delete(&hold, held_repo)?;
    let left_out = links_out_of(&hold)?;
    refuse_a_removal_that_loses_work(&hold, &left_out)?;
    let snapshot = if holds_nothing_to_save(held_repo, held_path, &left_out)? {
        None
    } else {
        let snapshot = snapshot_worktree(
            held_repo,
            held_path,
            worktree_path,
            &left_out,
            hold.is_restricted(),
        )?;
        if links_out_of(&hold)? != left_out {
            if let Some(snapshot) = &snapshot {
                let _ = delete_snapshot(held_repo, snapshot);
            }
            return Err(format!(
                "the links in {} changed while Paneflow saved it",
                worktree_path.display()
            )
            .into());
        }
        snapshot
    };
    if !left_out.is_empty() {
        log::warn!(
            "worktree snapshot of {}: left out what is behind the links {}",
            worktree_path.display(),
            left_out.join(", ")
        );
    }
    let git_dir = git_dir_to_delete(&hold, held_repo, Removal::Forced)?;
    delete_checkout(&checkout, &git_dir, &files, hold.repository())?;
    let _ = prune(held_repo);
    remove_empty_repo_dir(repo_root, worktree_path);
    Ok(snapshot)
}

pub fn is_still_in_use(place: &paneflow_home::held::InUse) -> bool {
    pointers::refuse_a_way_to_a_share(place.path()).is_ok()
        && pointers::look(place.path(), |_| place.open_again())
            .is_err_and(|error| error.kind() == std::io::ErrorKind::ResourceBusy)
}

fn files_of(checkout: &Checkout<'_>, commit: &str) -> Result<Files, String> {
    let list = ["ls-tree", "-r", "--full-tree", "-z", commit];
    let listed = crate::command::run(
        checkout.git(GitProfile::Probe, &list),
        ADD_DEADLINE,
        LISTING_STDOUT_CAP,
    )
    .map_err(|error| error.of("git ls-tree"))?;
    succeeded(&listed, "git ls-tree")?;
    parse_listing(&listed.stdout)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Removal {
    Forced,
    OnlyIfClean,
}

#[derive(Debug)]
struct KnownFolder {
    real: PathBuf,
    identity: FolderIdentity,
}

impl KnownFolder {
    fn at(path: &Path) -> Result<Self, String> {
        let unreadable = |error| pointers::cannot_read(path, &error);
        let found = pointers::look(path, Path::symlink_metadata).map_err(unreadable)?;
        if !found.is_dir() {
            return Err(format!("{} leads to another folder", path.display()));
        }
        let identity = FolderIdentity::of(path).map_err(unreadable)?;
        let real = pointers::canonical(path).map_err(unreadable)?;
        Ok(Self { real, identity })
    }

    fn known_as(self, known: Option<&FolderIdentity>, path: &Path) -> Result<Self, String> {
        if known.is_some_and(|known| *known != self.identity) {
            return Err(format!("{} is no longer the folder it was", path.display()));
        }
        Ok(self)
    }
}

fn remove_held_checkout(
    hold: &WorkTreeHold,
    repo_root: &Path,
    worktree_path: &Path,
    removal: Removal,
    files: &KnownFiles,
) -> Result<(), String> {
    let checkout = KnownFolder::at(worktree_path)?;
    remove_once_free(|| {
        let git_dir = git_dir_to_delete(hold, repo_root, removal)?;
        delete_checkout(&checkout, &git_dir, files, repo_root)
    })
    .map_err(|kept| kept.why)
}

fn files_to_delete(hold: &WorkTreeHold, repo_root: &Path) -> Result<KnownFiles, String> {
    let checkout = KnownFolder::at(hold.work_tree())?;
    deletion::files_of(&checkout.real, &real_git_dir(hold, repo_root)?).map_err(|error| {
        format!(
            "Paneflow cannot list the files of {}: {error}",
            hold.work_tree().display()
        )
    })
}

fn real_git_dir(hold: &WorkTreeHold, repo_root: &Path) -> Result<PathBuf, String> {
    let registered = registered_git_dir(repo_root, hold.work_tree())?;
    let name = registered.file_name().unwrap_or_default();
    if hold.is_restricted() {
        return hold.named_worktree(name);
    }
    let folder = registered.parent().unwrap_or(&registered);
    let folder =
        pointers::canonical(folder).map_err(|error| pointers::cannot_read(folder, &error))?;
    Ok(folder.join(name))
}

fn git_dir_to_delete(
    hold: &WorkTreeHold,
    repo_root: &Path,
    removal: Removal,
) -> Result<PathBuf, String> {
    let worktree_path = hold.work_tree();
    let git_dir = real_git_dir(hold, repo_root)?;
    let shown = worktree_path.display();
    if pointers::is_there(&git_dir.join("locked"))? {
        return Err(format!(
            "{shown} is locked; unlock it with git worktree unlock"
        ));
    }
    if removal == Removal::OnlyIfClean {
        if pointers::is_there(&git_dir.join("modules"))? {
            return Err(format!("{shown} contains submodules"));
        }
        if !is_clean(worktree_path)? {
            return Err(format!("{shown} contains modified or untracked files"));
        }
    }
    Ok(git_dir)
}

fn delete_checkout(
    checkout: &KnownFolder,
    git_dir: &Path,
    files: &KnownFiles,
    repo_root: &Path,
) -> Result<(), NotRemoved> {
    let shown = crate::repo::strip_verbatim_prefix(checkout.real.clone());
    let failed = |error: std::io::Error| NotRemoved {
        why: format!("{} could not be deleted: {error}", shown.display()),
        in_use: paneflow_home::held::InUse::told_by(&error),
        may_pass: cfg!(windows),
        is_gone: false,
    };
    let record = FolderIdentity::of(git_dir).map_err(failed)?;
    let git_dir = GitDirectory::at(git_dir, record).map_err(failed)?;
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFolderMoves);
    let set_aside = SetAside::take(&checkout.real, &checkout.identity, &record, files);
    #[cfg(test)]
    if set_aside.is_err() {
        crate::hardening::act_as_a_live_pane(crate::hardening::Moment::AfterARefusedDeletion);
    }
    let set_aside = set_aside.map_err(failed)?;
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BetweenDeletions);
    let gone = |why: String| NotRemoved {
        why,
        in_use: None,
        may_pass: false,
        is_gone: true,
    };
    let left_in = |path: PathBuf| crate::repo::strip_verbatim_prefix(path);
    match set_aside.delete_what_is_saved(Some(&git_dir), files) {
        Ok(()) => Ok(()),
        Err(Kept::Whole(why)) => {
            let name = checkout.real.file_name().unwrap_or_default();
            match set_aside.put_back(name) {
                Ok(()) => {
                    let is_about_work = is_about_unsaved_work(&why);
                    let kept = failed(why);
                    Err(NotRemoved {
                        may_pass: is_about_work || kept.in_use.is_some(),
                        ..kept
                    })
                }
                Err(error) => Err(gone(format!(
                    "{} was not deleted: {why}. Paneflow could not put it back: {error}. All of it is in {}",
                    shown.display(),
                    left_in(set_aside.checkout_path()).display()
                ))),
            }
        }
        Err(Kept::InPart(error)) => {
            let place = left_in(set_aside.path());
            let is_looked_at = set_aside_parents(repo_root)
                .iter()
                .any(|parent| same_directory(parent, set_aside.was_in()));
            let next = if is_about_unsaved_work(&error) || !is_looked_at {
                "Save what you need from it, then delete it"
            } else {
                "Paneflow tries again later"
            };
            Err(gone(format!(
                "{} is removed, but Paneflow could not delete all of it: {error}. What is left is in {}. {next}",
                shown.display(),
                place.display()
            )))
        }
    }
}

fn set_aside_parents(repo_root: &Path) -> [PathBuf; 2] {
    [
        worktrees_parent(repo_root),
        legacy_worktrees_parent(repo_root),
    ]
}

pub(crate) fn finish_earlier_removals(repo_root: &Path) -> Vec<String> {
    match work_tree::hold_git_directory(repo_root) {
        Ok(hold) => finish_removals(&hold),
        Err(error) => {
            log::warn!("git: the removed worktrees were not looked at: {error}");
            Vec::new()
        }
    }
}

fn finish_removals(hold: &WorkTreeHold) -> Vec<String> {
    let repo_root = hold.repository();
    let real = |parents: &[PathBuf]| -> BTreeSet<PathBuf> {
        parents
            .iter()
            .filter_map(|parent| pointers::canonical(parent).ok())
            .collect()
    };
    let managed = real(&set_aside_parents(repo_root));
    let mut parents = managed.clone();
    if !hold.is_restricted() {
        parents.extend(real(&parents_of_missing_worktrees(hold)));
    }
    let mut kept = Vec::new();
    for real in parents {
        let left = match SetAside::left_in(&real) {
            Ok(left) => left,
            Err(error) => {
                log::warn!("git: the removed worktrees were not looked at: {error}");
                continue;
            }
        };
        let found_some = left.cleared_some || !left.set_aside.is_empty();
        for set_aside in left.set_aside {
            match finish_removal(hold, &set_aside) {
                Ok(None) => {}
                Ok(Some(told)) => {
                    log::warn!("git: {told}");
                    kept.push(told);
                }
                Err(error) => log::warn!("git: a removed worktree is not deleted yet: {error}"),
            }
        }
        if found_some && managed.contains(&real) && folder_is_empty(&real) {
            let _ = std::fs::remove_dir(&real);
        }
    }
    kept
}

fn parents_of_missing_worktrees(hold: &WorkTreeHold) -> Vec<PathBuf> {
    let entries = registry_of(hold.repository())
        .and_then(|registry| pointers::folder_entries(&registry))
        .unwrap_or_default();
    entries
        .iter()
        .filter_map(|git_dir| place_registered_in(git_dir).ok()?)
        .filter(|place| !pointers::may_exist(place))
        .filter_map(|place| place.parent().map(Path::to_path_buf))
        .collect()
}

fn place_registered_in(git_dir: &Path) -> Result<Option<PathBuf>, String> {
    let file = git_dir.join("gitdir");
    let Some(contents) = pointers::read(&file)? else {
        return Ok(None);
    };
    let pointer = place_named_in(&file, git_dir, without_line_end(&contents))?;
    Ok(pointer.parent().map(Path::to_path_buf))
}

fn finish_removal(hold: &WorkTreeHold, set_aside: &SetAside) -> Result<Option<String>, String> {
    let shown = |error: std::io::Error| error.to_string();
    let record = set_aside.git_directory_to_delete().map_err(shown)?;
    let registered = match &record {
        Some(record) => registered_as(hold, record)?,
        None => None,
    };
    let place = match &registered {
        Some(git_dir) => place_registered_in(git_dir)?,
        None => None,
    };
    let place_is_taken = place.as_deref().is_some_and(pointers::may_exist);
    let git_dir = registered
        .as_deref()
        .zip(record)
        .map(|(git_dir, record)| GitDirectory::at(git_dir, record))
        .transpose()
        .map_err(shown)?;
    let uses = uses_of(set_aside, registered.as_deref(), place.as_deref())?;
    if let (Some(at), Some(git_dir)) = (&registered, &git_dir)
        && pointers::is_there(&at.join("HEAD"))?
        && let Some(used) = uses.to_register(set_aside, at, place.as_deref())
    {
        register(git_dir, &used)?;
    }
    let left_in = crate::repo::strip_verbatim_prefix(set_aside.checkout_path());
    if let Some(reached) = uses.reached_by {
        return Ok(Some(told_in_use(&left_in, reached)));
    }
    let in_use_at = uses.copy;
    let files = set_aside.saved_files().map_err(shown)?;
    let deleted = match &git_dir {
        Some(_) if in_use_at.is_some() => set_aside.delete_what_is_saved(None, &files),
        Some(git_dir) if place_is_taken => git_dir
            .refuse_unsaved_files(&files)
            .map_err(Kept::Whole)
            .and_then(|()| set_aside.delete_what_is_saved(None, &files)),
        git_dir => set_aside.delete_what_is_saved(git_dir.as_ref(), &files),
    };
    let why = match deleted {
        Ok(()) => return Ok(None),
        Err(Kept::Whole(why) | Kept::InPart(why)) if !is_about_unsaved_work(&why) => {
            return Err(shown(why));
        }
        Err(Kept::Whole(why) | Kept::InPart(why)) => why,
    };
    let answers = match &registered {
        Some(git_dir) => pointers::is_there(&git_dir.join("HEAD"))?,
        None => false,
    };
    if let Some(used) = in_use_at {
        let used = crate::repo::strip_verbatim_prefix(used);
        return Ok(Some(format!(
            "the worktree {} is in use, but the folder its interrupted removal left in {} was not deleted, because {why}. Save what you need from that folder, then delete it",
            used.display(),
            left_in.display()
        )));
    }
    if !answers && let Some(git_dir) = git_dir.as_ref().filter(|_| !place_is_taken) {
        git_dir.delete_if_saved(&files).map_err(shown)?;
    }
    if answers {
        let own_place = place.filter(|place| {
            let parent = place.parent();
            !place_is_taken
                && parent.is_some_and(|parent| same_directory(parent, set_aside.was_in()))
        });
        let put_back = own_place
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| (name, set_aside.put_back(name)));
        match put_back {
            Some((name, Ok(()))) => {
                let place = crate::repo::strip_verbatim_prefix(set_aside.was_in().join(name));
                return Ok(Some(format!(
                    "the worktree {} is back in its place: its removal was interrupted, and {why}. If you use a copy of it elsewhere, run 'git worktree repair <path>' with the path of the copy before you delete this one",
                    place.display()
                )));
            }
            Some((name, Err(error))) => log::warn!(
                "git: {} could not be put back in its place: {error}",
                name.display()
            ),
            None => {
                if let Some(Err(error)) = git_dir.map(|git_dir| register(&git_dir, &left_in)) {
                    log::warn!("git: {} is not registered: {error}", left_in.display());
                }
            }
        }
        return Ok(Some(format!(
            "a worktree whose removal was interrupted is still in {}, because {why}. Save what you need from it, then delete it. If you use a copy of it elsewhere, run 'git worktree repair <path>' with the path of the copy first",
            left_in.display()
        )));
    }
    Ok(Some(format!(
        "a worktree whose removal was interrupted is still in {}, because {why}. Save what you need from it, then delete it",
        left_in.display()
    )))
}

fn register(git_dir: &GitDirectory, worktree: &Path) -> Result<(), String> {
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeAWorktreeIsRegistered);
    git_dir
        .register_at(&crate::repo::strip_verbatim_prefix(worktree.to_path_buf()))
        .map_err(|error| error.to_string())
}

enum Reached {
    WhereItIs,
    Through(PathBuf),
}

struct Uses {
    reached_by: Option<Reached>,
    copy: Option<PathBuf>,
}

impl Uses {
    fn to_register(
        &self,
        set_aside: &SetAside,
        git_dir: &Path,
        registered_at: Option<&Path>,
    ) -> Option<PathBuf> {
        let is_used = |place: &Path| names_the_git_dir(place, git_dir);
        if let Some(copy) = &self.copy {
            let stays = registered_at.is_some_and(|place| {
                same_directory(place, copy) || (is_used(place) && !is_where_it_is(set_aside, place))
            });
            return (!stays).then(|| copy.clone());
        }
        let reached = self.reached_by.as_ref()?;
        if registered_at.is_some_and(is_used) {
            return None;
        }
        let through = match reached {
            Reached::Through(link) => Some(link).filter(|link| is_used(link)),
            Reached::WhereItIs => None,
        };
        Some(
            through
                .cloned()
                .unwrap_or_else(|| set_aside.checkout_path()),
        )
    }
}

fn told_in_use(left_in: &Path, reached: Reached) -> String {
    let left_in = left_in.display();
    match reached {
        Reached::WhereItIs => format!(
            "a worktree whose removal was interrupted is registered in {left_in}, so it was not deleted. To keep it, run 'git worktree move {left_in} <path>'. Otherwise save what you need from it, then delete it. If you use a copy of it elsewhere, run 'git worktree repair <path>' with the path of the copy first"
        ),
        Reached::Through(link) => format!(
            "a worktree whose removal was interrupted is in {left_in} and still in use through {}, so it was not deleted. Paneflow looks at it again once that link is gone",
            crate::repo::strip_verbatim_prefix(link.components().collect()).display()
        ),
    }
}

fn names_the_git_dir(folder: &Path, git_dir: &Path) -> bool {
    worktree_git_dir(folder).is_some_and(|named| same_directory(&named, git_dir))
}

fn is_where_it_is(set_aside: &SetAside, place: &Path) -> bool {
    let itself = set_aside.checkout_path();
    place.file_name() == itself.file_name()
        && place
            .parent()
            .is_some_and(|parent| same_directory(parent, &set_aside.path()))
}

fn uses_of(
    set_aside: &SetAside,
    git_dir: Option<&Path>,
    registered_at: Option<&Path>,
) -> Result<Uses, String> {
    let link_in = |place: &Path| {
        [place.to_path_buf(), place.join(".git")]
            .into_iter()
            .find(|path| set_aside.is_reached_by(path))
    };
    let mut link = None;
    let mut copy = None;
    if let Some(place) = registered_at.filter(|place| !is_where_it_is(set_aside, place)) {
        let pointer = place.join(".git");
        link = link_in(place);
        if link.is_none()
            && let Some(git_dir) = git_dir
            && pointers::is_there(&pointer)?
            && !pointers::is_dir(&pointer)
            && worktree_git_dir(place).is_none_or(|named| same_directory(&named, git_dir))
        {
            copy = Some(place.to_path_buf());
        }
    }
    let private = set_aside.path();
    for place in pointers::folder_entries(set_aside.was_in())? {
        if place.file_name() == private.file_name() {
            continue;
        }
        if let Some(found) = link_in(&place) {
            link.get_or_insert(found);
        } else if copy.is_none()
            && git_dir.is_some_and(|git_dir| names_the_git_dir(&place, git_dir))
        {
            copy = Some(place);
        }
    }
    let is_registered_here = registered_at.is_some_and(|place| is_where_it_is(set_aside, place));
    let reached_by = link
        .map(Reached::Through)
        .or(is_registered_here.then_some(Reached::WhereItIs));
    Ok(Uses { reached_by, copy })
}

fn has_lost_its_head(hold: &WorkTreeHold, place: &Path) -> bool {
    let entries = registry_of(hold.repository())
        .and_then(|registry| pointers::folder_entries(&registry))
        .unwrap_or_default();
    let is_registered_at_the_place = |git_dir: &PathBuf| {
        let parent = place.parent();
        place_registered_in(git_dir).is_ok_and(|registered| {
            registered.is_some_and(|registered| {
                registered.file_name() == place.file_name()
                    && registered
                        .parent()
                        .zip(parent)
                        .is_some_and(|(one, other)| same_directory(one, other))
            })
        })
    };
    entries
        .into_iter()
        .filter(is_registered_at_the_place)
        .any(|git_dir| pointers::is_there(&git_dir.join("HEAD")) == Ok(false))
}

fn registered_as(hold: &WorkTreeHold, record: &FolderIdentity) -> Result<Option<PathBuf>, String> {
    let registry = match hold.git_directory() {
        Some(located) if hold.is_restricted() => located.common_dir.join("worktrees"),
        _ => registry_of(hold.repository())?,
    };
    if !pointers::is_there(&registry)? {
        return Ok(None);
    }
    let registry =
        pointers::canonical(&registry).map_err(|error| pointers::cannot_read(&registry, &error))?;
    let is_the_one = |git_dir: &PathBuf| {
        pointers::look(git_dir, FolderIdentity::of).is_ok_and(|found| found == *record)
    };
    Ok(pointers::folder_entries(&registry)?
        .into_iter()
        .find(is_the_one))
}

fn own_a_new_checkout(hold: &WorkTreeHold, repo_root: &Path, label: &str) -> Result<(), String> {
    let (held_repo, held_path) = (hold.repository(), hold.work_tree());
    name_its_git_directory(hold)?;
    keep_sparse_checkout(hold, held_repo, held_path);
    write_owner_marker(held_path, repo_root, label)
}

fn name_its_git_directory(hold: &WorkTreeHold) -> Result<(), String> {
    if !hold.is_restricted() {
        return Ok(());
    }
    let worktree_path = hold.work_tree();
    let pointer = worktree_path.join(".git");
    let named = worktree_git_dir(worktree_path)
        .ok_or_else(|| format!("{} names no git directory", pointer.display()))?;
    if pointers::is_there(&named)? {
        return Ok(());
    }
    let registered = hold.named_worktree(named.file_name().unwrap_or_default())?;
    if !is_the_git_dir_of(&registered, worktree_path) {
        return Err(format!(
            "{} is not the git directory of {}",
            registered.display(),
            worktree_path.display()
        ));
    }
    let named = printed(&crate::repo::canonicalize_or(&registered));
    std::fs::remove_file(&pointer)
        .and_then(|()| {
            let contents = [b"gitdir: ", named.as_slice(), b"\n"].concat();
            let mut file = std::fs::File::create_new(&pointer)?;
            std::io::Write::write_all(&mut file, &contents)
        })
        .map_err(|error| format!("cannot write {}: {error}", pointer.display()))
}

fn keep_sparse_checkout(hold: &WorkTreeHold, repo_root: &Path, worktree_path: &Path) {
    if !hold.is_restricted() {
        return;
    }
    if let Err(error) = registered_git_dir(repo_root, worktree_path)
        .and_then(|git_dir| give_the_sparse_checkout_of(repo_root, &git_dir))
    {
        log::warn!(
            "git: {} does not keep the sparse checkout of {}: {error}",
            worktree_path.display(),
            repo_root.display()
        );
    }
}

fn remove_empty_repo_dir(repo_root: &Path, worktree_path: &Path) {
    let Some(parent) = worktree_path.parent() else {
        return;
    };
    let managed =
        parent == worktrees_parent(repo_root) || parent == legacy_worktrees_parent(repo_root);
    if managed && folder_is_empty(parent) {
        let _ = std::fs::remove_dir(parent);
    }
}

fn folder_is_empty(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none())
}

pub fn trim_to_limit(
    candidates: Vec<ManagedWorktree>,
    keep: usize,
    bound: &HashSet<PathBuf>,
) -> (Vec<PathBuf>, Vec<String>) {
    let mut aged: Vec<(SystemTime, ManagedWorktree)> = candidates
        .into_iter()
        .filter(|wt| wt.teardown == TeardownPolicy::Auto && pointers::may_exist(&wt.path))
        .map(|wt| (created_at(&wt.path).unwrap_or(SystemTime::UNIX_EPOCH), wt))
        .collect();
    if aged.len() <= keep {
        return (Vec::new(), Vec::new());
    }
    aged.sort_by_key(|(age, _)| *age);
    let mut excess = aged.len() - keep;
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for (_, wt) in aged {
        if excess == 0 {
            break;
        }
        if bound.contains(&wt.path) {
            continue;
        }
        match snapshot_and_remove_known(&wt.repo_root, &wt.path, None) {
            Ok(snapshot) => {
                log::info!(
                    "worktree trimmed past keep limit: {}{}",
                    wt.path.display(),
                    snapshot
                        .map(|s| format!(" (snapshot {})", s.reference))
                        .unwrap_or_default()
                );
                removed.push(wt.path);
                excess -= 1;
            }
            Err(left) if left.is_gone => {
                log::warn!("{}", left.why);
                kept.push(left.why);
                removed.push(wt.path);
                excess -= 1;
            }
            Err(e) => kept.push(kept_worktree_message(&wt.path, &e.why)),
        }
    }
    (removed, kept)
}

fn kept_worktree_message(path: &Path, error: &str) -> String {
    log::warn!("worktree kept ({}): {error}", path.display());
    format!("{} was kept: {error}", path.display())
}

pub(crate) fn run_git(repo: &Path, args: &[&str], deadline: Duration) -> Result<String, String> {
    git_in(GitProfile::UserAction, repo, args, deadline)
}

fn run_deep_git(repo: &Path, args: &[&str], deadline: Duration) -> Result<String, String> {
    let deep = [&["-c", REACH_DEEP_FOLDERS], args].concat();
    let mut command = git(GitProfile::UserAction, &deep);
    command.current_dir(repo);
    answer(command, args, deadline)
}

pub(crate) fn probe_git(repo: &Path, args: &[&str], deadline: Duration) -> Result<String, String> {
    git_in(GitProfile::Probe, repo, args, deadline)
}

fn git_in(
    profile: GitProfile,
    repo: &Path,
    args: &[&str],
    deadline: Duration,
) -> Result<String, String> {
    let mut cmd = git(profile, args);
    cmd.current_dir(repo);
    answer(cmd, args, deadline)
}

fn what_git_was_asked(args: &[&str]) -> String {
    const WITH_AN_ACTION: [&str; 3] = ["sparse-checkout", "stash", "worktree"];
    let mut words = args
        .iter()
        .skip_while(|arg| arg.starts_with('-') || arg.contains('='));
    let subcommand = words.next().copied().unwrap_or_default();
    let action = words
        .next()
        .filter(|_| WITH_AN_ACTION.contains(&subcommand));
    ["git", subcommand]
        .into_iter()
        .chain(action.copied())
        .collect::<Vec<_>>()
        .join(" ")
}

fn what_git_accepts(repo: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let mut command = git(GitProfile::Probe, args);
    command.current_dir(repo);
    let what = what_git_was_asked(args);
    let out =
        crate::command::run(command, GIT_DEADLINE, STDOUT_CAP).map_err(|error| error.of(&what))?;
    if out.status.code().is_none() {
        succeeded(&out, &what)?;
    }
    let accepted = out.status.success();
    Ok(accepted.then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

fn found(command: std::process::Command, args: &[&str]) -> Result<Option<String>, String> {
    let what = what_git_was_asked(args);
    let out =
        crate::command::run(command, GIT_DEADLINE, STDOUT_CAP).map_err(|error| error.of(&what))?;
    if says_no(&out) {
        return Ok(None);
    }
    succeeded(&out, &what)?;
    Ok(Some(
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
    ))
}

pub(crate) fn says_no(quiet: &paneflow_process::BoundedOutput) -> bool {
    const FATAL: i32 = 128;
    match quiet.status.code() {
        Some(1) => true,
        Some(FATAL) => quiet.stderr.is_empty(),
        _ => false,
    }
}

fn reference_at(repo: &Path, reference: &str) -> Result<Option<String>, String> {
    let args = ["rev-parse", "--verify", "--quiet", reference];
    let mut command = git(GitProfile::Probe, args);
    command.current_dir(repo);
    found(command, &args)
}

pub(crate) fn answer(
    command: std::process::Command,
    args: &[&str],
    deadline: Duration,
) -> Result<String, String> {
    let what = what_git_was_asked(args);
    let asked_in = command.get_current_dir().map(Path::to_path_buf);
    let out =
        crate::command::run(command, deadline, STDOUT_CAP).map_err(|error| error.of(&what))?;
    if !out.status.success() {
        return Err(format!(
            "{what} failed: {}",
            crate::command::why_git_failed(&out.stderr, asked_in.as_deref())
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn list_worktrees(repo_root: &Path) -> Result<Vec<WorktreeEntry>, String> {
    let stdout = probe_git(
        repo_root,
        &["worktree", "list", "--porcelain"],
        GIT_DEADLINE,
    )?;
    Ok(parse_worktree_porcelain(&stdout)
        .into_iter()
        .map(|entry| WorktreeEntry {
            path: in_paneflow_path_form(repo_root, entry.path),
            branch: entry.branch,
        })
        .collect())
}

pub fn parse_worktree_porcelain(stdout: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    for line in stdout.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if let Some(p) = path.take() {
                entries.push(WorktreeEntry {
                    path: p,
                    branch: branch.take(),
                });
            }
            branch = None;
            continue;
        }
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if let Some(b) = line.strip_prefix("branch ") {
            branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        }
    }
    entries
}

pub fn branch_exists(repo_root: &Path, branch: &str) -> Result<bool, String> {
    Ok(reference_at(repo_root, &format!("refs/heads/{branch}"))?.is_some())
}

pub fn list_branches(repo_root: &Path) -> Result<Vec<String>, String> {
    let stdout = probe_git(
        repo_root,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)",
            "--sort=-committerdate",
            "refs/heads",
        ],
        GIT_DEADLINE,
    )?;
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchCheckout {
    Existing(PathBuf),
    Create(PathBuf),
}

pub fn plan_branch_checkout(
    entries: &[WorktreeEntry],
    repo_root: &Path,
    branch: &str,
) -> Result<BranchCheckout, String> {
    if let Some(entry) = entries
        .iter()
        .find(|entry| entry.branch.as_deref() == Some(branch))
    {
        return Ok(BranchCheckout::Existing(entry.path.clone()));
    }
    let legacy = worktree_dir(repo_root, branch);
    let path = if entries.iter().any(|entry| entry.path == legacy) {
        worktree_dir_hashed(repo_root, branch)
    } else {
        legacy
    };
    if let Some(entry) = entries.iter().find(|entry| entry.path == path) {
        return Err(format!(
            "{} exists but holds another branch ({})",
            path.display(),
            entry.branch.as_deref().unwrap_or("detached")
        ));
    }
    Ok(BranchCheckout::Create(path))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCheckout {
    pub path: PathBuf,
    pub created: bool,
    pub include_failures: Vec<String>,
}

pub fn prepare_branch_checkout(repo_root: &Path, branch: &str) -> Result<PreparedCheckout, String> {
    let kept = finish_earlier_removals(repo_root);
    let entries = list_worktrees(repo_root)?;
    match plan_branch_checkout(&entries, repo_root, branch)? {
        BranchCheckout::Existing(path) => {
            let is_the_main_one = entries.first().is_some_and(|main| main.path == path);
            if !is_the_main_one {
                registered_git_dir(repo_root, &path).map_err(|error| {
                    format!(
                        "{} cannot be opened: {error}. {HOW_TO_CLEAR_IT}",
                        path.display()
                    )
                })?;
            }
            Ok(PreparedCheckout {
                path,
                created: false,
                include_failures: kept,
            })
        }
        BranchCheckout::Create(path) => {
            pointers::refuse_what_exists(&path, NOT_A_REGISTERED_WORKTREE)?;
            let hold = work_tree::hold_for_a_new_worktree(repo_root, &path)?;
            add_held_worktree(&hold, repo_root, branch, false, None)?;
            let include_failures = [kept, copy_included_files(&hold).failures].concat();
            Ok(PreparedCheckout {
                path,
                created: true,
                include_failures,
            })
        }
    }
}

pub fn validate_branch_name(repo_root: &Path, branch: &str) -> Result<(), String> {
    if branch.is_empty() {
        return Err("Branch name is empty".to_string());
    }
    what_git_accepts(repo_root, &["check-ref-format", "--branch", branch])?
        .map(|_| ())
        .ok_or_else(|| format!("'{branch}' is not a valid branch name"))
}

pub fn validate_new_branch_name(repo_root: &Path, branch: &str) -> Result<(), String> {
    validate_branch_name(repo_root, branch)?;
    if branch_exists(repo_root, branch)? {
        return Err(format!("branch '{branch}' already exists"));
    }
    Ok(())
}

pub fn create_branch_checkout(
    repo_root: &Path,
    branch: &str,
    base: Option<&str>,
) -> Result<PreparedCheckout, String> {
    validate_branch_name(repo_root, branch)?;
    if branch_exists(repo_root, branch)? {
        return prepare_branch_checkout(repo_root, branch);
    }
    let kept = finish_earlier_removals(repo_root);
    let entries = list_worktrees(repo_root)?;
    let path = match plan_branch_checkout(&entries, repo_root, branch)? {
        BranchCheckout::Existing(path) | BranchCheckout::Create(path) => path,
    };
    pointers::refuse_what_exists(&path, NOT_A_REGISTERED_WORKTREE)?;
    let hold = work_tree::hold_for_a_new_worktree(repo_root, &path)?;
    add_held_worktree(&hold, repo_root, branch, true, base)?;
    let include_failures = [kept, copy_included_files(&hold).failures].concat();
    Ok(PreparedCheckout {
        path,
        created: true,
        include_failures,
    })
}

pub fn resolve_base_commit(repo_root: &Path, base: Option<&str>) -> Result<String, String> {
    let base = base
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("HEAD");
    if base.starts_with('-') {
        return Err(format!("'{base}' is not a valid base"));
    }
    commit_named(repo_root, base)?.ok_or_else(|| format!("'{base}' does not name a commit"))
}

fn commit_named(repo: &Path, name: &str) -> Result<Option<String>, String> {
    what_git_accepts(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )
}

pub fn detached_checkout_label(base: Option<&str>, sha: &str) -> String {
    let base = base
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("HEAD");
    let short: String = sha.chars().take(7).collect();
    format!("{}-{short}", branch_slug_or_default(base))
}

pub fn create_detached_checkout(
    repo_root: &Path,
    base: Option<&str>,
) -> Result<PreparedCheckout, String> {
    let sha = resolve_base_commit(repo_root, base)?;
    let label = detached_checkout_label(base, &sha);
    let kept = finish_earlier_removals(repo_root);
    let entries = list_worktrees(repo_root)?;
    let path = match plan_branch_checkout(&entries, repo_root, &label)? {
        BranchCheckout::Existing(path) | BranchCheckout::Create(path) => path,
    };
    pointers::refuse_what_exists(
        &path,
        "exists; remove it first or start from another commit",
    )?;
    let hold = work_tree::hold_for_a_new_worktree(repo_root, &path)?;
    add_detached_worktree(&hold, repo_root, &sha, &label)?;
    let include_failures = [kept, copy_included_files(&hold).failures].concat();
    Ok(PreparedCheckout {
        path,
        created: true,
        include_failures,
    })
}

fn add_detached_worktree(
    hold: &WorkTreeHold,
    repo_root: &Path,
    sha: &str,
    label: &str,
) -> Result<(), String> {
    if hold.is_beside_a_pane() {
        let owner = owner_marker(repo_root, label);
        return crate::beside::add(hold, &CheckedOut::Detached(sha), &owner).map(drop);
    }
    let (held_repo, held_path) = (hold.repository(), hold.work_tree());
    refuse_files_of_withheld_filters(held_repo, FilteredFiles::WrittenByANewCheckoutOf(sha))?;
    if let Some(parent) = held_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let path_s = held_path.to_string_lossy();
    run_git(
        held_repo,
        &["worktree", "add", "--detach", &path_s, sha],
        ADD_DEADLINE,
    )
    .map_err(|error| said_when_made(held_path, error))?;
    if let Err(e) = own_a_new_checkout(hold, repo_root, label) {
        let _ = files_to_delete(hold, held_repo).and_then(|files| {
            remove_held_checkout(hold, held_repo, held_path, Removal::OnlyIfClean, &files)
        });
        return Err(e);
    }
    Ok(())
}

pub fn switch_checkout(repo_root: &Path, branch: &str, base: Option<&str>) -> Result<(), String> {
    let branch = branch.trim();
    if branch.is_empty() {
        let commit = resolve_base_commit(repo_root, base)?;
        return switch(repo_root, &commit, &["--detach", &commit]);
    }
    validate_branch_name(repo_root, branch)?;
    if branch_exists(repo_root, branch)? {
        return switch(repo_root, branch, &[branch]);
    }
    let commit = resolve_base_commit(repo_root, base)?;
    switch(repo_root, &commit, &["-c", branch, &commit])
}

fn hold_for_a_switch(checkout: &Path, target: &str) -> Result<[WorkTreeHold; 2], String> {
    let named = work_tree::hold(checkout, checkout)?;
    let root = crate::repo::canonicalize_or(named.work_tree())
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .map_or_else(|| named.work_tree().to_path_buf(), Path::to_path_buf);
    let hold = work_tree::hold(named.work_tree(), &root)?;
    hold.refuse_links_in_the_way_of(named.work_tree(), target)?;
    Ok([named, hold])
}

fn switch(checkout: &Path, target: &str, args: &[&str]) -> Result<(), String> {
    refuse_files_of_withheld_filters(checkout, FilteredFiles::WrittenBySwitchingTo(target))?;
    let holds = hold_for_a_switch(checkout, target)?;
    let args = [&["switch", "--quiet"], args].concat();
    let checkout = holds[0].work_tree();
    let before = checked_out_in(checkout);
    let switched = run_git(checkout, &args, ADD_DEADLINE);
    switched.map(|_| ()).map_err(|error| {
        let told = said_when_switched(checkout, before);
        told.map_or_else(|| error.clone(), |told| format!("{error}. {told}"))
    })
}

pub fn switch_branch(
    checkout: &Path,
    branch: &str,
    deadline: Duration,
    output_cap: u64,
) -> Result<paneflow_process::BoundedOutput, String> {
    refuse_files_of_withheld_filters(checkout, FilteredFiles::WrittenBySwitchingTo(branch))?;
    let holds = hold_for_a_switch(checkout, branch)?;
    let mut command = git(GitProfile::UserAction, ["switch", "--quiet", "--", branch]);
    let checkout = holds[0].work_tree();
    command.current_dir(checkout);
    let before = checked_out_in(checkout);
    let mut output =
        crate::command::run(command, deadline, output_cap).map_err(|error| error.to_string())?;
    if !output.status.success()
        && let Some(told) = said_when_switched(checkout, before)
    {
        let ended = output.stderr.trim_ascii_end().len();
        output.stderr.truncate(ended);
        output
            .stderr
            .extend_from_slice(format!(". {told}\n").as_bytes());
    }
    Ok(output)
}

pub fn create_branch_here(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
) -> Result<(), String> {
    validate_new_branch_name(repo_root, branch)?;
    let holds = hold_for_a_switch(worktree_path, "HEAD")?;
    let args = ["switch", "--quiet", "-c", branch];
    let checkout = holds[0].work_tree();
    let before = checked_out_in(checkout);
    let switched = run_git(checkout, &args, ADD_DEADLINE);
    switched.map(|_| ()).map_err(|error| {
        let told = said_when_switched(checkout, before);
        told.map_or_else(|| error.clone(), |told| format!("{error}. {told}"))
    })
}

fn said_when_made(worktree: &Path, error: String) -> String {
    if !worktree.join(".git").is_file() {
        return error;
    }
    format!(
        "{error}. The worktree itself is made, and stays at {}. Only what runs after it failed",
        worktree.display()
    )
}

fn checked_out_in(checkout: &Path) -> Option<String> {
    let git_dir = repo_git_dir(checkout)?;
    pointers::read(&git_dir.join("HEAD")).ok()?
}

fn said_when_switched(checkout: &Path, before: Option<String>) -> Option<String> {
    let now = checked_out_in(checkout).filter(|now| before.is_some_and(|before| before != *now))?;
    let now = now.trim();
    let now = now.strip_prefix("ref: refs/heads/").unwrap_or(now);
    Some(format!(
        "The switch itself is done: the folder is now on {now}. Only what runs after it failed"
    ))
}

pub fn add_worktree(
    repo_root: &Path,
    path: &Path,
    branch: &str,
    create_branch: bool,
    base: Option<&str>,
) -> Result<(), String> {
    finish_earlier_removals(repo_root);
    let hold = work_tree::hold_for_a_new_worktree(repo_root, path)?;
    add_held_worktree(&hold, repo_root, branch, create_branch, base).map(drop)
}

pub(crate) fn add_held_worktree(
    hold: &WorkTreeHold,
    repo_root: &Path,
    branch: &str,
    create_branch: bool,
    base: Option<&str>,
) -> Result<Option<String>, String> {
    let base = base.map(str::trim).filter(|b| !b.is_empty());
    if hold.is_beside_a_pane() {
        let checked_out = if create_branch {
            CheckedOut::NewBranch { name: branch, base }
        } else {
            CheckedOut::Branch(branch)
        };
        return crate::beside::add(hold, &checked_out, &owner_marker(repo_root, branch)).map(Some);
    }
    let checked_out = if create_branch {
        base.unwrap_or("HEAD")
    } else {
        branch
    };
    let (held_repo, held_path) = (hold.repository(), hold.work_tree());
    refuse_files_of_withheld_filters(
        held_repo,
        FilteredFiles::WrittenByANewCheckoutOf(checked_out),
    )?;
    if let Some(parent) = held_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let path_s = held_path.to_string_lossy();
    let mut args: Vec<&str> = vec!["worktree", "add", &path_s];
    if create_branch {
        args.push("-b");
    }
    args.push(branch);
    if create_branch && let Some(base) = base {
        args.push(base);
    }
    run_git(held_repo, &args, ADD_DEADLINE).map_err(|error| said_when_made(held_path, error))?;
    if let Err(e) = own_a_new_checkout(hold, repo_root, branch) {
        let _ = files_to_delete(hold, held_repo).and_then(|files| {
            remove_held_checkout(hold, held_repo, held_path, Removal::OnlyIfClean, &files)
        });
        return Err(e);
    }
    let commit = || resolve_base_commit(held_repo, Some(&format!("refs/heads/{branch}"))).ok();
    Ok(create_branch.then(commit).flatten())
}

pub fn is_clean(worktree_path: &Path) -> Result<bool, String> {
    is_clean_with_cap(worktree_path, STDOUT_CAP)
}

pub(crate) fn is_clean_with_cap(worktree_path: &Path, output_cap: u64) -> Result<bool, String> {
    let options = crate::status::StatusOptions {
        untracked: crate::status::UntrackedFiles::All,
        ignore_submodules: Some(crate::submodules::IgnoreSubmodules::None),
        scope: crate::status::StatusScope::Repository,
        output_cap,
    };
    crate::status::status(
        worktree_path,
        &options,
        std::time::Instant::now() + ADD_DEADLINE,
    )
    .and_then(|status| match status.unread {
        Some(unread) => Err(format!("Git could not read everything: {unread}")),
        None => Ok(!status.truncated && status.entries.is_empty()),
    })
    .map_err(|reason| {
        format!(
            "git status could not check {} for uncommitted work: {reason}",
            worktree_path.display()
        )
    })
}

pub fn remove_worktree(repo_root: &Path, path: &Path) -> Result<(), String> {
    let hold = work_tree::hold(repo_root, path)?;
    let files = files_to_delete(&hold, hold.repository())?;
    let left_out = links_out_of(&hold)?;
    refuse_a_removal_that_loses_work(&hold, &left_out)?;
    if !holds_nothing_to_save(hold.repository(), hold.work_tree(), &left_out)? {
        let checkout = Checkout {
            path: hold.work_tree(),
            git_dir: registered_git_dir(hold.repository(), hold.work_tree())?,
        };
        checkout.head_to_save()?;
        return Err(format!(
            "{} contains work that only a snapshot would keep",
            path.display()
        ));
    }
    remove_held_checkout(
        &hold,
        hold.repository(),
        hold.work_tree(),
        Removal::OnlyIfClean,
        &files,
    )?;
    remove_empty_repo_dir(repo_root, path);
    Ok(())
}

const PRUNE_EXPIRY: &str = "90.days.ago";

pub fn prune(repo_root: &Path) -> Result<Vec<String>, String> {
    let hold = work_tree::hold_git_directory(repo_root)?;
    let kept = finish_removals(&hold);
    run_git(
        hold.repository(),
        &["worktree", "prune", "--expire", PRUNE_EXPIRY],
        GIT_DEADLINE,
    )
    .map(|_| kept)
}

pub(crate) const INCLUDE_FILE: &str = ".worktreeinclude";

const INCLUDE_CAP: u64 = 16 * 1024 * 1024;
const DEFAULT_INCLUDES: &[&str] = &["AGENTS.override.md"];

pub fn parse_worktree_include(contents: &str) -> Vec<String> {
    contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.trim_start_matches("./").to_string())
        .filter(|line| {
            let path = Path::new(line);
            !path.is_absolute()
                && !path.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
        })
        .collect()
}

fn default_include_entries(src_root: &Path) -> Vec<String> {
    let files = std::fs::read_dir(src_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned());
    included_by_default(files)
}

pub(crate) fn included_by_default(files: impl Iterator<Item = String>) -> Vec<String> {
    files
        .filter(|name| name.starts_with(".env"))
        .chain(DEFAULT_INCLUDES.iter().map(|name| (*name).to_string()))
        .collect()
}

pub(crate) fn copy_included_files(hold: &WorkTreeHold) -> IncludeCopy {
    if hold.is_beside_a_pane() {
        crate::beside::copy_include_files(hold)
    } else {
        copy_include_files(hold.repository(), hold.work_tree())
    }
}

pub(crate) fn ensure_real_dirs(root: &Path, rel_dir: &Path) -> std::io::Result<()> {
    let mut dir = root.to_path_buf();
    for component in rel_dir.components() {
        dir.push(component);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} is not a real directory", dir.display()),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&dir)?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        copy_symlink(src, dst, &meta)
    } else if kind.is_dir() {
        std::fs::create_dir(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else if kind.is_file() {
        copy_regular_file(src, dst, &meta)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", src.display()),
        ))
    }
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dst: &Path, _meta: &std::fs::Metadata) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(src)?, dst)
}

#[cfg(windows)]
fn copy_symlink(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    let target = std::fs::read_link(src)?;
    if meta.file_type().is_symlink_dir() {
        std::os::windows::fs::symlink_dir(target, dst)
    } else {
        std::os::windows::fs::symlink_file(target, dst)
    }
}

fn copy_regular_file(src: &Path, dst: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut input = options.open(src)?;
    if !input.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is no longer a regular file", src.display()),
        ));
    }
    copy_into_new_file(&mut input, dst, meta.permissions())
}

pub(crate) fn copy_into_new_file(
    input: &mut impl std::io::Read,
    dst: &Path,
    permissions: std::fs::Permissions,
) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut output = options.open(dst)?;
    let written = std::io::copy(input, &mut output)
        .map(|_| drop(output))
        .and_then(|()| std::fs::set_permissions(dst, permissions));
    if written.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    written
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct IncludeCopy {
    pub copied: Vec<String>,
    pub failures: Vec<String>,
}

pub fn copy_include_files(src_root: &Path, dst_root: &Path) -> IncludeCopy {
    let listed = pointers::read_up_to(INCLUDE_CAP, &src_root.join(INCLUDE_FILE))
        .ok()
        .flatten()
        .map(|contents| parse_worktree_include(&contents));
    let mut entries = match listed {
        Some(listed) => listed,
        None => default_include_entries(src_root),
    };
    entries.sort();
    entries.dedup();
    let mut outcome = IncludeCopy::default();
    for rel in entries {
        let rel_path = Path::new(rel.trim_end_matches(['/', '\\']));
        let src = src_root.join(rel_path);
        let dst = dst_root.join(rel_path);
        if std::fs::symlink_metadata(&src).is_err() || std::fs::symlink_metadata(&dst).is_ok() {
            continue;
        }
        let copied = match rel_path.parent() {
            Some(parent) => ensure_real_dirs(dst_root, parent),
            None => Ok(()),
        }
        .and_then(|()| match src.parent() {
            Some(parent) => refuse_a_way_out(parent).map_err(std::io::Error::other),
            None => Ok(()),
        })
        .and_then(|()| copy_tree(&src, &dst));
        match copied {
            Ok(()) => outcome.copied.push(rel),
            Err(e) => {
                log::warn!("worktree include: cannot copy {}: {e}", src.display());
                outcome
                    .failures
                    .push(format!("could not copy {rel} into the worktree: {e}"));
            }
        }
    }
    outcome
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeUsers {
    pub checkouts: Vec<PathBuf>,
    pub sessions: Vec<PathBuf>,
}

pub fn names_of(worktree: &Path) -> Vec<PathBuf> {
    std::iter::once(worktree.to_path_buf())
        .chain(pointers::canonical(worktree).ok())
        .collect()
}

impl WorktreeUsers {
    fn holder(&self, worktree: &Path) -> Option<&'static str> {
        let names = names_of(worktree);
        let inside = |dir: &PathBuf| names.iter().any(|name| dir.starts_with(name));
        if self.checkouts.iter().any(inside) {
            return Some("a tab or a workspace that is still open uses it");
        }
        if self.sessions.iter().any(inside) {
            return Some("a live terminal session still runs inside it");
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsSeen {
    Listed(Vec<PathBuf>),
    NoHost,
    Failed(String),
}

pub type SessionListing<S> = Result<Option<Vec<(S, PathBuf)>>, String>;

pub const SESSION_END_POLLS: usize = 100;
pub const SESSION_END_PAUSE: Duration = Duration::from_millis(50);

pub fn after_sessions_end<S: PartialEq>(
    closed: &[S],
    mut list: impl FnMut() -> SessionListing<S>,
    mut pause: impl FnMut(),
    polls: usize,
) -> SessionsSeen {
    let mut left = polls.max(1);
    loop {
        let rows = match list() {
            Ok(Some(rows)) => rows,
            Ok(None) => return SessionsSeen::NoHost,
            Err(error) => return SessionsSeen::Failed(error),
        };
        left -= 1;
        let ending = rows.iter().any(|(session, _)| closed.contains(session));
        if !ending || left == 0 {
            return SessionsSeen::Listed(rows.into_iter().map(|(_, cwd)| cwd).collect());
        }
        pause();
    }
}

pub fn split_unused(
    worktrees: Vec<ManagedWorktree>,
    users: &WorktreeUsers,
) -> (Vec<ManagedWorktree>, Vec<ManagedWorktree>) {
    worktrees
        .into_iter()
        .partition(|wt| match users.holder(&wt.path) {
            Some(reason) => {
                log::info!("worktree kept ({}): {reason}", wt.path.display());
                false
            }
            None => true,
        })
}

#[derive(Debug, Default, PartialEq)]
pub struct Teardown {
    pub removed: Vec<PathBuf>,
    pub kept: Vec<ManagedWorktree>,
    pub messages: Vec<String>,
    pub in_use: Vec<paneflow_home::held::InUse>,
}

pub fn teardown_all(worktrees: Vec<ManagedWorktree>) -> Teardown {
    teardown_with(worktrees, |wt| {
        snapshot_and_remove_known(&wt.repo_root, &wt.path, None)
    })
}

pub fn teardown_known(worktree: ManagedWorktree, known: Option<FolderIdentity>) -> Teardown {
    teardown_with(vec![worktree], |wt| {
        let known = known.ok_or_else(|| "another folder took its place".to_string())?;
        snapshot_and_remove_known(&wt.repo_root, &wt.path, Some(&known))
    })
}

fn teardown_with(
    worktrees: Vec<ManagedWorktree>,
    remove: impl Fn(&ManagedWorktree) -> Result<Option<Snapshot>, NotRemoved>,
) -> Teardown {
    let mut outcome = Teardown::default();
    for wt in worktrees {
        if wt.teardown == TeardownPolicy::Keep {
            outcome.kept.push(wt);
            continue;
        }
        if !pointers::may_exist(&wt.path) {
            outcome
                .messages
                .extend(prune(&wt.repo_root).unwrap_or_default());
            outcome.removed.push(wt.path);
            continue;
        }
        match remove(&wt) {
            Ok(snapshot) => {
                log::info!(
                    "worktree removed: {}{}",
                    wt.path.display(),
                    snapshot
                        .map(|s| format!(" (snapshot {})", s.reference))
                        .unwrap_or_default()
                );
                outcome.removed.push(wt.path);
            }
            Err(left) if left.is_gone => {
                log::warn!("{}", left.why);
                outcome.messages.push(left.why);
                outcome.removed.push(wt.path);
            }
            Err(kept) => {
                outcome
                    .messages
                    .push(kept_worktree_message(&wt.path, &kept.why));
                outcome.in_use.extend(kept.in_use);
                outcome.kept.push(wt);
            }
        }
    }
    outcome
}

pub fn close_teardown(
    worktrees: Vec<ManagedWorktree>,
    auto_remove: bool,
    seen: SessionsSeen,
    checkouts: Vec<PathBuf>,
) -> Teardown {
    if !auto_remove {
        return Teardown {
            kept: worktrees,
            ..Teardown::default()
        };
    }
    let sessions = match seen {
        SessionsSeen::Listed(cwds) => cwds,
        SessionsSeen::NoHost => Vec::new(),
        SessionsSeen::Failed(error) => {
            log::warn!("worktree teardown skipped: live session probe failed: {error}");
            return Teardown {
                kept: worktrees,
                ..Teardown::default()
            };
        }
    };
    let users = WorktreeUsers {
        checkouts,
        sessions,
    };
    let (unused, in_use) = split_unused(worktrees, &users);
    let mut outcome = teardown_all(unused);
    outcome.kept.extend(in_use);
    outcome
}

pub(crate) const HOW_TO_CLEAR_IT: &str = "To clear it, save what you need from that folder and delete the folder. If 'git worktree list' still shows it, run 'git worktree unlock <path>' with that path if it is locked, then 'git worktree prune'";
pub(crate) const OWNER_MARKER_FILE: &str = "paneflow-owner";
pub(crate) const NOT_A_REGISTERED_WORKTREE: &str =
    "exists but is not a registered worktree; remove it first";
const LEGACY_OWNER_MARKER_FILE: &str = ".paneflow-worktree";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub path: PathBuf,
    pub repo_root: PathBuf,
    pub branch: String,
    pub teardown: &'static str,
}

pub fn worktree_git_dir(worktree_path: &Path) -> Option<PathBuf> {
    let named = named_in_the_git_file_of(worktree_path)?;
    place_named_in(&worktree_path.join(".git"), worktree_path, named).ok()
}

pub(crate) fn named_in_the_git_file_of(worktree_path: &Path) -> Option<String> {
    let contents = pointers::read(&worktree_path.join(".git")).ok()??;
    let named = contents.lines().next()?.strip_prefix("gitdir:")?.trim();
    (!named.is_empty()).then(|| named.to_string())
}

pub(crate) fn is_the_git_dir_of(git_dir: &Path, worktree_path: &Path) -> bool {
    let file = git_dir.join("gitdir");
    let Ok(Some(contents)) = pointers::read(&file) else {
        return false;
    };
    place_named_in(&file, git_dir, without_line_end(&contents)).is_ok_and(|pointer| {
        pointer
            .parent()
            .is_some_and(|named| same_directory(named, worktree_path))
    })
}

fn same_directory(left: &Path, right: &Path) -> bool {
    match (pointers::canonical(left), pointers::canonical(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn registry_of(repo_root: &Path) -> Result<PathBuf, String> {
    repo_git_dir(repo_root)
        .and_then(|git_dir| crate::repo::resolve_main_git_dir(&git_dir))
        .map(|git_dir| git_dir.join("worktrees"))
        .ok_or_else(|| format!("{} is not a git repository", repo_root.display()))
}

pub fn registered_git_dir(repo_root: &Path, worktree_path: &Path) -> Result<PathBuf, String> {
    let registry = registry_of(repo_root)?;
    let registered = pointers::folder_entries(&registry)
        .unwrap_or_default()
        .into_iter()
        .find(|git_dir| is_the_git_dir_of(git_dir, worktree_path))
        .ok_or_else(|| {
            format!(
                "{} is not a worktree of {}",
                worktree_path.display(),
                repo_root.display()
            )
        })?;
    if worktree_git_dir(worktree_path).is_some_and(|named| same_directory(&named, &registered)) {
        Ok(registered)
    } else {
        Err(format!(
            "its .git file no longer names the git directory {}",
            registered.display()
        ))
    }
}

pub fn owner_marker_path(worktree_path: &Path) -> Option<PathBuf> {
    worktree_git_dir(worktree_path).map(|dir| dir.join(OWNER_MARKER_FILE))
}

pub fn legacy_owner_marker_path(worktree_path: &Path) -> PathBuf {
    worktree_path.join(LEGACY_OWNER_MARKER_FILE)
}

pub fn has_owner_marker(worktree_path: &Path) -> bool {
    owner_marker_path(worktree_path).is_some_and(|marker| pointers::is_file(&marker))
        || matches!(
            pointers::read(&legacy_owner_marker_path(worktree_path)),
            Ok(Some(_))
        )
}

pub fn migrate_owner_marker(worktree_path: &Path) -> bool {
    let legacy = legacy_owner_marker_path(worktree_path);
    if !legacy
        .symlink_metadata()
        .is_ok_and(|marker| marker.is_file())
    {
        return false;
    }
    let hold = match work_tree::hold_for(worktree_path, worktree_path, Duration::ZERO) {
        Ok(hold) => hold,
        Err(error) => {
            log::warn!("owner marker: {error}");
            return false;
        }
    };
    let worktree_path = hold.work_tree();
    let legacy = legacy_owner_marker_path(worktree_path);
    let Some(git_dir) =
        worktree_git_dir(worktree_path).filter(|git_dir| is_the_git_dir_of(git_dir, worktree_path))
    else {
        return false;
    };
    let marker = git_dir.join(OWNER_MARKER_FILE);
    if !pointers::is_file(&marker) {
        let Ok(Some(contents)) = pointers::read(&legacy) else {
            return false;
        };
        if let Err(e) = std::fs::write(&marker, contents) {
            log::warn!(
                "owner marker: cannot move {} to {}: {e}",
                legacy.display(),
                marker.display()
            );
            return false;
        }
    }
    match std::fs::remove_file(&legacy) {
        Ok(()) => {
            log::info!(
                "owner marker moved out of the checkout: {}",
                marker.display()
            );
            true
        }
        Err(e) => {
            log::warn!("owner marker: cannot remove {}: {e}", legacy.display());
            false
        }
    }
}

pub fn branch_slug(branch: &str) -> String {
    let slug: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    slug.trim_matches(|c: char| c == '-' || c == '.')
        .to_string()
}

pub fn repo_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    pointers::refuse_a_way_to_a_share(&dot_git).ok()?;
    if pointers::is_dir(&dot_git) {
        return Some(dot_git);
    }
    worktree_git_dir(repo_root)
}

pub fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    let (Ok(path), Ok(prefix)) = (pointers::canonical(path), pointers::canonical(prefix)) else {
        return false;
    };
    path.starts_with(prefix)
}

pub fn is_owned_worktree(repo_root: &Path, worktree_path: &Path) -> bool {
    let Some(admin_dir) = repo_git_dir(repo_root).map(|dir| dir.join("worktrees")) else {
        return false;
    };
    let Some(git_dir) = worktree_git_dir(worktree_path) else {
        return false;
    };
    path_starts_with(&git_dir, &admin_dir)
        && owner_marker_path(worktree_path).is_some_and(|marker| pointers::is_file(&marker))
}

pub fn record(
    path_raw: &str,
    repo_root_raw: &str,
    branch_raw: &str,
    teardown_raw: &str,
) -> Option<Record> {
    let path = PathBuf::from(path_raw);
    let repo_root = PathBuf::from(repo_root_raw);
    if !path.is_absolute() || !repo_root.is_absolute() {
        log::warn!("managed worktree: dropping record with non-absolute path");
        return None;
    }
    let branch = branch_raw.trim();
    if branch.is_empty() || branch_slug(branch).is_empty() {
        log::warn!("managed worktree: dropping record with invalid branch");
        return None;
    }
    migrate_owner_marker(&path);
    if !is_owned_worktree(&repo_root, &path) {
        log::warn!(
            "managed worktree: dropping record that is not a Paneflow worktree of {}: {}",
            repo_root.display(),
            path.display()
        );
        return None;
    }
    let teardown = match teardown_raw {
        "auto" => "auto",
        "keep" => "keep",
        other => {
            log::warn!("managed worktree: unknown teardown policy {other:?}; keeping");
            "keep"
        }
    };
    Some(Record {
        path,
        repo_root,
        branch: branch.to_string(),
        teardown,
    })
}

#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test fixtures fail the test that calls them"
)]
pub mod test_support {
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    static ROOT_LOCK: Mutex<()> = Mutex::new(());

    pub struct RootGuard {
        _lock: MutexGuard<'static, ()>,
    }

    impl Drop for RootGuard {
        fn drop(&mut self) {
            super::set_worktrees_root(None);
        }
    }

    pub fn scoped_root(dir: PathBuf) -> RootGuard {
        let lock = ROOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::set_worktrees_root(Some(dir));
        RootGuard { _lock: lock }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::hardening::{Moment, while_a_live_pane};

    fn current_branch(checkout: &Path) -> Option<String> {
        probe_git(
            checkout,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            GIT_DEADLINE,
        )
        .ok()
        .filter(|branch| !branch.is_empty())
    }

    fn managed(path: &str) -> ManagedWorktree {
        ManagedWorktree {
            path: PathBuf::from(path),
            repo_root: PathBuf::from("/repo"),
            branch: "feat/x".to_string(),
            teardown: TeardownPolicy::Auto,
        }
    }

    #[test]
    fn teardown_skips_worktrees_that_still_host_a_live_session() {
        let root = std::env::temp_dir().join("paneflow-live-wt");
        let busy = root.join("busy");
        let idle = root.join("idle");
        let users = WorktreeUsers {
            checkouts: Vec::new(),
            sessions: vec![busy.join("src").join("deep"), root.join("elsewhere")],
        };
        let (unused, in_use) = split_unused(
            vec![
                managed(busy.to_str().unwrap()),
                managed(idle.to_str().unwrap()),
            ],
            &users,
        );
        assert_eq!(unused, [managed(idle.to_str().unwrap())]);
        assert_eq!(in_use, [managed(busy.to_str().unwrap())]);
        let (unused, _) = split_unused(
            vec![managed(busy.to_str().unwrap())],
            &WorktreeUsers::default(),
        );
        assert_eq!(unused.len(), 1);
    }

    #[test]
    fn the_close_teardown_reads_the_live_sessions_once_the_closed_ones_have_ended() {
        let worktree = PathBuf::from("/wt/feat-x");
        let other = PathBuf::from("/elsewhere");
        let mut listings = vec![
            Ok(Some(vec![("other", other.clone())])),
            Ok(Some(vec![
                ("closed", worktree.join("src")),
                ("other", other.clone()),
            ])),
            Ok(Some(vec![
                ("closed", worktree.join("src")),
                ("other", other.clone()),
            ])),
        ];
        let mut pauses = 0;
        let seen = after_sessions_end(
            &["closed"],
            || listings.pop().unwrap_or(Ok(None)),
            || pauses += 1,
            SESSION_END_POLLS,
        );
        assert_eq!(seen, SessionsSeen::Listed(vec![other.clone()]));
        assert_eq!(pauses, 2, "it waited for the closed session to end");

        let mut still = 0;
        let stuck = after_sessions_end(
            &["closed"],
            || Ok(Some(vec![("closed", worktree.clone())])),
            || still += 1,
            3,
        );
        assert_eq!(
            stuck,
            SessionsSeen::Listed(vec![worktree.clone()]),
            "a session that never ends keeps its worktree"
        );
        assert_eq!(still, 2);
        assert_eq!(
            after_sessions_end(&["closed"], || Ok(None::<Vec<(&str, PathBuf)>>), || {}, 3),
            SessionsSeen::NoHost
        );
        assert_eq!(
            after_sessions_end::<&str>(&["closed"], || Err("down".to_string()), || {}, 3),
            SessionsSeen::Failed("down".to_string())
        );
    }

    #[test]
    fn a_worktree_a_tab_or_workspace_still_opens_is_never_removed_when_another_workspace_closes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let shared = create_branch_checkout(&repo_root, "feat/shared", None)
            .expect("create")
            .path;
        let inner = create_branch_checkout(&repo_root, "feat/inner", None)
            .expect("create")
            .path;
        let alone = create_branch_checkout(&repo_root, "feat/alone", None)
            .expect("create")
            .path;
        let record = |path: &Path, branch: &str| ManagedWorktree {
            path: path.to_path_buf(),
            repo_root: repo_root.clone(),
            branch: branch.to_string(),
            teardown: TeardownPolicy::Auto,
        };

        let outcome = close_teardown(
            vec![
                record(&shared, "feat/shared"),
                record(&inner, "feat/inner"),
                record(&alone, "feat/alone"),
            ],
            true,
            SessionsSeen::NoHost,
            vec![shared.clone(), inner.join("src"), repo_root.clone()],
        );

        assert_eq!(outcome.removed, std::slice::from_ref(&alone));
        assert_eq!(
            outcome.kept,
            [record(&shared, "feat/shared"), record(&inner, "feat/inner")]
        );
        assert!(outcome.messages.is_empty(), "{:?}", outcome.messages);
        assert!(shared.join("README.md").is_file());
        assert!(inner.join("README.md").is_file());
        assert!(!alone.exists());
    }

    #[test]
    fn branch_slug_is_filesystem_safe() {
        assert_eq!(
            branch_slug("feat/cli-orchestration"),
            "feat-cli-orchestration"
        );
        assert_eq!(branch_slug("fix/US-006_teardown"), "fix-US-006_teardown");
        assert_eq!(branch_slug("a b\\c:d"), "a-b-c-d");
        assert_eq!(branch_slug("/weird/"), "weird");
        assert_eq!(branch_slug(".hidden"), "hidden");
        assert_eq!(branch_slug("release/v1.2.3"), "release-v1.2.3");
    }

    #[test]
    fn branch_slug_neutralizes_dot_only_traversal() {
        assert_eq!(branch_slug(".."), "");
        assert_eq!(branch_slug("."), "");
        assert_eq!(branch_slug("..."), "");
        assert_eq!(branch_slug("-..-"), "");
    }

    #[test]
    fn a_resolved_git_path_comes_back_in_paneflow_path_form() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let dir = worktree_dir(&repo_root, "feat/x");
        std::fs::create_dir_all(&dir).expect("worktree dir");

        let parent = worktrees_parent(&repo_root);
        let resolved = without_verbatim_prefix(std::fs::canonicalize(&parent).expect("canonical"));
        let as_git_reports_it = resolved.join("feat-x");

        assert_eq!(in_paneflow_path_form(&repo_root, as_git_reports_it), dir);
        assert_eq!(
            in_paneflow_path_form(&repo_root, dir.clone()),
            dir,
            "a path already in Paneflow form is untouched"
        );
        let with_forward_slashes = PathBuf::from(dir.to_string_lossy().replace('\\', "/"));
        assert_eq!(
            in_paneflow_path_form(&repo_root, with_forward_slashes)
                .to_string_lossy()
                .into_owned(),
            dir.to_string_lossy().into_owned(),
            "the path text matches the one Paneflow records, separators included"
        );
    }

    #[test]
    fn a_path_outside_every_paneflow_root_is_left_alone() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let outside = tmp.path().join("somewhere-else").join("checkout");

        assert_eq!(in_paneflow_path_form(&repo_root, outside.clone()), outside);
    }

    #[test]
    fn worktree_dir_never_escapes_the_worktrees_dir() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let dir = worktree_dir(repo, "..");
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("branch"));
        assert!(dir.starts_with(worktrees_parent(repo)));
    }

    #[test]
    fn managed_worktrees_live_under_the_paneflow_root_keyed_by_repository() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let other = Path::new("/home/a/other/paneflow");
        let root = worktrees_root().expect("a data dir exists on the test host");
        let dir = worktree_dir(repo, "feat/x");
        assert!(dir.starts_with(&root));
        assert!(!dir.starts_with("/home/a/dev/"));
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("feat-x"));
        let repo_dir = dir.parent().expect("repo dir");
        assert!(
            repo_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("paneflow-")),
            "the repository directory carries the repository name"
        );
        assert_ne!(
            worktree_dir(repo, "feat/x"),
            worktree_dir(other, "feat/x"),
            "two clones with the same name never share a directory"
        );
        assert!(is_paneflow_worktree_dir(repo, "feat/x", &dir));
    }

    #[test]
    fn a_branch_already_checked_out_is_reused_never_recreated() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let entries = vec![
            WorktreeEntry {
                path: repo.to_path_buf(),
                branch: Some("main".to_string()),
            },
            WorktreeEntry {
                path: PathBuf::from("/home/a/dev/paneflow.worktrees/feat-x"),
                branch: Some("feat/x".to_string()),
            },
        ];
        assert_eq!(
            plan_branch_checkout(&entries, repo, "feat/x"),
            Ok(BranchCheckout::Existing(PathBuf::from(
                "/home/a/dev/paneflow.worktrees/feat-x"
            )))
        );
        assert_eq!(
            plan_branch_checkout(&entries, repo, "main"),
            Ok(BranchCheckout::Existing(repo.to_path_buf()))
        );
        assert_eq!(
            plan_branch_checkout(&entries, repo, "chore/rust-1.100"),
            Ok(BranchCheckout::Create(worktree_dir(
                repo,
                "chore/rust-1.100"
            )))
        );
    }

    #[test]
    fn a_slug_collision_falls_back_to_the_hashed_dir() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let entries = vec![WorktreeEntry {
            path: worktree_dir(repo, "feat/x"),
            branch: Some("feat/x".to_string()),
        }];
        assert_eq!(
            plan_branch_checkout(&entries, repo, "feat-x"),
            Ok(BranchCheckout::Create(worktree_dir_hashed(repo, "feat-x")))
        );
    }

    #[test]
    fn a_registered_checkout_on_the_target_path_is_refused_not_overwritten() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let entries = vec![
            WorktreeEntry {
                path: worktree_dir(repo, "feat/x"),
                branch: None,
            },
            WorktreeEntry {
                path: worktree_dir_hashed(repo, "feat/x"),
                branch: None,
            },
        ];
        let planned = plan_branch_checkout(&entries, repo, "feat/x");
        assert!(
            planned.is_err(),
            "a registered checkout on the target path must never be written over: {planned:?}"
        );
    }

    #[test]
    fn hashed_worktree_dir_disambiguates_slug_collisions() {
        let _root = test_support::scoped_root(PathBuf::from("/home/a/paneflow-worktrees"));
        let repo = Path::new("/home/a/dev/paneflow");
        let a = "feat/a b";
        let b = "feat/a-b";
        assert_eq!(branch_slug(a), branch_slug(b));
        assert_eq!(worktree_dir(repo, a), worktree_dir(repo, b));

        let hashed_a = worktree_dir_hashed(repo, a);
        let hashed_b = worktree_dir_hashed(repo, b);
        assert_ne!(hashed_a, hashed_b);
        assert!(is_paneflow_worktree_dir(repo, a, &hashed_a));
        assert!(is_paneflow_worktree_dir(repo, b, &hashed_b));
        assert!(!hashed_a.starts_with("/home/a/dev/paneflow/"));
    }

    #[test]
    fn parses_worktree_porcelain_with_detached_and_branches() {
        let out = "worktree /home/a/dev/repo\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/main\n\nworktree /home/a/dev/repo.worktrees/feat-x\nHEAD 2222222222222222222222222222222222222222\nbranch refs/heads/feat/x\n\nworktree /tmp/detached\nHEAD 3333333333333333333333333333333333333333\ndetached\n";
        let entries = parse_worktree_porcelain(out);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert_eq!(
            entries[1].path,
            PathBuf::from("/home/a/dev/repo.worktrees/feat-x")
        );
        assert_eq!(entries[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(entries[2].branch, None, "detached HEAD has no branch");
    }

    #[test]
    fn parse_worktree_porcelain_handles_missing_trailing_blank() {
        let out = "worktree /r\nbranch refs/heads/main";
        let entries = parse_worktree_porcelain(out);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
    }

    fn link_fake_git_dir(worktree: &Path, git_dir: &Path) {
        std::fs::create_dir_all(worktree).expect("worktree dir");
        std::fs::create_dir_all(git_dir).expect("git dir");
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .expect("gitdir pointer");
    }

    #[test]
    fn owner_marker_lives_in_the_worktree_git_dir_never_in_the_checkout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let git_dir = tmp.path().join("repo/.git/worktrees/feat-x");
        let worktree = tmp.path().join("repo.worktrees/feat-x");
        link_fake_git_dir(&worktree, &git_dir);

        assert_eq!(worktree_git_dir(&worktree), Some(git_dir.clone()));
        assert_eq!(
            owner_marker_path(&worktree),
            Some(git_dir.join("paneflow-owner"))
        );
        assert!(
            !owner_marker_path(&worktree)
                .expect("marker path")
                .starts_with(&worktree),
            "the marker must never be a file git status can see"
        );
        assert_eq!(
            worktree_git_dir(tmp.path()),
            None,
            "a directory without a .git pointer file has no worktree git dir"
        );
    }

    #[test]
    fn relative_gitdir_pointer_resolves_against_the_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        std::fs::write(worktree.join(".git"), "gitdir: ../repo/.git/worktrees/wt\n")
            .expect("pointer");
        assert_eq!(
            worktree_git_dir(&worktree),
            Some(worktree.join("../repo/.git/worktrees/wt"))
        );
    }

    #[test]
    fn legacy_marker_migrates_out_of_the_checkout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let git_dir = tmp.path().join("repo/.git/worktrees/feat-x");
        let worktree = tmp.path().join("repo.worktrees/feat-x");
        link_fake_git_dir(&worktree, &git_dir);
        std::fs::write(
            git_dir.join("gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .expect("back pointer");
        let legacy = legacy_owner_marker_path(&worktree);
        std::fs::write(&legacy, "owner=paneflow\nbranch=feat/x\n").expect("legacy marker");

        assert!(has_owner_marker(&worktree), "legacy marker still counts");
        assert!(migrate_owner_marker(&worktree));
        assert!(!legacy.exists(), "the checkout is clean again");
        assert_eq!(
            std::fs::read_to_string(git_dir.join("paneflow-owner")).expect("moved marker"),
            "owner=paneflow\nbranch=feat/x\n"
        );
        assert!(has_owner_marker(&worktree));
        assert!(
            !migrate_owner_marker(&worktree),
            "a second pass has nothing to move"
        );
    }

    #[test]
    fn managed_worktree_record_rejects_a_worktree_of_another_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let other_root = tmp.path().join("other");
        let branch = "feat/foreign";
        let path = worktree_dir(&repo_root, branch);
        link_fake_git_dir(&path, &other_root.join(".git/worktrees/feat-foreign"));
        std::fs::write(
            owner_marker_path(&path).expect("marker path"),
            "owner=paneflow\n",
        )
        .expect("marker");

        assert!(
            managed_worktree_from_record(
                &path.to_string_lossy(),
                &repo_root.to_string_lossy(),
                branch,
                "auto",
            )
            .is_none(),
            "a marker under another repo cannot bless this record"
        );
    }

    #[test]
    fn worktrees_parent_ignores_path_spelling() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_root).expect("repo dir");
        let detoured = tmp.path().join("repo/../repo");

        assert_eq!(
            worktree_dir(&repo_root, "feat/x"),
            worktree_dir(&detoured, "feat/x"),
            "two spellings of one repo share a worktrees parent"
        );
    }

    #[test]
    fn managed_worktree_record_requires_marker_and_generated_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let branch = "feat/hardening";
        let path = worktree_dir(&repo_root, branch);
        link_fake_git_dir(&path, &repo_root.join(".git/worktrees/feat-hardening"));

        assert!(
            managed_worktree_from_record(
                &path.to_string_lossy(),
                &repo_root.to_string_lossy(),
                branch,
                "auto",
            )
            .is_none(),
            "a matching path without owner marker is not enough"
        );

        std::fs::write(
            owner_marker_path(&path).expect("marker path"),
            "owner=paneflow\n",
        )
        .expect("marker");
        let restored = managed_worktree_from_record(
            &path.to_string_lossy(),
            &repo_root.to_string_lossy(),
            branch,
            "delete",
        )
        .expect("marker-backed record restores");
        assert_eq!(restored.path, path);
        assert_eq!(restored.teardown, TeardownPolicy::Keep);

        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain dir");
        std::fs::write(legacy_owner_marker_path(&plain), "owner=paneflow\n").expect("marker");
        assert!(
            managed_worktree_from_record(
                &plain.to_string_lossy(),
                &repo_root.to_string_lossy(),
                branch,
                "auto",
            )
            .is_none(),
            "a marker cannot bless a directory that is not a worktree of the repo"
        );
    }

    #[test]
    fn a_branch_sharing_its_name_with_a_tag_is_listed_by_its_plain_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_root = dir.path().join("repo");
        init_test_repo(&repo_root);
        fixture::run(&repo_root, &["branch", "feature"]);
        fixture::run(&repo_root, &["tag", "feature"]);

        let branches = list_branches(&repo_root).expect("branches");

        assert!(branches.contains(&"feature".to_string()), "{branches:?}");
        assert!(!branches.iter().any(|branch| branch.starts_with("heads/")));
    }

    fn init_test_repo(repo_root: &Path) {
        fixture::committed_repo(repo_root, &[("README.md", "init\n")]);
    }

    #[test]
    fn a_checkout_another_process_holds_while_it_is_deleted_is_removed_once_released() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let path = create_branch_checkout(&repo_root, "feat/held", None)
            .expect("create")
            .path;

        let held = std::cell::RefCell::new(Some(fixture::hold_checkout(&path)));
        let release_once_refused = move |moment| {
            if moment == Moment::AfterARefusedDeletion {
                held.take();
            }
        };
        let removed = while_a_live_pane(release_once_refused, || {
            snapshot_and_remove(&repo_root, &path)
        });

        assert!(
            removed.as_ref().is_ok_and(Option::is_none),
            "a clean checkout is removed once the other process lets go: {removed:?}"
        );
        assert!(!path.exists(), "nothing of the checkout is left on disk");
        assert!(
            list_worktrees(&repo_root)
                .expect("the worktree listing")
                .iter()
                .all(|entry| entry.path != path),
            "git no longer lists the checkout"
        );
    }

    #[test]
    fn a_file_created_while_a_removal_waits_is_saved_before_it_is_deleted() {
        let work = WorkInProgress::on_its_branch();
        let folder =
            folder_the_disk_lists_so_that_it(Leaves::AfterGitignore, &work.path, "*held-*/\n");
        let held = std::cell::RefCell::new(Some(KeptFromDeletion::inside(&folder)));
        let later = work.path.join("later.txt");
        let write_then_release = move |moment| {
            if moment == Moment::AfterARefusedDeletion && held.borrow_mut().take().is_some() {
                std::fs::write(&later, "later\n").unwrap();
            }
        };

        let removed = while_a_live_pane(write_then_release, || {
            snapshot_and_remove(&work.repo_root, &work.path)
        });

        if removed.is_err() {
            assert!(work.path.join("later.txt").exists(), "{removed:?}");
        }
        let saved = removed.or_else(|_| snapshot_and_remove(&work.repo_root, &work.path));
        let saved = saved.unwrap().expect("the work is saved");
        assert!(!work.path.exists());
        let file = format!("{}:later.txt", saved.commit);
        let saved = crate::fixture::run(&work.repo_root, &["show", &file]);
        assert_eq!(saved, "later\n");
    }

    #[test]
    fn a_worktree_in_use_keeps_every_file_until_its_removal() {
        for name in ["!held", "zheld"] {
            let work = WorkInProgress::on_its_branch();
            let folder = work.path.join(name);
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("file"), "held\n").unwrap();
            std::fs::write(work.path.join(".gitignore"), "*held/\n").unwrap();
            let held = KeptFromDeletion::inside(&folder);

            snapshot_and_remove(&work.repo_root, &work.path).expect_err("a file is held");

            drop(held);
            work.is_whole("a refused removal");
            assert!(folder.join("file").is_file());
            let beside = std::fs::read_dir(work.path.parent().unwrap()).unwrap();
            assert_eq!(beside.count(), 1);
        }
    }

    #[test]
    fn a_removal_cut_short_by_a_crash_gives_the_work_back_and_leaves_nothing() {
        for (step, restores_first) in STEPS.into_iter().flat_map(|at| [(at, true), (at, false)]) {
            let work = WorkInProgress::on_its_branch();
            cut_by(move |moment| assert!(moment != step, "the crash"), &work);
            assert!(!work.path.exists());
            let parent = work.path.parent().unwrap().to_path_buf();
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
            let saved = list_snapshots(&work.repo_root).unwrap();
            assert_eq!(saved.len(), 1);

            if !restores_first {
                assert_eq!(prune(&work.repo_root), Ok(Vec::new()));
                assert!(!parent.exists());
                assert_eq!(list_worktrees(&work.repo_root).unwrap().len(), 1);
            }
            let restored = restore_snapshot(&work.repo_root, &saved[0]);

            assert_eq!(restored, Ok(work.path.clone()));
            work.is_whole("restored after a crash");
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        }
    }

    const STEPS: [Moment; 3] = [
        Moment::BetweenDeletions,
        Moment::BeforeTheGitDirectoryGoes,
        Moment::BeforeTheFilesGo,
    ];

    fn removed_folder(work: &WorkInProgress) -> PathBuf {
        let private = work.path.with_file_name(".paneflow-removed-0");
        private.join("worktree")
    }

    fn cut_at(step: Moment, work: &WorkInProgress) -> PathBuf {
        cut_by(move |moment| assert!(moment != step, "the crash"), work);
        removed_folder(work)
    }

    #[test]
    fn work_added_after_a_crash_is_kept_and_told_whatever_the_step() {
        for step in STEPS {
            let work = WorkInProgress::on_its_branch();
            let left = cut_at(step, &work);
            std::fs::write(left.join("later.txt"), "later\n").unwrap();

            for time in 0..2 {
                let told = prune(&work.repo_root).unwrap();

                let when = format!("{step:?}, time {time}: {told:?}");
                let is_back = step == Moment::BetweenDeletions;
                let place = if is_back { &work.path } else { &left };
                let later = std::fs::read_to_string(place.join("later.txt"));
                assert_eq!(later.unwrap(), "later\n", "{when}");
                if is_back {
                    work.is_whole(&when);
                    assert_eq!(told.len(), 1 - time, "{when}");
                } else {
                    assert_eq!(told.len(), 1, "{when}");
                }
                let place = place.to_string_lossy();
                assert!(told.iter().all(|told| told.contains(&*place)), "{when}");
            }
        }
    }

    #[test]
    fn a_file_changed_after_a_crash_is_kept_even_with_its_size_and_its_date() {
        let work = WorkInProgress::on_its_branch();
        let left = cut_at(Moment::BetweenDeletions, &work);
        let notes = std::fs::File::options()
            .write(true)
            .open(left.join("notes.txt"))
            .unwrap();
        let written = notes.metadata().unwrap().modified().unwrap();
        std::io::Write::write_all(&mut &notes, b"UNTRACKED\n").unwrap();
        notes.set_modified(written).unwrap();
        drop(notes);

        assert_eq!(prune(&work.repo_root).unwrap().len(), 1);

        let notes = std::fs::read_to_string(work.path.join("notes.txt"));
        assert_eq!(notes.unwrap(), "UNTRACKED\n");
    }

    #[test]
    fn a_commit_made_on_a_detached_head_after_a_crash_is_kept() {
        let work = WorkInProgress::on_its_branch();
        crate::fixture::run(&work.path, &["switch", "-q", "--detach"]);
        let left = cut_at(Moment::BetweenDeletions, &work);
        crate::fixture::commit_all(&left, "after the crash");
        let commit = crate::fixture::run(&left, &["rev-parse", "HEAD"]);

        let told = prune(&work.repo_root).unwrap();

        assert_eq!(told.len(), 1, "{told:?}");
        let kept = crate::fixture::run(&work.path, &["rev-parse", "HEAD"]);
        assert_eq!(kept, commit);
        assert_eq!(list_worktrees(&work.repo_root).unwrap()[1].path, work.path);
    }

    #[test]
    fn a_changed_worktree_whose_place_is_taken_stays_registered_where_it_is() {
        let work = WorkInProgress::on_its_branch();
        let left = cut_at(Moment::BetweenDeletions, &work);
        std::fs::write(left.join("later.txt"), "later\n").unwrap();
        std::fs::create_dir(&work.path).unwrap();
        std::fs::write(work.path.join("mine"), "mine\n").unwrap();

        for _ in 0..2 {
            let told = prune(&work.repo_root).unwrap();

            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].contains(&*left.to_string_lossy()), "{told:?}");
            crate::fixture::run(&work.repo_root, &["worktree", "prune", "--expire", "now"]);
            crate::fixture::run(&left, &["status", "--porcelain"]);
            assert!(left.join("later.txt").is_file());
            assert!(work.path.join("mine").is_file());
        }
    }

    fn copy_worktree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for file in std::fs::read_dir(from).unwrap().flatten() {
            std::fs::copy(file.path(), to.join(file.file_name())).unwrap();
        }
    }

    #[test]
    fn a_worktree_put_back_in_use_keeps_its_registration_wherever_it_is() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum PutBack {
            InItsPlace,
            BesideIt,
            Elsewhere,
            AfterItsFolderWasRegistered,
        }
        for put_back in [
            PutBack::InItsPlace,
            PutBack::BesideIt,
            PutBack::Elsewhere,
            PutBack::AfterItsFolderWasRegistered,
        ] {
            for is_changed in [false, true] {
                let work = WorkInProgress::on_its_branch();
                crate::fixture::run(&work.path, &["switch", "-q", "--detach"]);
                let left = cut_at(Moment::BetweenDeletions, &work);
                if is_changed {
                    std::fs::write(left.join("later.txt"), "later\n").unwrap();
                }
                let live = match put_back {
                    PutBack::InItsPlace | PutBack::AfterItsFolderWasRegistered => work.path.clone(),
                    PutBack::BesideIt => work.path.with_file_name("beside"),
                    PutBack::Elsewhere => work._tmp.path().join("elsewhere"),
                };
                if put_back == PutBack::AfterItsFolderWasRegistered {
                    let left = left.to_str().unwrap();
                    crate::fixture::run(&work.repo_root, &["worktree", "repair", left]);
                }
                copy_worktree(&left, &live);
                if put_back == PutBack::Elsewhere {
                    let live = live.to_str().unwrap();
                    crate::fixture::run(&work.repo_root, &["worktree", "repair", live]);
                }
                crate::fixture::commit_all(&live, "after it was put back");
                let commit = crate::fixture::run(&live, &["rev-parse", "HEAD"]);

                let told = prune(&work.repo_root).unwrap();

                let when = format!("{put_back:?}, changed: {is_changed}, {told:?}");
                let was_rewritten = put_back == PutBack::AfterItsFolderWasRegistered;
                let is_kept = is_changed || was_rewritten;
                assert_eq!(told.len(), usize::from(is_kept), "{when}");
                assert_eq!(left.exists(), is_kept, "{when}");
                if is_kept {
                    std::fs::remove_dir_all(left.parent().unwrap()).unwrap();
                }
                crate::fixture::run(&work.repo_root, &["worktree", "prune", "--expire", "now"]);
                let kept = crate::fixture::run(&live, &["rev-parse", "HEAD"]);
                assert_eq!(kept, commit, "{when}");
                assert!(registered_git_dir(&work.repo_root, &live).is_ok(), "{when}");
            }
        }
    }

    fn link_to(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at).unwrap();
        } else {
            std::os::windows::fs::symlink_file(target, at).unwrap();
        }
    }

    #[cfg(windows)]
    fn junction_to(target: &Path, at: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([at, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(unix)]
    fn junction_to(target: &Path, at: &Path) {
        link_to(target, at);
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Reached {
        FromItsPlace,
        FromItsPlaceByAJunction,
        FromBesideIt,
        ThroughSeveralLinks,
        ThroughItsPrivateFolder,
        ThroughItsGitFile,
        FromElsewhere,
        WhereItIs,
    }

    const EVERY_WAY: [Reached; 8] = [
        Reached::FromItsPlace,
        Reached::FromItsPlaceByAJunction,
        Reached::FromBesideIt,
        Reached::ThroughSeveralLinks,
        Reached::ThroughItsPrivateFolder,
        Reached::ThroughItsGitFile,
        Reached::FromElsewhere,
        Reached::WhereItIs,
    ];

    impl Reached {
        fn reach(self, work: &WorkInProgress, left: &Path) -> (PathBuf, Option<PathBuf>) {
            let beside = work.path.with_file_name("beside");
            let elsewhere = work._tmp.path().join("elsewhere");
            let place = work.path.clone();
            match self {
                Self::FromItsPlace => link_to(left, &place),
                Self::FromItsPlaceByAJunction => junction_to(left, &place),
                Self::FromBesideIt => {
                    link_to(left, &beside);
                    return (beside.clone(), Some(beside));
                }
                Self::ThroughSeveralLinks => {
                    link_to(left, &elsewhere);
                    let between = work._tmp.path().join("between");
                    link_to(&elsewhere, &between);
                    link_to(&between, &place);
                }
                Self::ThroughItsPrivateFolder => {
                    link_to(left.parent().unwrap(), &beside);
                    return (beside.join("worktree"), Some(beside));
                }
                Self::ThroughItsGitFile => {
                    copy_worktree(left, &place);
                    std::fs::remove_file(place.join(".git")).unwrap();
                    link_to(&left.join(".git"), &place.join(".git"));
                    return (place.clone(), Some(place.join(".git")));
                }
                Self::FromElsewhere => {
                    link_to(left, &elsewhere);
                    let link = elsewhere.to_str().unwrap();
                    crate::fixture::run(&work.repo_root, &["worktree", "repair", link]);
                    return (elsewhere, None);
                }
                Self::WhereItIs => {
                    let left = left.to_str().unwrap();
                    crate::fixture::run(&work.repo_root, &["worktree", "repair", left]);
                    return (left.into(), None);
                }
            }
            (place.clone(), Some(place))
        }
    }

    #[test]
    fn a_removed_folder_in_use_through_a_link_is_never_deleted() {
        for way in EVERY_WAY {
            for is_committed in [false, true] {
                let work = WorkInProgress::on_its_branch();
                crate::fixture::run(&work.path, &["switch", "-q", "--detach"]);
                let left = cut_at(Moment::BetweenDeletions, &work);
                let (used, link) = way.reach(&work, &left);
                if is_committed {
                    crate::fixture::commit_all(&used, "after it was put back");
                }
                let commit = crate::fixture::run(&used, &["rev-parse", "HEAD"]);
                let status = crate::fixture::run(&used, &["status", "--porcelain"]);

                for _ in 0..2 {
                    let told = prune(&work.repo_root).unwrap();

                    let when = format!("{way:?}, committed: {is_committed}, {told:?}");
                    assert_eq!(told.len(), 1, "{when}");
                    if let Some(link) = &link {
                        assert!(told[0].contains(&*link.to_string_lossy()), "{when}");
                    }
                    let expired = ["worktree", "prune", "--expire", "now"];
                    crate::fixture::run(&work.repo_root, &expired);
                    let read = |args: &[&str]| crate::fixture::run(&used, args);
                    assert_eq!(read(&["rev-parse", "HEAD"]), commit, "{when}");
                    assert_eq!(read(&["status", "--porcelain"]), status, "{when}");
                    assert!(left.join("notes.txt").is_file(), "{when}");
                }

                if way == Reached::FromItsPlace {
                    std::fs::remove_dir(&work.path)
                        .or_else(|_| std::fs::remove_file(&work.path))
                        .unwrap();
                    prune(&work.repo_root).unwrap();
                    assert!(!left.exists());
                    if is_committed {
                        let kept = crate::fixture::run(&work.path, &["rev-parse", "HEAD"]);
                        assert_eq!(kept, commit);
                    }
                }
            }
        }
    }

    #[test]
    fn a_removed_folder_without_its_git_directory_is_kept_while_a_link_leads_to_it() {
        for step in [Moment::BeforeTheGitDirectoryGoes, Moment::BeforeTheFilesGo] {
            let work = WorkInProgress::on_its_branch();
            let left = cut_at(step, &work);
            let link = work.path.with_file_name("beside");
            link_to(&left, &link);

            let told = prune(&work.repo_root).unwrap();

            assert_eq!(told.len(), 1, "{step:?}: {told:?}");
            assert!(link.join("notes.txt").is_file(), "{step:?}: {told:?}");
        }
    }

    #[test]
    fn a_neighbor_that_names_another_worktree_at_the_last_moment_takes_nothing_from_it() {
        let work = WorkInProgress::on_its_branch();
        let other = create_branch_checkout(&work.repo_root, "feat/other", None)
            .unwrap()
            .path;
        let left = cut_at(Moment::BetweenDeletions, &work);
        let beside = work.path.with_file_name("beside");
        copy_worktree(&left, &beside);
        let named = std::fs::read(other.join(".git")).unwrap();
        let pointer = beside.join(".git");
        let point_elsewhere = move |moment| {
            if moment == Moment::BeforeAWorktreeIsRegistered {
                std::fs::write(&pointer, &named).unwrap();
            }
        };

        while_a_live_pane(point_elsewhere, || prune(&work.repo_root)).unwrap();

        let git_dir = worktree_git_dir(&other).unwrap();
        assert!(is_the_git_dir_of(&git_dir, &other));
    }

    #[test]
    fn a_snapshot_is_restored_after_a_crash_at_any_step_even_beside_later_work() {
        for step in [Moment::BeforeTheGitDirectoryGoes, Moment::BeforeTheFilesGo] {
            for is_deleted_first in [false, true] {
                let work = WorkInProgress::on_its_branch();
                let left = cut_at(step, &work);
                std::fs::write(left.join("later.txt"), "later\n").unwrap();
                if is_deleted_first {
                    std::fs::remove_dir_all(left.parent().unwrap()).unwrap();
                }
                let saved = list_snapshots(&work.repo_root).unwrap();

                let restored = restore_snapshot(&work.repo_root, &saved[0]);

                let when = format!("{step:?}, deleted first: {is_deleted_first}");
                assert_eq!(restored, Ok(work.path.clone()), "{when}");
                work.is_whole(&when);
                assert_eq!(left.join("later.txt").exists(), !is_deleted_first, "{when}");
            }
        }
    }

    #[test]
    fn a_file_written_at_any_step_of_a_removal_is_saved_or_left_and_told() {
        let steps = [Moment::BeforeTheFolderMoves].into_iter().chain(STEPS);
        for step in steps {
            let work = WorkInProgress::on_its_branch();
            let (path, left) = (work.path.clone(), removed_folder(&work));
            let is_written = std::rc::Rc::new(std::cell::Cell::new(false));
            let written = std::rc::Rc::clone(&is_written);
            let write = move |moment| {
                if moment == step && !written.replace(true) {
                    let place = if left.exists() { &left } else { &path };
                    std::fs::write(place.join("later.txt"), "later\n").unwrap();
                }
            };

            let removed =
                while_a_live_pane(write, || snapshot_and_remove(&work.repo_root, &work.path));

            assert!(is_written.get(), "{step:?}");
            let when = format!("{step:?}: {removed:?}");
            match removed {
                Ok(saved) => {
                    let file = format!("{}:later.txt", saved.expect(&when).commit);
                    let saved = crate::fixture::run(&work.repo_root, &["show", &file]);
                    assert_eq!(saved, "later\n", "{when}");
                    assert!(!work.path.exists(), "{when}");
                }
                Err(told) => {
                    let left = removed_folder(&work);
                    assert!(left.join("later.txt").is_file(), "{when}");
                    assert!(told.contains("later.txt"), "{when}");
                    assert!(told.contains(".paneflow-removed-0"), "{when}");
                }
            }
        }
    }

    #[test]
    fn a_branch_is_checked_out_again_right_after_a_crash() {
        for is_changed in [false, true] {
            let work = WorkInProgress::on_its_branch();
            let left = cut_at(Moment::BetweenDeletions, &work);
            if is_changed {
                std::fs::write(left.join("later.txt"), "later\n").unwrap();
            }

            let again = create_branch_checkout(&work.repo_root, "feat/slow", None).unwrap();

            assert_eq!(again.path, work.path);
            assert_eq!(again.created, !is_changed);
            assert_eq!(again.include_failures.len(), usize::from(is_changed));
            assert_eq!(work.path.join("later.txt").is_file(), is_changed);
        }
    }

    #[test]
    fn files_that_share_their_contents_are_all_deleted() {
        let work = WorkInProgress::on_its_branch();
        std::fs::write(work.path.join("one"), "shared\n").unwrap();
        for other in ["two", "three"] {
            std::fs::hard_link(work.path.join("one"), work.path.join(other)).unwrap();
        }

        work.remove();

        assert!(!work.path.exists() && !removed_folder(&work).exists());
    }

    #[test]
    fn a_private_folder_left_before_anything_moved_is_cleared() {
        let work = WorkInProgress::on_its_branch();
        let parent = work.path.parent().unwrap();
        for (at, files) in [
            &[][..],
            &["paneflow-saved"],
            &[
                "paneflow-saved",
                "paneflow-git-directory",
                "paneflow-renamed",
            ],
        ]
        .into_iter()
        .enumerate()
        {
            let folder = parent.join(format!(".paneflow-removed-{at}"));
            std::fs::create_dir(&folder).unwrap();
            for file in files {
                std::fs::write(folder.join(file), "cut").unwrap();
            }
        }

        assert_eq!(prune(&work.repo_root), Ok(Vec::new()));

        assert_eq!(std::fs::read_dir(parent).unwrap().count(), 1);
        work.is_whole("beside cleared folders");
    }

    #[test]
    fn a_crash_is_finished_for_a_worktree_moved_out_of_the_managed_folder() {
        let work = WorkInProgress::on_its_branch();
        let elsewhere = work._tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let moved = elsewhere.join("moved");
        let (from, to) = (work.path.to_str().unwrap(), moved.to_str().unwrap());
        crate::fixture::run(&work.repo_root, &["worktree", "move", from, to]);
        let crash = |moment| assert!(moment != Moment::BetweenDeletions, "the crash");
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while_a_live_pane(crash, || snapshot_and_remove(&work.repo_root, &moved))
        }));
        while_a_live_pane(|_| (), || ());
        crashed.expect_err("the removal is cut");

        assert_eq!(prune(&work.repo_root), Ok(Vec::new()));

        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(list_worktrees(&work.repo_root).unwrap().len(), 1);
    }

    #[test]
    fn a_folder_paneflow_did_not_rename_is_never_deleted_whatever_its_name() {
        let work = WorkInProgress::on_its_branch();
        let legacy = legacy_worktrees_parent(&work.repo_root);
        std::fs::create_dir_all(&legacy).unwrap();
        let parents = [work.path.parent().unwrap().to_path_buf(), legacy];
        let mut mine = Vec::new();
        for parent in &parents {
            for name in [".paneflow-removed-0", ".paneflow-removed-0-feat-slow"] {
                std::fs::create_dir_all(parent.join(name).join("worktree")).unwrap();
                mine.push(parent.join(name).join("worktree/mine"));
                std::fs::write(mine.last().unwrap(), "mine\n").unwrap();
            }
        }
        let crash = |moment| assert!(moment != Moment::BetweenDeletions, "the crash");
        cut_by(crash, &work);
        let genuine = parents[0].join(".paneflow-removed-1");
        let copy = parents[0].join(".paneflow-removed-2");
        if genuine.exists() {
            std::fs::create_dir_all(copy.join("worktree")).unwrap();
            for file in std::fs::read_dir(&genuine).unwrap().flatten() {
                if file.path().is_file() {
                    std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
                }
            }
            mine.push(copy.join("worktree/mine"));
            std::fs::write(mine.last().unwrap(), "mine\n").unwrap();
        }

        prune(&work.repo_root).unwrap();

        for file in &mine {
            assert!(file.is_file(), "{}", file.display());
        }
        assert!(copy.exists() && !genuine.exists());
    }

    fn cut_by(crash: impl Fn(Moment) + 'static, work: &WorkInProgress) {
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while_a_live_pane(crash, || snapshot_and_remove(&work.repo_root, &work.path))
        }));
        while_a_live_pane(|_| (), || ());
        crashed.expect_err("the removal is cut");
    }

    struct Undeletable {
        #[cfg(windows)]
        _file: std::fs::File,
        #[cfg(unix)]
        folder: PathBuf,
    }

    impl Undeletable {
        fn left_in(parent: &Path) -> Self {
            let left = std::fs::read_dir(parent).unwrap().flatten();
            let left = left.map(|entry| entry.path()).find(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with(".paneflow-removed-")
            });
            let left = left.expect("the removed worktree");
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                let inside = left.join("worktree");
                let checkout = if inside.is_dir() { inside } else { left };
                let mut opening = std::fs::OpenOptions::new();
                opening.read(true).share_mode(0);
                Self {
                    _file: opening.open(checkout.join("notes.txt")).unwrap(),
                }
            }
            #[cfg(unix)]
            {
                set_mode(&left, 0o500);
                Self { folder: left }
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Undeletable {
        fn drop(&mut self) {
            set_mode(&self.folder, 0o700);
        }
    }

    fn remove_leaving_a_part(
        work: &WorkInProgress,
    ) -> (
        std::rc::Rc<std::cell::RefCell<Option<Undeletable>>>,
        Teardown,
    ) {
        let held = std::rc::Rc::new(std::cell::RefCell::new(None));
        let holds = std::rc::Rc::clone(&held);
        let parent = work.path.parent().unwrap().to_path_buf();
        let hold = move |moment| {
            if moment == Moment::BetweenDeletions {
                *holds.borrow_mut() = Some(Undeletable::left_in(&parent));
            }
        };
        let outcome = while_a_live_pane(hold, || {
            teardown_all(vec![ManagedWorktree {
                path: work.path.clone(),
                repo_root: work.repo_root.clone(),
                branch: "feat/slow".into(),
                teardown: TeardownPolicy::Auto,
            }])
        });
        (held, outcome)
    }

    #[test]
    fn a_removal_that_leaves_a_part_says_where_and_the_next_one_ends_it() {
        let work = WorkInProgress::on_its_branch();
        let (held, outcome) = remove_leaving_a_part(&work);

        assert!(!work.path.exists());
        assert_eq!(outcome.removed, std::slice::from_ref(&work.path));
        assert!(outcome.kept.is_empty(), "{outcome:?}");
        let [message] = outcome.messages.as_slice() else {
            panic!("one message: {:?}", outcome.messages);
        };
        assert!(message.contains(".paneflow-removed-"), "{message}");

        held.borrow_mut().take();
        let saved = list_snapshots(&work.repo_root).unwrap();
        assert_eq!(
            restore_snapshot(&work.repo_root, &saved[0]),
            Ok(work.path.clone())
        );
        work.is_whole("restored");
        let beside = std::fs::read_dir(work.path.parent().unwrap()).unwrap();
        assert_eq!(beside.count(), 1);
    }

    #[test]
    fn a_part_left_by_a_removal_never_costs_a_later_worktree_its_git_directory() {
        let work = WorkInProgress::on_its_branch();
        let (held, _) = remove_leaving_a_part(&work);
        let again = create_branch_checkout(&work.repo_root, "feat/slow", None);
        assert_eq!(again.unwrap().path, work.path);
        let git_dir = registered_git_dir(&work.repo_root, &work.path).unwrap();
        let elsewhere = work._tmp.path().join("elsewhere");
        std::fs::rename(&work.path, &elsewhere).unwrap();

        prune(&work.repo_root).unwrap();
        held.borrow_mut().take();
        prune(&work.repo_root).unwrap();

        assert!(git_dir.join("index").is_file());
        crate::fixture::run(&elsewhere, &["status", "--porcelain"]);
    }

    #[test]
    fn a_removed_worktree_the_user_takes_back_keeps_its_git_directory() {
        let work = WorkInProgress::on_its_branch();
        let git_dir = registered_git_dir(&work.repo_root, &work.path).unwrap();
        cut_by(
            |moment| assert!(moment != Moment::BetweenDeletions, "the crash"),
            &work,
        );
        let left = work.path.with_file_name(".paneflow-removed-0");
        std::fs::rename(left.join("worktree"), &work.path).unwrap();

        prune(&work.repo_root).unwrap();

        assert!(git_dir.join("index").is_file());
        work.is_whole("taken back by the user");
        assert!(!left.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_read_only_file_shared_with_a_store_stays_read_only_there() {
        let work = WorkInProgress::on_its_branch();
        let stored = work._tmp.path().join("stored");
        std::fs::write(&stored, "stored\n").unwrap();
        std::fs::hard_link(&stored, work.path.join("linked")).unwrap();
        let mut permissions = stored.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&stored, permissions).unwrap();

        work.remove();

        assert!(!work.path.exists());
        let mut permissions = stored.metadata().unwrap().permissions();
        assert!(permissions.readonly());
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&stored, permissions).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_with_the_longest_name_a_disk_takes_is_removed() {
        let work = WorkInProgress::on_its_branch();
        let long = work.path.with_file_name("x".repeat(250));
        let (from, to) = (work.path.to_str().unwrap(), long.to_str().unwrap());
        crate::fixture::run(&work.repo_root, &["worktree", "move", from, to]);

        let removed = snapshot_and_remove(&work.repo_root, &long);

        assert!(removed.is_ok_and(|saved| saved.is_some()));
        assert!(!long.exists());
    }

    #[test]
    fn what_took_the_place_of_a_checkout_just_before_its_deletion_is_kept() {
        for is_a_link in [true, false] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let _root = test_support::scoped_root(tmp.path().join("worktrees"));
            let repo_root = tmp.path().join("repo");
            init_test_repo(&repo_root);
            let path = create_branch_checkout(&repo_root, "feat/swapped", None)
                .expect("create")
                .path;
            let git_dir = registered_git_dir(&repo_root, &path).expect("its git directory");
            let checkout = KnownFolder::at(&path).expect("the checkout");
            let files = deletion::files_of(&checkout.real, &git_dir.canonicalize().unwrap());
            let files = files.expect("its files");
            let aside = tmp.path().join("aside");
            std::fs::rename(&path, &aside).expect("move it aside");
            let other = tmp.path().join("other");
            let real = if is_a_link { &other } else { &path };
            std::fs::create_dir(real).expect("another folder");
            std::fs::copy(aside.join(".git"), real.join(".git")).expect("the same .git file");
            std::fs::write(real.join("keep.txt"), "x").expect("a file to keep");
            if is_a_link {
                paneflow_home::links::link_directory(&other, &path).expect("a link");
            }

            let refused = delete_checkout(&checkout, &git_dir, &files, &repo_root);

            assert!(refused.is_err(), "{refused:?}");
            assert!(real.join("keep.txt").is_file());
            assert!(aside.join("README.md").is_file());
            assert!(git_dir.is_dir());
            if is_a_link {
                assert!(snapshot_and_remove(&repo_root, &path).is_err());
                assert!(real.join("keep.txt").is_file());
            }
        }
    }

    #[test]
    fn a_created_checkout_is_clean_and_removable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);

        let path = create_branch_checkout(&repo_root, "feat/clean", None)
            .expect("create")
            .path;
        assert_eq!(path, worktree_dir(&repo_root, "feat/clean"));
        assert!(has_owner_marker(&path));
        assert!(
            !legacy_owner_marker_path(&path).exists(),
            "nothing of Paneflow may sit inside the checkout"
        );
        assert_eq!(
            is_clean(&path),
            Ok(true),
            "a fresh checkout must be clean, or teardown and removal never fire"
        );
        assert_eq!(remove_worktree(&repo_root, &path), Ok(()));
        assert!(!path.exists());
        assert!(
            branch_exists(&repo_root, "feat/clean").unwrap(),
            "removing the checkout never deletes the branch"
        );
    }

    #[test]
    fn a_real_checkout_plans_a_hashed_path_when_the_slug_is_claimed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);

        let claimed = "feat/a+b";
        let colliding = "feat/a-b";
        let claimed_path = worktree_dir(&repo_root, claimed);
        assert_eq!(claimed_path, worktree_dir(&repo_root, colliding));
        std::fs::create_dir_all(claimed_path.parent().expect("worktree parent"))
            .expect("parent dir");
        fixture::run(
            &repo_root,
            &[
                "worktree",
                "add",
                claimed_path.to_str().expect("utf8 path"),
                "-b",
                claimed,
            ],
        );
        let entries = list_worktrees(&repo_root).expect("list");

        assert_eq!(
            plan_branch_checkout(&entries, &repo_root, colliding),
            Ok(BranchCheckout::Create(worktree_dir_hashed(
                &repo_root, colliding
            ))),
            "a slug git already parked another branch on falls back to the hashed dir"
        );
        assert_eq!(
            plan_branch_checkout(&entries, &repo_root, claimed),
            Ok(BranchCheckout::Existing(claimed_path)),
            "a checked-out branch is reused, never recreated"
        );
    }

    #[test]
    fn a_new_branch_starts_from_the_requested_base() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        fixture::run(&repo_root, &["branch", "develop"]);
        std::fs::write(repo_root.join("main-only.txt"), "x\n").expect("file");
        fixture::run(&repo_root, &["add", "main-only.txt"]);
        fixture::run(
            &repo_root,
            &[
                "-c",
                "user.email=paneflow@example.com",
                "-c",
                "user.name=Paneflow",
                "commit",
                "-q",
                "-m",
                "main moves on",
            ],
        );

        let prepared = create_branch_checkout(&repo_root, "feat/from-develop", Some("develop"))
            .expect("create");
        assert!(prepared.created);
        let path = prepared.path;
        assert!(
            !path.join("main-only.txt").exists(),
            "the branch forked from develop, not from HEAD"
        );

        let again = create_branch_checkout(&repo_root, "feat/from-develop", Some("develop"))
            .expect("an existing branch is checked out, not refused");
        assert_eq!(again.path, path, "the live checkout is reused");
        assert!(!again.created);

        remove_worktree(&repo_root, &path).expect("remove");
        let back = create_branch_checkout(&repo_root, "feat/from-develop", None)
            .expect("a branch without a checkout gets a fresh worktree");
        assert_eq!(back.path, path);
        assert!(back.created);
        assert!(
            !back.path.join("main-only.txt").exists(),
            "the existing branch keeps its own history, the base is ignored"
        );
        assert!(
            create_branch_checkout(&repo_root, "bad name", None)
                .expect_err("space is invalid")
                .contains("not a valid branch name")
        );
    }

    #[test]
    fn copy_env_files_copies_top_level_env_only_and_never_clobbers() {
        let src = tempfile::tempdir().expect("src");
        let dst = tempfile::tempdir().expect("dst");
        std::fs::write(src.path().join(".env"), "A=1").unwrap();
        std::fs::write(src.path().join(".env.local"), "B=2").unwrap();
        std::fs::write(src.path().join("notenv"), "x").unwrap();
        std::fs::create_dir(src.path().join("sub")).unwrap();
        std::fs::write(src.path().join("sub/.env"), "C=3").unwrap();
        std::fs::write(dst.path().join(".env"), "KEEP").unwrap();

        let copied = copy_include_files(src.path(), dst.path()).copied;
        assert_eq!(copied, vec![".env.local".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dst.path().join(".env")).unwrap(),
            "KEEP",
            "existing destination file is never clobbered"
        );
        assert!(dst.path().join(".env.local").exists());
        assert!(!dst.path().join("notenv").exists());
    }

    #[test]
    fn copy_env_files_missing_source_is_silent_empty() {
        let dst = tempfile::tempdir().expect("dst");
        let copied = copy_include_files(Path::new("/nonexistent-paneflow-test"), dst.path());
        assert_eq!(copied, IncludeCopy::default());
    }

    #[test]
    fn worktreeinclude_lists_what_to_copy_and_replaces_the_env_default() {
        let src = tempfile::tempdir().expect("src");
        let dst = tempfile::tempdir().expect("dst");
        std::fs::write(src.path().join(".env"), "A=1").unwrap();
        std::fs::write(src.path().join("secrets.json"), "{}").unwrap();
        std::fs::create_dir_all(src.path().join("config/local")).unwrap();
        std::fs::write(src.path().join("config/local/dev.toml"), "x=1").unwrap();
        std::fs::write(src.path().join("AGENTS.override.md"), "local").unwrap();
        std::fs::write(
            src.path().join(".worktreeinclude"),
            "# ignored files to carry over\nsecrets.json\nconfig/local/\n../escape\n/abs\nmissing.txt\n",
        )
        .unwrap();

        let copied = copy_include_files(src.path(), dst.path()).copied;
        assert_eq!(
            copied,
            vec!["config/local/".to_string(), "secrets.json".to_string()]
        );
        assert!(dst.path().join("config/local/dev.toml").exists());
        assert!(
            !dst.path().join(".env").exists(),
            "an explicit list replaces the .env default"
        );
        assert!(!dst.path().join("AGENTS.override.md").exists());
    }

    #[test]
    fn agents_override_is_carried_over_by_default() {
        let src = tempfile::tempdir().expect("src");
        let dst = tempfile::tempdir().expect("dst");
        std::fs::write(src.path().join("AGENTS.override.md"), "local").unwrap();
        let copied = copy_include_files(src.path(), dst.path()).copied;
        assert_eq!(copied, vec!["AGENTS.override.md".to_string()]);
    }

    fn make_symlink(target: &Path, link: &Path, is_dir: bool) -> bool {
        #[cfg(unix)]
        let made = {
            let _ = is_dir;
            std::os::unix::fs::symlink(target, link)
        };
        #[cfg(windows)]
        let made = if is_dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        made.is_ok()
    }

    #[test]
    fn a_source_swapped_for_a_symlink_after_the_check_is_never_followed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let secret = tmp.path().join("secret.env");
        std::fs::write(&secret, "TOKEN=hunter2").unwrap();
        let checked = tmp.path().join("checked.env");
        std::fs::write(&checked, "PLAIN=1").unwrap();
        let meta = std::fs::symlink_metadata(&checked).unwrap();
        std::fs::remove_file(&checked).unwrap();
        if !make_symlink(&secret, &checked, false) {
            eprintln!(
                "skipped: this account may not create symlinks (Windows needs Developer Mode or an elevated shell)"
            );
            return;
        }
        let dst = tmp.path().join("copied.env");

        assert!(copy_regular_file(&checked, &dst, &meta).is_err());
        assert!(!dst.exists(), "nothing of the link target reaches the copy");
    }

    #[test]
    fn an_included_symlink_is_recreated_as_a_link_never_copied_as_content() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(outside.join("keys")).unwrap();
        std::fs::write(outside.join("secret.env"), "TOKEN=hunter2").unwrap();
        std::fs::write(outside.join("keys").join("id"), "private").unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        std::fs::create_dir_all(src.join("config")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        if !make_symlink(&outside.join("secret.env"), &src.join(".env"), false)
            || !make_symlink(
                &outside.join("keys"),
                &src.join("config").join("keys"),
                true,
            )
        {
            eprintln!(
                "skipped: this account may not create symlinks (Windows needs Developer Mode or an elevated shell)"
            );
            return;
        }
        std::fs::write(src.join(".worktreeinclude"), ".env\nconfig/\n").unwrap();

        let outcome = copy_include_files(&src, &dst);

        assert_eq!(outcome.failures, Vec::<String>::new());
        assert_eq!(
            outcome.copied,
            vec![".env".to_string(), "config/".to_string()]
        );
        for (link, target) in [
            (dst.join(".env"), outside.join("secret.env")),
            (dst.join("config").join("keys"), outside.join("keys")),
        ] {
            let meta = std::fs::symlink_metadata(&link).expect("destination entry");
            assert!(
                meta.file_type().is_symlink(),
                "{} was copied as content",
                link.display()
            );
            assert_eq!(std::fs::read_link(&link).expect("link target"), target);
        }
    }

    #[test]
    fn a_dangling_symlink_at_the_destination_is_never_followed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let victim_dir = tmp.path().join("victim-dir");
        std::fs::create_dir_all(src.join("config")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(&victim_dir).unwrap();
        std::fs::write(src.join(".env"), "A=1").unwrap();
        std::fs::write(src.join("config").join("dev.toml"), "x=1").unwrap();
        if !make_symlink(&tmp.path().join("victim.env"), &dst.join(".env"), false)
            || !make_symlink(&victim_dir, &dst.join("config"), true)
        {
            eprintln!(
                "skipped: this account may not create symlinks (Windows needs Developer Mode or an elevated shell)"
            );
            return;
        }
        std::fs::write(src.join(".worktreeinclude"), ".env\nconfig/dev.toml\n").unwrap();

        let outcome = copy_include_files(&src, &dst);

        assert!(!tmp.path().join("victim.env").exists());
        assert!(
            std::fs::read_dir(&victim_dir).unwrap().next().is_none(),
            "nothing may be written through a symlinked destination directory"
        );
        assert!(outcome.copied.is_empty());
        assert_eq!(outcome.failures.len(), 1, "{:?}", outcome.failures);
        assert!(outcome.failures[0].contains("config/dev.toml"));
    }

    #[test]
    fn a_directory_symlink_loop_is_copied_once_as_a_link() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        std::fs::create_dir_all(src.join("cache")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("cache").join("data"), "d").unwrap();
        if !make_symlink(&src.join("cache"), &src.join("cache").join("again"), true) {
            eprintln!(
                "skipped: this account may not create symlinks (Windows needs Developer Mode or an elevated shell)"
            );
            return;
        }
        std::fs::write(src.join(".worktreeinclude"), "cache/\n").unwrap();

        let outcome = copy_include_files(&src, &dst);

        assert_eq!(outcome.copied, vec!["cache/".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dst.join("cache").join("data")).unwrap(),
            "d"
        );
        assert!(
            std::fs::symlink_metadata(dst.join("cache").join("again"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn a_copy_that_fails_mid_file_removes_the_partial_file() {
        struct FailsAfterOneChunk(bool);
        impl std::io::Read for FailsAfterOneChunk {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if std::mem::replace(&mut self.0, true) {
                    return Err(std::io::Error::other("device vanished"));
                }
                let n = buf.len().min(1024);
                buf[..n].fill(b'x');
                Ok(n)
            }
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let dst = tmp.path().join("partial.bin");
        let permissions = std::fs::metadata(tmp.path()).unwrap().permissions();

        let result = copy_into_new_file(&mut FailsAfterOneChunk(false), &dst, permissions);

        assert!(result.is_err());
        assert!(!dst.exists(), "the partial file must be removed");
    }

    #[test]
    fn an_include_that_cannot_be_copied_is_reported_by_the_created_checkout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let blocked = repo_root.join("blocked.env");
        std::fs::write(&blocked, "TOKEN=1").unwrap();
        std::fs::write(repo_root.join(".worktreeinclude"), "blocked.env\n").unwrap();
        #[cfg(windows)]
        let _exclusive = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&blocked)
                .expect("exclusive handle")
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&blocked).is_ok() {
                eprintln!("skipped: this account can read a file with mode 000, as root can");
                return;
            }
        }

        let prepared = create_branch_checkout(&repo_root, "feat/include", None).expect("created");

        assert_eq!(prepared.include_failures.len(), 1, "{prepared:?}");
        assert!(prepared.include_failures[0].contains("blocked.env"));
        assert!(!prepared.path.join("blocked.env").exists());
    }

    #[test]
    fn parse_worktree_include_rejects_escapes() {
        assert_eq!(
            parse_worktree_include("a\n# c\n\n./b/c\n../x\n/etc/passwd\n"),
            vec!["a".to_string(), "b/c".to_string()]
        );
    }

    #[test]
    fn parse_snapshot_refs_reads_trailers_newest_first() {
        let out = "refs/paneflow/snapshots/feat-x-100\0aaaa\0Paneflow-Path: /w/feat-x\nPaneflow-Branch: feat/x\nPaneflow-Head: 1111\nPaneflow-Taken-At: 100\n\u{1}\nrefs/paneflow/snapshots/dev-200\0bbbb\0Paneflow-Path: /w/dev-2\nPaneflow-Branch: \nPaneflow-Head: 2222\nPaneflow-Taken-At: 200\n\u{1}\n";
        let snaps = parse_snapshot_refs(out);
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].reference, "refs/paneflow/snapshots/dev-200");
        assert_eq!(snaps[0].branch, None, "a detached snapshot has no branch");
        assert_eq!(snaps[0].label(), "dev-2");
        assert_eq!(snaps[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(snaps[1].path, PathBuf::from("/w/feat-x"));
        assert_eq!(snaps[1].head, "1111");
    }

    #[test]
    fn a_removal_is_retried_while_the_checkout_is_still_held() {
        let mut calls = 0;
        let outcome = retry_while_held(4, Duration::ZERO, || {
            calls += 1;
            if calls < 3 {
                Err("held by another process".to_string())
            } else {
                Ok(())
            }
        });

        assert_eq!(outcome, Ok(()), "a released checkout is removed");
        assert_eq!(calls, 3, "no attempt is made once it succeeds");
    }

    #[test]
    fn a_removal_that_never_frees_reports_the_last_error() {
        let mut calls = 0;
        let outcome = retry_while_held(3, Duration::ZERO, || {
            calls += 1;
            Err(format!("attempt {calls} refused"))
        });

        assert_eq!(calls, 3, "every attempt is spent");
        assert_eq!(outcome, Err("attempt 3 refused".to_string()));
    }

    #[test]
    fn a_snapshot_returns_to_its_original_path_after_the_root_moves() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let path = create_branch_checkout(&repo_root, "feat/moved", None)
            .expect("create")
            .path;
        std::fs::write(path.join("README.md"), "edited\n").expect("tracked edit");
        let snapshot = snapshot_and_remove(&repo_root, &path)
            .expect("remove")
            .expect("a dirty worktree leaves a snapshot");

        let moved_root = tmp.path().join("relocated-worktrees");
        set_worktrees_root(Some(moved_root.clone()));

        let restored = restore_snapshot(&repo_root, &snapshot).expect("restore");
        assert_eq!(
            restored, path,
            "a snapshot taken under the previous root comes back where it was"
        );
        assert!(
            !restored.starts_with(&moved_root),
            "restoring must not relocate the work under the new root"
        );
        assert_eq!(
            std::fs::read_to_string(restored.join("README.md")).expect("tracked"),
            "edited\n"
        );
    }

    #[test]
    fn a_snapshot_path_outside_the_paneflow_shape_is_not_trusted() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        let branch = "feat/forged";

        assert!(
            !has_paneflow_worktree_shape(repo_root.as_path(), branch, &tmp.path().join("anywhere")),
            "a path the trailer invented is refused"
        );
        assert!(
            !has_paneflow_worktree_shape(
                repo_root.as_path(),
                branch,
                Path::new("repo-1234abcd/feat-forged")
            ),
            "a relative path is refused"
        );
        assert!(
            has_paneflow_worktree_shape(
                repo_root.as_path(),
                branch,
                &tmp.path()
                    .join("elsewhere")
                    .join(
                        worktree_dir(&repo_root, branch)
                            .parent()
                            .and_then(Path::file_name)
                            .expect("repo dir name")
                    )
                    .join("feat-forged")
            ),
            "the same repository and branch under another root is accepted"
        );
    }

    #[test]
    fn a_dirty_worktree_is_snapshotted_removed_and_restored_intact() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let path = create_branch_checkout(&repo_root, "feat/snap", None)
            .expect("create")
            .path;
        std::fs::write(path.join("README.md"), "edited\n").expect("tracked edit");
        std::fs::write(path.join("notes.txt"), "untracked\n").expect("untracked file");
        assert_eq!(is_clean(&path), Ok(false));

        let snapshot = snapshot_and_remove(&repo_root, &path)
            .expect("remove")
            .expect("a dirty worktree leaves a snapshot");
        assert!(!path.exists());
        assert_eq!(snapshot.branch.as_deref(), Some("feat/snap"));
        assert!(branch_exists(&repo_root, "feat/snap").unwrap());
        let listed = list_snapshots(&repo_root).expect("list");
        assert_eq!(listed, vec![snapshot.clone()]);

        let restored = restore_snapshot(&repo_root, &snapshot).expect("restore");
        assert_eq!(restored, path, "the original Paneflow path is reused");
        assert_eq!(
            std::fs::read_to_string(restored.join("README.md")).expect("tracked"),
            "edited\n"
        );
        assert_eq!(
            std::fs::read_to_string(restored.join("notes.txt")).expect("untracked"),
            "untracked\n"
        );
        assert_eq!(
            is_clean(&restored),
            Ok(false),
            "changes come back uncommitted"
        );
        assert_eq!(current_branch(&restored).as_deref(), Some("feat/snap"));
        assert!(has_owner_marker(&restored));
        assert!(
            list_snapshots(&repo_root).expect("list").is_empty(),
            "a restored snapshot is consumed"
        );

        let clean = create_branch_checkout(&repo_root, "feat/clean", None)
            .expect("create")
            .path;
        let repo_dir = clean.parent().expect("repo dir").to_path_buf();
        assert_eq!(
            snapshot_and_remove(&repo_root, &clean).expect("remove"),
            None,
            "a clean worktree needs no snapshot"
        );
        assert!(repo_dir.exists(), "feat/snap still lives there");
        snapshot_and_remove(&repo_root, &restored).expect("remove the last one");
        assert!(
            !repo_dir.exists(),
            "the per-repository directory goes with its last worktree"
        );
    }

    struct KeptFromDeletion {
        #[cfg(windows)]
        _file: std::fs::File,
        #[cfg(unix)]
        folder: PathBuf,
    }

    impl KeptFromDeletion {
        fn inside(folder: &Path) -> Self {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                const SHARED_FOR_DELETION_ONLY: u32 = 4;
                let mut opening = std::fs::OpenOptions::new();
                opening.read(true).share_mode(SHARED_FOR_DELETION_ONLY);
                Self {
                    _file: opening.open(folder.join("file")).expect("held"),
                }
            }
            #[cfg(unix)]
            {
                let is_checked_out = |folder: &&Path| folder.join(".git").exists();
                let checkout = folder.ancestors().filter(is_checked_out).last();
                let folder = checkout.and_then(Path::parent).expect("a worktree");
                set_mode(folder, 0o500);
                Self {
                    folder: folder.to_path_buf(),
                }
            }
        }
    }

    #[cfg(unix)]
    impl Drop for KeptFromDeletion {
        fn drop(&mut self) {
            set_mode(&self.folder, 0o700);
        }
    }

    #[cfg(unix)]
    fn set_mode(folder: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[derive(Clone, Copy, Debug)]
    enum Leaves {
        BeforeGitignore,
        AfterGitignore,
    }

    fn folder_the_disk_lists_so_that_it(leaves: Leaves, parent: &Path, gitignore: &str) -> PathBuf {
        let rules = parent.join(".gitignore");
        for at in 0..256 {
            let name = format!("{}held-{at}", if at % 2 == 0 { "!" } else { "" });
            let folder = parent.join(&name);
            let _ = std::fs::remove_file(&rules);
            if at % 4 < 2 {
                std::fs::create_dir(&folder).unwrap();
            }
            std::fs::write(&rules, gitignore).unwrap();
            if at % 4 >= 2 {
                std::fs::create_dir(&folder).unwrap();
            }
            let listed: Vec<_> = std::fs::read_dir(parent)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            let place = |path: &Path| listed.iter().position(|listed| listed == path);
            let is_reached_from_the_end_after_the_rules = place(&folder) < place(&rules);
            if is_reached_from_the_end_after_the_rules == matches!(leaves, Leaves::AfterGitignore) {
                std::fs::write(folder.join("file"), "held\n").unwrap();
                return folder;
            }
            std::fs::remove_dir(&folder).unwrap();
        }
        panic!("the disk lists no folder where the test needs it");
    }

    #[test]
    fn repeated_removals_save_the_same_work_once_and_the_last_snapshot_holds_all_of_it() {
        save_the_same_work_once(Leaves::AfterGitignore);
    }

    #[test]
    fn repeated_removals_that_reach_the_gitignore_last_save_the_same_work_once() {
        save_the_same_work_once(Leaves::BeforeGitignore);
    }

    fn save_the_same_work_once(leaves: Leaves) {
        let work = WorkInProgress::on_its_branch();
        let folder = folder_the_disk_lists_so_that_it(leaves, &work.path, "*held-*/\n");
        for at in 0..20 {
            std::fs::write(work.path.join(format!("draft-{at}")), "draft\n").unwrap();
        }
        let refused = || {
            let held = KeptFromDeletion::inside(&folder);
            snapshot_and_remove(&work.repo_root, &work.path).expect_err("a file is held");
            drop(held);
            list_snapshots(&work.repo_root).expect("list")
        };

        let first = refused();
        assert_eq!(first.len(), 1, "{leaves:?}");
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(1_100));
            assert_eq!(refused(), first, "{leaves:?}");
        }
        std::fs::write(work.path.join("later.txt"), "later\n").unwrap();
        std::thread::sleep(Duration::from_millis(1_100));
        assert_eq!(refused().len(), 2);

        let last = work.remove();
        assert_eq!(list_snapshots(&work.repo_root).expect("list").len(), 2);
        assert_eq!(
            restore_snapshot(&work.repo_root, &last),
            Ok(work.path.clone())
        );
        work.is_whole("the last snapshot is restored");
        for at in 0..20 {
            assert!(work.path.join(format!("draft-{at}")).is_file(), "{at}");
        }
        assert!(work.path.join("later.txt").is_file());
    }

    #[test]
    fn a_file_deleted_after_a_worktree_is_used_again_stays_out_of_its_next_snapshot() {
        let work = WorkInProgress::on_its_branch();
        std::fs::create_dir(work.path.join("held")).unwrap();
        std::fs::write(work.path.join(".gitignore"), "held/\n").unwrap();
        std::fs::write(work.path.join("held/file"), "held\n").unwrap();
        let held = KeptFromDeletion::inside(&work.path.join("held"));
        snapshot_and_remove(&work.repo_root, &work.path).expect_err("a file is held");
        drop(held);

        let _ = std::fs::remove_file(work.path.join("notes.txt"));
        std::fs::write(work.path.join("later.txt"), "later\n").unwrap();
        let snapshot = work.remove();

        let list = ["ls-tree", "-r", "--name-only", &snapshot.commit];
        let listed = crate::fixture::run(&work.repo_root, &list);
        assert!(listed.contains("later.txt"), "{listed}");
        assert!(!listed.contains("notes.txt"), "{listed}");
    }

    #[test]
    fn a_clean_worktree_on_a_branch_without_a_commit_is_removed() {
        let work = WorkInProgress::on_its_branch();
        crate::fixture::run(&work.path, &["reset", "-q", "--hard"]);
        crate::fixture::run(&work.path, &["clean", "-q", "-fd"]);
        crate::fixture::run(&work.path, &["switch", "-q", "--orphan", "empty"]);
        let reflog = [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "logs/HEAD",
        ];
        let reflog = crate::fixture::run(&work.path, &reflog);
        std::fs::remove_file(reflog.trim()).unwrap();

        assert_eq!(snapshot_and_remove(&work.repo_root, &work.path), Ok(None));
        assert!(!work.path.exists());
    }

    #[test]
    fn a_clean_worktree_removed_in_two_times_leaves_no_snapshot_of_missing_files() {
        for leaves in [Leaves::BeforeGitignore, Leaves::AfterGitignore] {
            let work = WorkInProgress::on_its_branch();
            let folder = folder_the_disk_lists_so_that_it(leaves, &work.path, "*held-*/\n");
            commit_all_and_remove_in_two_times(&work, &folder, leaves);
        }
    }

    #[test]
    fn a_clean_worktree_with_a_folder_that_ignores_itself_leaves_no_snapshot() {
        for leaves in [Leaves::BeforeGitignore, Leaves::AfterGitignore] {
            let work = WorkInProgress::on_its_branch();
            let environment = work.path.join("environment");
            std::fs::create_dir(&environment).unwrap();
            let folder = folder_the_disk_lists_so_that_it(leaves, &environment, "*\n");
            commit_all_and_remove_in_two_times(&work, &folder, leaves);
        }
    }

    fn commit_all_and_remove_in_two_times(work: &WorkInProgress, folder: &Path, leaves: Leaves) {
        crate::fixture::run(&work.path, &["add", "-A"]);
        crate::fixture::run(&work.path, &["commit", "-q", "--no-verify", "-m", "all"]);
        let held = KeptFromDeletion::inside(folder);
        snapshot_and_remove(&work.repo_root, &work.path).expect_err("a file is held");
        drop(held);

        let removed = snapshot_and_remove(&work.repo_root, &work.path);
        assert_eq!(removed, Ok(None), "{leaves:?}");
        assert!(!work.path.exists());
        assert_eq!(list_snapshots(&work.repo_root), Ok(Vec::new()));
    }

    #[test]
    fn work_done_between_two_removals_is_saved_where_a_folder_asks_git_to_see_it() {
        for leaves in [Leaves::BeforeGitignore, Leaves::AfterGitignore] {
            let work = WorkInProgress::on_its_branch();
            let excluded = work.repo_root.join(".git/info/exclude");
            std::fs::create_dir_all(excluded.parent().unwrap()).unwrap();
            std::fs::write(excluded, "*.log\n").unwrap();
            let results = work.path.join("results");
            std::fs::create_dir(&results).unwrap();
            let folder =
                folder_the_disk_lists_so_that_it(leaves, &results, "*held-*/\n!kept.log\n");
            std::fs::write(results.join("kept.log"), "first\n").unwrap();
            let held = KeptFromDeletion::inside(&folder);
            snapshot_and_remove(&work.repo_root, &work.path).expect_err("a file is held");
            drop(held);
            std::fs::write(results.join("kept.log"), "second\n").unwrap();

            let last = work.remove();

            let saved = format!("{}:results/kept.log", last.commit);
            let saved = crate::fixture::run(&work.repo_root, &["show", &saved]);
            assert_eq!(saved, "second\n", "{leaves:?}");
        }
    }

    struct WorkInProgress {
        _tmp: tempfile::TempDir,
        _root: test_support::RootGuard,
        repo_root: PathBuf,
        path: PathBuf,
    }

    impl WorkInProgress {
        fn on_its_branch() -> Self {
            let tmp = tempfile::tempdir().expect("tempdir");
            let root = test_support::scoped_root(tmp.path().join("worktrees"));
            let repo_root = tmp.path().join("repo");
            init_test_repo(&repo_root);
            let path = create_branch_checkout(&repo_root, "feat/slow", None)
                .expect("create")
                .path;
            std::fs::write(path.join("README.md"), "staged\n").expect("staged edit");
            crate::fixture::run(&path, &["add", "README.md"]);
            std::fs::write(path.join("README.md"), "edited\n").expect("tracked edit");
            std::fs::write(path.join("notes.txt"), "untracked\n").expect("untracked file");
            Self {
                _tmp: tmp,
                _root: root,
                repo_root,
                path,
            }
        }

        fn is_whole(&self, when: &str) {
            let read = |name: &str| std::fs::read_to_string(self.path.join(name)).ok();
            assert_eq!(read("README.md").as_deref(), Some("edited\n"), "{when}");
            assert_eq!(read("notes.txt").as_deref(), Some("untracked\n"), "{when}");
            let staged = crate::fixture::run(&self.path, &["show", ":README.md"]);
            assert_eq!(staged, "staged\n", "{when}");
            let branch = current_branch(&self.path);
            assert_eq!(branch.as_deref(), Some("feat/slow"), "{when}");
        }

        fn remove(&self) -> Snapshot {
            snapshot_and_remove(&self.repo_root, &self.path)
                .expect("remove")
                .expect("a dirty worktree leaves a snapshot")
        }

        fn when_one_call_is_slow<T>(
            &self,
            answered: usize,
            act: impl FnOnce() -> Result<T, String>,
        ) -> Option<Result<T, String>> {
            let slow = crate::command::OutOfTime::once_after(answered);
            let outcome = act();
            slow.has_struck().then_some(outcome)
        }
    }

    #[test]
    fn a_slow_git_call_during_a_restore_loses_neither_the_work_nor_the_snapshot() {
        let work = WorkInProgress::on_its_branch();
        let mut snapshot = work.remove();
        for answered in 0.. {
            let restore = || restore_snapshot(&work.repo_root, &snapshot);
            let Some(restored) = work.when_one_call_is_slow(answered, restore) else {
                break;
            };
            let when = format!("slow after {answered} calls: {restored:?}");
            if restored.is_ok() {
                work.is_whole(&when);
                snapshot = work.remove();
            } else {
                let kept = list_snapshots(&work.repo_root).expect("list");
                assert!(kept.contains(&snapshot), "{when}");
            }
        }
        work.is_whole("no call was slow");
    }

    #[test]
    fn a_slow_git_call_during_a_removal_loses_none_of_the_work() {
        let work = WorkInProgress::on_its_branch();
        for answered in 0.. {
            let remove = || snapshot_and_remove(&work.repo_root, &work.path);
            let Some(removed) = work.when_one_call_is_slow(answered, remove) else {
                break;
            };
            let when = format!("slow after {answered} calls: {removed:?}");
            if let Ok(snapshot) = removed {
                let snapshot = snapshot.expect(&when);
                restore_snapshot(&work.repo_root, &snapshot).expect(&when);
            }
            work.is_whole(&when);
        }
        assert!(!work.path.exists());
    }

    #[test]
    fn an_untracked_file_hidden_by_the_repo_config_is_snapshotted_before_teardown() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        fixture::run(&repo_root, &["config", "status.showUntrackedFiles", "no"]);
        let path = create_branch_checkout(&repo_root, "feat/hidden", None)
            .expect("create")
            .path;
        std::fs::create_dir_all(path.join("src")).expect("src dir");
        std::fs::write(path.join("src").join("agent.rs"), "fn main() {}\n").expect("untracked");
        assert_eq!(is_clean(&path), Ok(false));

        let kept = teardown_all(vec![ManagedWorktree {
            path: path.clone(),
            repo_root: repo_root.clone(),
            branch: "feat/hidden".to_string(),
            teardown: TeardownPolicy::Auto,
        }]);

        assert!(kept.messages.is_empty(), "{kept:?}");
        assert_eq!(kept.removed, std::slice::from_ref(&path));
        assert!(!path.exists());
        let snapshots = list_snapshots(&repo_root).expect("list");
        assert_eq!(snapshots.len(), 1, "the teardown wrote a snapshot");
        assert_eq!(
            run_git(
                &repo_root,
                &["show", &format!("{}:src/agent.rs", snapshots[0].commit)],
                GIT_DEADLINE,
            )
            .as_deref(),
            Ok("fn main() {}")
        );
    }

    #[test]
    fn a_snapshot_whose_git_add_floods_stderr_still_succeeds() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        fixture::run(&repo_root, &["config", "core.autocrlf", "true"]);
        let path = create_branch_checkout(&repo_root, "feat/loud", None)
            .expect("create")
            .path;
        for i in 0..1200 {
            std::fs::write(path.join(format!("agent-output-{i:04}.txt")), "line\n")
                .expect("untracked file");
        }

        let snapshot = snapshot_worktree(&repo_root, &path, &path, &[], false)
            .expect("stderr warnings past 64 KiB must not fail the snapshot")
            .expect("the untracked files are saved");

        assert_eq!(
            probe_git(
                &repo_root,
                &[
                    "show",
                    &format!("{}:agent-output-1199.txt", snapshot.commit)
                ],
                GIT_DEADLINE,
            )
            .as_deref(),
            Ok("line")
        );
    }

    #[test]
    fn a_submodule_ignored_by_config_still_makes_the_checkout_dirty() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sub_origin = tmp.path().join("sub-origin");
        let repo_root = tmp.path().join("repo");
        init_test_repo(&sub_origin);
        init_test_repo(&repo_root);
        let origin = sub_origin.to_string_lossy().into_owned();
        fixture::run(
            &repo_root,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &origin,
                "sub",
            ],
        );
        fixture::run(
            &repo_root,
            &[
                "-c",
                "user.email=paneflow@example.com",
                "-c",
                "user.name=Paneflow",
                "commit",
                "-q",
                "-m",
                "add sub",
            ],
        );
        fixture::run(&repo_root, &["config", "submodule.sub.ignore", "all"]);
        assert_eq!(is_clean(&repo_root), Ok(true));

        std::fs::write(repo_root.join("sub").join("README.md"), "changed\n").expect("edit");

        assert_eq!(is_clean(&repo_root), Ok(false));
    }

    #[test]
    fn a_recently_used_worktree_whose_folder_moved_survives_the_restore_prune() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let path = create_branch_checkout(&repo_root, "feat/moved", None)
            .expect("create")
            .path;
        std::fs::rename(&path, tmp.path().join("moved-away")).expect("move the checkout");

        prune(&repo_root).expect("prune");

        let listed = run_git(
            &repo_root,
            &["worktree", "list", "--porcelain"],
            GIT_DEADLINE,
        )
        .expect("list");
        assert!(
            listed.contains("branch refs/heads/feat/moved"),
            "the entry of a worktree used today is kept: {listed}"
        );
    }

    #[test]
    fn a_status_that_fails_cancels_the_teardown_instead_of_reading_clean() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let outside = tmp.path().join("not-a-repo");
        std::fs::create_dir_all(&outside).expect("plain dir");
        assert!(is_clean(&outside).is_err(), "no repository is not clean");

        let path = create_branch_checkout(&repo_root, "feat/corrupt", None)
            .expect("create")
            .path;
        let index = worktree_git_dir(&path).expect("git dir").join("index");
        std::fs::write(&index, b"not an index").expect("corrupt the index");
        assert!(is_clean(&path).is_err());

        let kept = teardown_all(vec![ManagedWorktree {
            path: path.clone(),
            repo_root: repo_root.clone(),
            branch: "feat/corrupt".to_string(),
            teardown: TeardownPolicy::Auto,
        }]);

        assert!(path.exists(), "a failed status never removes the checkout");
        assert_eq!(kept.messages.len(), 1);
        assert!(kept.messages[0].starts_with(&format!("{} was kept", path.display())));
        assert_eq!(kept.kept.len(), 1, "the kept worktree is handed back");
        assert!(kept.removed.is_empty());
    }

    #[test]
    fn switching_the_checkout_creates_reuses_or_detaches_without_a_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        let before = list_worktrees(&repo_root).expect("list").len();

        switch_checkout(&repo_root, "feat/local", None).expect("create in place");
        assert_eq!(current_branch(&repo_root).as_deref(), Some("feat/local"));
        assert!(branch_exists(&repo_root, "feat/local").unwrap());

        std::fs::write(repo_root.join("wip.txt"), "wip\n").expect("dirty file");
        switch_checkout(&repo_root, "main", None).expect("existing branch carries the change");
        assert_eq!(current_branch(&repo_root).as_deref(), Some("main"));
        assert!(repo_root.join("wip.txt").exists());

        switch_checkout(&repo_root, "", Some("feat/local")).expect("detach at the base");
        assert_eq!(current_branch(&repo_root), None, "detached HEAD");
        assert!(
            switch_checkout(&repo_root, "bad name", None)
                .expect_err("space is invalid")
                .contains("not a valid branch name")
        );
        assert_eq!(
            list_worktrees(&repo_root).expect("list").len(),
            before,
            "switching never adds a worktree"
        );
    }

    #[test]
    fn a_detached_checkout_starts_at_the_base_and_can_be_named_later() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _root = test_support::scoped_root(tmp.path().join("worktrees"));
        let repo_root = tmp.path().join("repo");
        init_test_repo(&repo_root);
        fixture::run(&repo_root, &["branch", "develop"]);

        let path = create_detached_checkout(&repo_root, Some("develop"))
            .expect("detached")
            .path;
        let sha = resolve_base_commit(&repo_root, Some("develop")).expect("sha");
        assert_eq!(
            path,
            worktree_dir(&repo_root, &detached_checkout_label(Some("develop"), &sha))
        );
        let entries = list_worktrees(&repo_root).expect("list");
        let entry = entries.iter().find(|e| e.path == path).expect("registered");
        assert_eq!(entry.branch, None, "detached, no branch yet");
        assert!(has_owner_marker(&path));
        assert_eq!(is_clean(&path), Ok(true));

        let second = create_detached_checkout(&repo_root, Some("develop"))
            .expect("a second detached checkout from the same base gets its own dir")
            .path;
        assert_ne!(second, path);
        assert_eq!(list_worktrees(&repo_root).expect("list").len(), 3);

        create_branch_here(&repo_root, &path, "feat/named-later").expect("branch here");
        let entries = list_worktrees(&repo_root).expect("list");
        let entry = entries.iter().find(|e| e.path == path).expect("registered");
        assert_eq!(entry.branch.as_deref(), Some("feat/named-later"));
        assert!(
            create_branch_here(&repo_root, &path, "feat/named-later")
                .expect_err("existing name refused")
                .contains("already exists")
        );
    }

    #[test]
    fn a_detached_checkout_is_named_by_what_distinguishes_it() {
        let repo = Path::new("/home/u/dev/paneflow");
        assert_eq!(
            checkout_label(Some("feat/login"), Path::new("/wt/feat-login"), repo),
            "feat/login"
        );
        assert_eq!(
            checkout_label(
                None,
                Path::new("/home/u/dev/worktrees/paneflow/poplar-plume/paneflow"),
                repo
            ),
            "poplar-plume"
        );
        assert_eq!(
            checkout_label(None, Path::new("/wt/hotfix-42"), repo),
            "hotfix-42"
        );
        assert_eq!(
            checkout_label(Some(""), Path::new("/wt/hotfix-42"), repo),
            "hotfix-42"
        );
    }

    fn worktree_of(repo: &Path, name: &str, marked: bool) -> PathBuf {
        let admin = repo.join(".git").join("worktrees").join(name);
        std::fs::create_dir_all(&admin).unwrap();
        let path = repo.parent().unwrap().join(format!("wt-{name}"));
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", path.join(".git").display()),
        )
        .unwrap();
        if marked {
            std::fs::write(admin.join(OWNER_MARKER_FILE), "owner=paneflow\n").unwrap();
        }
        path
    }

    #[test]
    fn only_a_marked_worktree_of_the_repository_is_a_record() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let owned = worktree_of(&repo, "feat", true);
        let foreign = worktree_of(&repo, "other", false);
        let found = record(
            owned.to_str().unwrap(),
            repo.to_str().unwrap(),
            " feat ",
            "bogus",
        )
        .expect("a Paneflow worktree");
        assert_eq!(found.branch, "feat");
        assert_eq!(found.teardown, "keep");
        assert_eq!(
            record(
                foreign.to_str().unwrap(),
                repo.to_str().unwrap(),
                "other",
                "auto"
            ),
            None
        );
        assert_eq!(
            record("relative", repo.to_str().unwrap(), "feat", "auto"),
            None
        );
        assert_eq!(
            record(
                owned.to_str().unwrap(),
                repo.to_str().unwrap(),
                "///",
                "auto"
            ),
            None
        );
    }

    #[test]
    fn a_legacy_marker_in_the_checkout_moves_to_the_git_dir() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let path = worktree_of(&repo, "old", false);
        std::fs::write(path.join(LEGACY_OWNER_MARKER_FILE), "owner=paneflow\n").unwrap();
        assert!(
            record(
                path.to_str().unwrap(),
                repo.to_str().unwrap(),
                "old",
                "auto"
            )
            .is_some()
        );
        assert!(!path.join(LEGACY_OWNER_MARKER_FILE).exists());
        assert!(has_owner_marker(&path));
    }
}
