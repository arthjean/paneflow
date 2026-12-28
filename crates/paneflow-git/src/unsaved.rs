use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::command::{GitProfile, git};
use crate::hardening::{SANDBOX_REACHES_IT, TrackedNames, ignored_among};
use crate::pointers::{cannot_read, folder_entries, is_there};
use crate::saved_files::{Inside, hides_files, name_to_compare, one_per_path};
use crate::snapshot::{IndexSnapshot, remaining};
use crate::status::{StatusOptions, StatusScope, UntrackedFiles};
use crate::submodules::{
    DIRT_PROBE_OUTPUT_CAP, IgnoreSubmodules, checked_out_git_dir, leads_out_of,
    refuse_deeper_nesting,
};
use crate::work_tree::readable;
use crate::worktree_content::path_from_bytes;

const REFLOG_CAP: u64 = 16 * 1024 * 1024;

const CLONE_WRITES_WITHIN: u64 = 5;

const REPOSITORIES_AT_ONCE: usize = 8;

const ADVICE: &str = "A snapshot cannot save that, and the removal would delete it. Commit and \
                      push, or move, what you want to keep. If you do not need a folder named \
                      here, deleting it is enough, together with the folder it is kept in when \
                      one is named. Then try again";

const WHERE_COMMITS_HIDE: &str = "Such a commit can be on a branch, on a tag, in a stash, or only in \
                                  the reflog, even one you replaced. If the remote holds it, prove \
                                  it in that folder with: git fetch --unshallow (in a shallow \
                                  clone), or, for a tag: git fetch origin \
                                  \"+refs/tags/*:refs/remotes/origin/tags/*\"";

pub(crate) struct Removed<'a> {
    pub checkout: &'a Path,
    pub git_dir: &'a Path,
    pub left_out: &'a [String],
    pub restricted: bool,
}

pub(crate) fn refuse_what_no_snapshot_saves(
    removed: &Removed<'_>,
    patience: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + patience;
    let checkout = removed.checkout;
    let found = OnDisk::below(checkout, deadline)?;
    for repository in &found.repositories {
        repository_of(repository)?;
    }
    let index = IndexSnapshot::take(checkout, deadline)?;
    let mut inside = Inside::of(checkout, removed.left_out, removed.restricted)?;
    let mut submodules = Submodules {
        checkout,
        by_name: BTreeMap::new(),
    };
    let mut unsaved = Vec::new();
    for entry in one_per_path(index.entries()).filter(|entry| entry.is_gitlink()) {
        if inside.holds(&entry.path)?
            && let Some(work) = submodules.unsaved_work(checkout, &entry.path, 0, deadline)?
        {
            unsaved.push(format!("the submodule {work}"));
        }
    }
    unsaved.extend(submodules.no_longer_checked_out(
        removed.git_dir,
        removed.restricted,
        deadline,
    )?);
    let ignored = Ignored::among(&found, removed, &submodules)?;
    let mut to_look_into = Vec::new();
    for folder in &found.repositories {
        let name = name_in(checkout, folder);
        if submodules.contain(&name) {
            continue;
        }
        let Some(git_dir) = repository_of(folder)? else {
            continue;
        };
        let shown = readable(&name);
        let shared = shared_directory_of(&git_dir);
        if shared.is_some() && shared == shared_directory_of(removed.git_dir) {
            unsaved.push(format!(
                "{shown} is another worktree of this repository, which git worktree remove would \
                 take away first"
            ));
        } else if !ignored.holds(folder) {
            unsaved.push(format!("{shown} is a Git repository of its own"));
        } else {
            let history = if shared.is_some() {
                History::SharedWithAnotherFolder
            } else {
                History::DeletedWithIt
            };
            to_look_into.push(Repository {
                folder,
                git_dir,
                shown,
                history,
            });
        }
    }
    for folder in found.bare.iter().filter(|folder| ignored.holds(folder)) {
        to_look_into.push(Repository {
            folder,
            git_dir: folder.clone(),
            shown: readable(&name_in(checkout, folder)),
            history: History::Bare,
        });
    }
    for work in unsaved_in_each(&to_look_into, deadline)? {
        unsaved.push(format!("the Git repository {work}"));
    }
    if !unsaved.is_empty() {
        let hidden = unsaved.iter().any(|work| work.contains(COMMITS));
        let hint = hidden.then(|| format!("{WHERE_COMMITS_HIDE}. "));
        return Err(format!(
            "{}. {}{ADVICE}",
            unsaved.join("; "),
            hint.unwrap_or_default()
        ));
    }
    match found.unstorable.iter().find(|file| !ignored.holds(file)) {
        Some(file) => Err(format!(
            "Git cannot store {}, because Windows reserves that name. Delete it in PowerShell \
             with: Remove-Item -LiteralPath '\\\\?\\<full path of the file>', then try again",
            readable(&name_in(checkout, file))
        )),
        None => Ok(()),
    }
}

fn unsaved_in_each(
    repositories: &[Repository<'_>],
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let next = AtomicUsize::new(0);
    let look = || -> Result<_, String> {
        let mut looked = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(repository) = repositories.get(at) else {
                return Ok(looked);
            };
            let unsaved = repository.unsaved(0, deadline).map_err(|error| {
                format!(
                    "cannot check the Git repository {}: {error}",
                    repository.shown
                )
            });
            looked.push((at, unsaved));
        }
    };
    let mut looked = std::thread::scope(|scope| {
        let workers = REPOSITORIES_AT_ONCE.min(repositories.len());
        let workers: Vec<_> = (0..workers)
            .map(|_| scope.spawn(crate::shares::as_on_this_thread(look)))
            .collect();
        workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err("a check for unsaved work panicked".to_string()))
            })
            .collect::<Result<Vec<_>, String>>()
    })?
    .concat();
    looked.sort_by_key(|(at, _)| *at);
    looked
        .into_iter()
        .filter_map(|(_, unsaved)| unsaved.transpose())
        .collect()
}

fn repository_of(folder: &Path) -> Result<Option<PathBuf>, String> {
    let dot_git = folder.join(".git");
    is_there(&dot_git)?;
    crate::pointers::refuse_a_way_to_a_share(&dot_git)?;
    let points_to_one = |content: Option<String>| {
        content.is_some_and(|content| {
            content.starts_with("gitdir: ")
                || content.trim_start().starts_with("gitdir:")
                    && crate::hardening::a_sandbox_reaches(folder)
        })
    };
    let is_a_repository = if dot_git.is_dir() {
        is_there(&dot_git.join("objects"))? || is_there(&dot_git.join("commondir"))?
    } else {
        points_to_one(crate::pointers::read(&dot_git)?)
    };
    if is_a_repository {
        checked_out_git_dir(folder)
    } else {
        Ok(None)
    }
}

fn shared_directory_of(git_dir: &Path) -> Option<PathBuf> {
    git_dir
        .join("commondir")
        .is_file()
        .then(|| crate::repo::resolve_main_git_dir(git_dir))
        .flatten()
}

struct Submodule {
    folder: PathBuf,
    git_dir: Option<PathBuf>,
}

struct Submodules<'a> {
    checkout: &'a Path,
    by_name: BTreeMap<Vec<u8>, Submodule>,
}

impl Submodules<'_> {
    fn contain(&self, name: &str) -> bool {
        self.by_name.contains_key(&name_to_compare(name.as_bytes()))
    }

    fn around(&self, name: &str) -> Option<&Submodule> {
        name.rmatch_indices('/')
            .find_map(|(end, _)| self.by_name.get(&name_to_compare(&name.as_bytes()[..end])))
    }

    fn unsaved_work(
        &mut self,
        toplevel: &Path,
        path: &[u8],
        nesting: usize,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        refuse_deeper_nesting(toplevel, nesting)?;
        let submodule = toplevel.join(path_from_bytes(path));
        let shown = readable(&String::from_utf8_lossy(path));
        let is_a_folder = submodule
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir());
        if !is_a_folder || leads_out_of(toplevel, &submodule) {
            return Ok(None);
        }
        let git_dir = checked_out_git_dir(&submodule)?;
        self.by_name.insert(
            name_to_compare(name_in(self.checkout, &submodule).as_bytes()),
            Submodule {
                folder: submodule.clone(),
                git_dir: git_dir.clone(),
            },
        );
        let Some(git_dir) = git_dir else {
            let is_empty = std::fs::read_dir(&submodule)
                .map_err(|error| format!("cannot read {}: {error}", submodule.display()))?
                .next()
                .is_none();
            return Ok((!is_empty).then(|| format!("{shown} is not checked out but holds files")));
        };
        let repository = Repository {
            folder: &submodule,
            git_dir,
            shown,
            history: History::DeletedWithIt,
        };
        if let Some(unsaved) = repository.unsaved(nesting, deadline)? {
            let kept = crate::repo::canonicalize_or(&repository.git_dir);
            if kept.starts_with(crate::repo::canonicalize_or(&submodule)) {
                return Ok(Some(unsaved));
            }
            let kept = readable(&crate::work_tree::shown(&kept));
            return Ok(Some(format!("{unsaved} (kept in {kept})")));
        }
        let index = IndexSnapshot::take(&submodule, deadline)?;
        for entry in one_per_path(index.entries()).filter(|entry| entry.is_gitlink()) {
            if let Some(unsaved) =
                self.unsaved_work(&submodule, &entry.path, nesting + 1, deadline)?
            {
                return Ok(Some(format!("{}/{unsaved}", repository.shown)));
            }
        }
        Ok(None)
    }

    fn no_longer_checked_out(
        &self,
        git_dir: &Path,
        restricted: bool,
        deadline: Instant,
    ) -> Result<Vec<String>, String> {
        let checked_out: HashSet<PathBuf> = self
            .by_name
            .values()
            .filter_map(|submodule| std::fs::canonicalize(submodule.git_dir.as_ref()?).ok())
            .collect();
        let mut unsaved = Vec::new();
        for kept in git_directories_below(&git_dir.join("modules"), restricted, deadline)? {
            if std::fs::canonicalize(&kept).is_ok_and(|kept| checked_out.contains(&kept)) {
                continue;
            }
            let repository = Repository {
                folder: self.checkout,
                shown: format!(
                    "kept in {}, which is no longer checked out,",
                    readable(&crate::work_tree::shown(&kept))
                ),
                git_dir: kept,
                history: History::NoLongerCheckedOut,
            };
            if let Some(work) = repository.unsaved(0, deadline)? {
                unsaved.push(format!("the submodule {work}"));
            }
        }
        Ok(unsaved)
    }
}

fn git_directories_below(
    modules: &Path,
    restricted: bool,
    deadline: Instant,
) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    let mut left = vec![modules.to_path_buf()];
    while let Some(folder) = left.pop() {
        remaining(deadline)?;
        if !is_there(&folder)? {
            continue;
        }
        let kind = folder
            .symlink_metadata()
            .map_err(|error| cannot_read(&folder, &error))?
            .file_type();
        if kind.is_symlink() && restricted {
            return Err(format!(
                "{SANDBOX_REACHES_IT}, and {} is a link, which Paneflow does not follow",
                crate::work_tree::shown(&folder)
            ));
        }
        if !kind.is_dir() {
            continue;
        }
        if is_there(&folder.join("HEAD"))? && is_there(&folder.join("objects"))? {
            left.push(folder.join("modules"));
            found.push(folder);
        } else {
            left.extend(folder_entries(&folder)?);
        }
    }
    Ok(found)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum History {
    DeletedWithIt,
    SharedWithAnotherFolder,
    NoLongerCheckedOut,
    Bare,
}

const EVERY_STASH: &str = "--glob=refs/stas[h]";

const COMMITS: &str = "commits no remote holds";

struct Repository<'a> {
    folder: &'a Path,
    git_dir: PathBuf,
    shown: String,
    history: History,
}

impl Repository<'_> {
    fn unsaved(&self, nesting: usize, deadline: Instant) -> Result<Option<String>, String> {
        let shown = &self.shown;
        for looked_at in ["logs/HEAD", "reftable"] {
            crate::pointers::refuse_a_way_to_a_share(&self.git_dir.join(looked_at))?;
        }
        if self.is_in_the_middle_of_something(deadline)? {
            return Ok(Some(format!(
                "{shown} is in the middle of a rebase or a merge"
            )));
        }
        let has_files = !matches!(self.history, History::NoLongerCheckedOut | History::Bare);
        if has_files && self.has_uncommitted_changes(nesting, deadline)? {
            return Ok(Some(format!("{shown} has uncommitted changes")));
        }
        let commit = if self.history == History::SharedWithAnotherFolder {
            let list = ["HEAD", "--not", "--branches", "--remotes", "--tags"];
            self.first_commit_of(&list, Vec::new(), deadline)?
        } else {
            if self.has_other_worktrees()? {
                return Ok(Some(format!(
                    "{shown} has other worktrees (git worktree prune forgets the deleted ones)"
                )));
            }
            if self.history != History::Bare && self.kept_no_record(deadline)? {
                return Ok(Some(format!(
                    "{shown} has no reflog, so a commit left there would not show"
                )));
            }
            self.commit_no_remote_holds(deadline)?
        };
        let Some(commit) = commit else {
            return Ok(None);
        };
        let stashes = if self.history == History::SharedWithAnotherFolder {
            0
        } else {
            self.stashes_no_remote_holds(deadline)?
        };
        let commit = commit.get(..10).unwrap_or(&commit);
        let listed = match stashes {
            0 => String::new(),
            1 => ", one entry of its git stash list included".to_string(),
            _ => format!(", {stashes} entries of its git stash list included"),
        };
        Ok(Some(format!(
            "{shown} has {COMMITS} (such as {commit}{listed})"
        )))
    }

    fn stashes_no_remote_holds(&self, deadline: Instant) -> Result<usize, String> {
        let list = ["log", "--walk-reflogs", "--format=%H", EVERY_STASH, "--"];
        let output = self.run(&list, Vec::new(), REFLOG_CAP, deadline)?;
        if !output.status.success() {
            return Err(failure("git log", &output));
        }
        let listed = String::from_utf8_lossy(&output.stdout);
        let mut stashes: BTreeSet<&str> = listed.lines().collect();
        if stashes.is_empty() {
            return Ok(0);
        }
        let list = ["rev-list", "--stdin", "--not", "--remotes"];
        let output = self.run(&list, output.stdout.clone(), REFLOG_CAP, deadline)?;
        if !output.status.success() {
            return Err(failure("git rev-list", &output));
        }
        let alone = String::from_utf8_lossy(&output.stdout);
        let alone: HashSet<&str> = alone.lines().collect();
        stashes.retain(|stash| alone.contains(stash));
        Ok(stashes.len())
    }

    fn is_in_the_middle_of_something(&self, deadline: Instant) -> Result<bool, String> {
        const LEFT_BY_GIT: [&str; 4] = [
            "MERGE_AUTOSTASH",
            "MERGE_HEAD",
            "rebase-apply",
            "rebase-merge",
        ];
        for name in LEFT_BY_GIT {
            if is_there(&self.git_dir.join(name))? {
                return Ok(true);
            }
        }
        if !self.git_dir.join("reftable").is_dir() {
            return Ok(false);
        }
        let find = ["rev-parse", "--verify", "--quiet", LEFT_BY_GIT[0]];
        let output = self.run(&find, Vec::new(), DIRT_PROBE_OUTPUT_CAP, deadline)?;
        match output.status.code() {
            Some(1) => Ok(false),
            Some(0) => Ok(true),
            _ => Err(failure("git rev-parse", &output)),
        }
    }

    fn has_other_worktrees(&self) -> Result<bool, String> {
        folder_entries(&self.git_dir.join("worktrees")).map(|worktrees| !worktrees.is_empty())
    }

    fn has_uncommitted_changes(&self, nesting: usize, deadline: Instant) -> Result<bool, String> {
        let options = StatusOptions {
            untracked: UntrackedFiles::All,
            ignore_submodules: Some(IgnoreSubmodules::None),
            scope: StatusScope::Repository,
            output_cap: DIRT_PROBE_OUTPUT_CAP,
        };
        let status = crate::status::status_nested(self.folder, &options, nesting + 1, deadline)?;
        if let Some(unread) = status.unread {
            return Err(format!(
                "Git could not read all of {}: {unread}",
                self.shown
            ));
        }
        Ok(status.truncated
            || !status.entries.is_empty()
            || hides_files(&IndexSnapshot::take(self.folder, deadline)?)?)
    }

    fn kept_no_record(&self, deadline: Instant) -> Result<bool, String> {
        let keeps_one = self.git_dir.join("logs").join("HEAD").is_file()
            || self.git_dir.join("reftable").is_dir();
        Ok(!keeps_one
            && self
                .first_commit_of(&["--all"], Vec::new(), deadline)?
                .is_some())
    }

    fn commit_no_remote_holds(&self, deadline: Instant) -> Result<Option<String>, String> {
        let everything = ["--all", "--reflog", "--stdin", "--not", "--remotes"];
        let beyond = |proven: &str| {
            let proven = proven.as_bytes().to_vec();
            self.first_commit_of(&everything, proven, deadline)
        };
        if beyond("")?.is_none() {
            return Ok(None);
        }
        let mut proven = self.where_a_fetch_stopped(deadline)?;
        let Some(doubtful) = beyond(&proven)? else {
            return Ok(None);
        };
        let list = [
            "log",
            "--walk-reflogs",
            "--date=unix",
            "--format=%H %gD %gs",
        ];
        let of_its_user = ["HEAD", "--branches", EVERY_STASH, "--"];
        let list = [&list[..], &of_its_user].concat();
        let output = self.run(&list, Vec::new(), REFLOG_CAP, deadline)?;
        let recorded = String::from_utf8_lossy(&output.stdout);
        let recorded = recorded.lines().filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            Some((fields.next()?, fields.next()?, fields.next()?))
        });
        let recorded: Vec<(&str, &str, &str)> = recorded.collect();
        let cloned = recorded
            .iter()
            .filter_map(|(commit, entry, how)| Some((commit, entry.strip_prefix("HEAD@{")?, how)))
            .next_back()
            .filter(|(_, _, how)| how.starts_with("clone: from "));
        let Some((cloned, at, _)) = cloned.filter(|_| output.status.success()) else {
            return Ok(Some(doubtful));
        };
        if let Ok(at) = at.trim_end_matches('}').parse() {
            proven.push_str(&self.tags_the_clone_brought(at, deadline)?);
        }
        let commits: BTreeSet<&str> = recorded.iter().map(|(commit, ..)| *commit).collect();
        let mut stdin = format!("^{cloned}\n{proven}");
        for commit in commits {
            stdin.push_str(commit);
            stdin.push('\n');
        }
        let from_its_user = ["--all", "--stdin", "--not", "--remotes"];
        self.first_commit_of(&from_its_user, stdin.into_bytes(), deadline)
    }

    fn where_a_fetch_stopped(&self, deadline: Instant) -> Result<String, String> {
        if !is_there(&self.git_dir.join("shallow"))?
            || is_there(&self.git_dir.join("info").join("grafts"))?
        {
            return Ok(String::new());
        }
        let list = [
            "log",
            "--all",
            "--reflog",
            "--max-parents=0",
            "--decorate=full",
            "--format=%H %D",
        ];
        let output = self.run(&list, Vec::new(), REFLOG_CAP, deadline)?;
        if !output.status.success() {
            return Err(failure("git log", &output));
        }
        let listed = String::from_utf8_lossy(&output.stdout);
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(_, decorations)| decorations.split(", ").any(|name| name == "grafted"))
            .map(|(commit, _)| format!("^{commit}\n"))
            .collect())
    }

    fn tags_the_clone_brought(&self, cloned_at: u64, deadline: Instant) -> Result<String, String> {
        let written = |path: &Path| path.symlink_metadata().ok()?.modified().ok();
        let second = |at: SystemTime| at.duration_since(SystemTime::UNIX_EPOCH).ok();
        let Some(packed) = written(&self.git_dir.join("packed-refs")) else {
            return Ok(String::new());
        };
        let recorded = written(&self.git_dir.join("logs").join("HEAD"));
        let is_as_cloned = second(packed).is_some_and(|at| {
            (cloned_at.saturating_sub(CLONE_WRITES_WITHIN)..=cloned_at).contains(&at.as_secs())
        }) && recorded
            .and_then(second)
            .is_some_and(|at| at.as_secs() >= cloned_at)
            && folder_entries(&self.git_dir.join("refs").join("remotes"))?
                .iter()
                .any(|remote| written(&remote.join("HEAD")).is_some_and(|at| at >= packed));
        if !is_as_cloned {
            return Ok(String::new());
        }
        let list = ["for-each-ref", "--format=%(refname)", "refs/tags"];
        let output = self.run(&list, Vec::new(), REFLOG_CAP, deadline)?;
        if !output.status.success() {
            return Err(failure("git for-each-ref", &output));
        }
        let mut brought = String::new();
        for tag in String::from_utf8_lossy(&output.stdout).lines() {
            if !is_there(&self.git_dir.join(tag))? {
                brought.push_str(&format!("^{tag}\n"));
            }
        }
        Ok(brought)
    }

    fn first_commit_of(
        &self,
        revisions: &[&str],
        stdin: Vec<u8>,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        let list = [&["rev-list", "--max-count=1"], revisions].concat();
        let output = self.run(&list, stdin, DIRT_PROBE_OUTPUT_CAP, deadline)?;
        if !output.status.success() {
            return Err(failure("git rev-list", &output));
        }
        let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!commit.is_empty()).then_some(commit))
    }

    fn run(
        &self,
        args: &[&str],
        stdin: Vec<u8>,
        cap: u64,
        deadline: Instant,
    ) -> Result<paneflow_process::BoundedOutput, String> {
        let what = format!("git {}", args[0]);
        let mut command = git(GitProfile::Probe, args);
        command
            .current_dir(self.folder)
            .env("GIT_DIR", &self.git_dir);
        if self.history == History::NoLongerCheckedOut {
            command.env("GIT_WORK_TREE", self.folder);
        }
        let (output, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
            command,
            stdin,
            remaining(deadline)?,
            cap,
        )
        .map_err(|error| error.of(&what))?;
        if truncated {
            return Err(format!("{what} listed too much to check {}", self.shown));
        }
        Ok(output)
    }
}

fn failure(what: &str, output: &paneflow_process::BoundedOutput) -> String {
    format!(
        "{what} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

struct Ignored(HashSet<PathBuf>);

impl Ignored {
    fn among(
        found: &OnDisk,
        removed: &Removed<'_>,
        submodules: &Submodules<'_>,
    ) -> Result<Self, String> {
        let mut asked: BTreeMap<(&Path, &Path), Vec<&PathBuf>> = BTreeMap::new();
        let all = found.repositories.iter().chain(&found.bare);
        for path in all.chain(&found.unstorable) {
            let around = submodules.around(&name_in(removed.checkout, path));
            let around = around
                .and_then(|around| Some((around.folder.as_path(), around.git_dir.as_deref()?)));
            asked
                .entry(around.unwrap_or((removed.checkout, removed.git_dir)))
                .or_default()
                .push(path);
        }
        let mut ignored = HashSet::new();
        for ((folder, git_dir), paths) in asked {
            let names: Vec<String> = paths.iter().map(|path| name_in(folder, path)).collect();
            let answer = ignored_among(folder, git_dir, &names, TrackedNames::AreNotIgnored)?;
            for (path, name) in paths.into_iter().zip(names) {
                if answer.contains(&name) {
                    ignored.insert(path.clone());
                }
            }
        }
        Ok(Self(ignored))
    }

    fn holds(&self, path: &Path) -> bool {
        self.0.contains(path)
    }
}

#[derive(Default)]
struct OnDisk {
    repositories: BTreeSet<PathBuf>,
    bare: BTreeSet<PathBuf>,
    unstorable: BTreeSet<PathBuf>,
}

impl OnDisk {
    fn below(checkout: &Path, deadline: Instant) -> Result<Self, String> {
        let mut found = Self::default();
        let mut left = vec![checkout.to_path_buf()];
        while let Some(folder) = left.pop() {
            remaining(deadline)?;
            let unreadable =
                |error: std::io::Error| format!("cannot read {}: {error}", folder.display());
            let entries = match std::fs::read_dir(&folder) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                entries => entries.map_err(unreadable)?,
            };
            let mut folders = Vec::new();
            let mut parts_of_a_repository = 0;
            for entry in entries {
                let entry = entry.map_err(unreadable)?;
                let name = entry.file_name();
                let is_a_folder = entry.file_type().map_err(unreadable)?.is_dir();
                if name == "HEAD" && !is_a_folder
                    || (name == "objects" || name == "refs") && is_a_folder
                {
                    parts_of_a_repository += 1;
                }
                if name_to_compare(name.as_encoded_bytes()) == b".git" {
                    if folder != checkout {
                        found.repositories.insert(folder.clone());
                    }
                } else if is_reserved(&name) {
                    found.unstorable.insert(entry.path());
                } else if is_a_folder {
                    folders.push(entry.path());
                }
            }
            if parts_of_a_repository == 3 && folder != checkout {
                found.bare.insert(folder);
            } else {
                left.append(&mut folders);
            }
        }
        Ok(found)
    }
}

#[cfg(not(windows))]
fn is_reserved(_name: &OsStr) -> bool {
    false
}

#[cfg(windows)]
fn is_reserved(name: &OsStr) -> bool {
    const DEVICES: [&str; 6] = ["aux", "con", "conin$", "conout$", "nul", "prn"];
    let Some(name) = name.to_str() else {
        return false;
    };
    let device = name.split('.').next().unwrap_or_default();
    let device = device.trim_end_matches(' ').to_ascii_lowercase();
    let is_a_port = ["com", "lpt"].iter().any(|port| {
        device
            .strip_prefix(port)
            .is_some_and(|number| matches!(number.as_bytes(), [b'1'..=b'9']))
    });
    is_a_port || DEVICES.contains(&device.as_str()) || name.ends_with(['.', ' '])
}

fn name_in(checkout: &Path, path: &Path) -> String {
    let name = path
        .strip_prefix(checkout)
        .unwrap_or(path)
        .to_string_lossy();
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.into_owned()
    }
}
