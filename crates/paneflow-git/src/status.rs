use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::Path;
use std::time::Instant;

use crate::raw_diff::{
    Listing, RAW_RECORD_SIZE_FACTOR, RawRecord, head_is_unborn, in_scope, literal_pathspec,
    parse_raw_z, run_listing,
};
use crate::shares::as_on_this_thread;
use crate::snapshot::{IndexEntry, IndexSnapshot};
use crate::submodules::{IgnoreSubmodules, SubmodulePolicy};
use crate::worktree_content::{hash_worktree_files, path_from_bytes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UntrackedFiles {
    All,
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusScope {
    Repository,
    WorkingDirectory,
}

#[derive(Clone, Copy, Debug)]
pub struct StatusOptions {
    pub untracked: UntrackedFiles,
    pub ignore_submodules: Option<IgnoreSubmodules>,
    pub scope: StatusScope,
    pub output_cap: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    pub code: [u8; 2],
    pub path: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub prefix: Vec<u8>,
    pub entries: Vec<StatusEntry>,
    pub truncated: bool,
    pub unread: Option<String>,
}

impl Status {
    fn over_cap(prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            entries: Vec::new(),
            truncated: true,
            unread: None,
        }
    }

    fn porcelain_len(entries: &[StatusEntry]) -> u64 {
        entries
            .iter()
            .map(|entry| entry.path.len() as u64 + 4)
            .sum()
    }

    pub fn porcelain_v1_z(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in &self.entries {
            out.extend_from_slice(&entry.code);
            out.push(b' ');
            out.extend_from_slice(&entry.path);
            out.push(0);
        }
        out
    }
}

pub fn status(cwd: &Path, options: &StatusOptions, deadline: Instant) -> Result<Status, String> {
    status_nested(cwd, options, 0, deadline)
}

fn unmerged_code(mask: u8) -> [u8; 2] {
    match mask {
        1 => *b"DD",
        2 => *b"AU",
        3 => *b"UD",
        4 => *b"UA",
        5 => *b"DU",
        6 => *b"AA",
        _ => *b"UU",
    }
}

fn joined<T>(handle: std::thread::ScopedJoinHandle<'_, Result<T, String>>) -> Result<T, String> {
    handle
        .join()
        .unwrap_or_else(|_| Err("a git status worker panicked".to_string()))
}

fn listing_args(base: &[&str], pathspec: Option<&OsString>) -> Vec<OsString> {
    let mut args: Vec<OsString> = base.iter().map(OsString::from).collect();
    args.push("--".into());
    if let Some(spec) = pathspec {
        args.push(spec.clone());
    }
    args
}

fn raw_listing_cap(options: &StatusOptions) -> u64 {
    options.output_cap.saturating_mul(RAW_RECORD_SIZE_FACTOR)
}

type Partial<T> = (Option<T>, Option<String>);

fn within_cap<T>(listing: Listing, parse: impl FnOnce(&[u8]) -> T) -> Option<T> {
    (!listing.truncated).then(|| parse(&listing.stdout))
}

fn unread_in(snapshot: &IndexSnapshot, listing: &Listing) -> Option<String> {
    let is_a_file = |name: &[u8]| !snapshot.stages(name).is_empty();
    crate::command::what_git_could_not_read(&listing.stderr, is_a_file)
}

fn staged_records(
    snapshot: &IndexSnapshot,
    options: &StatusOptions,
    pathspec: Option<&OsString>,
    deadline: Instant,
) -> Result<Option<Vec<RawRecord>>, String> {
    let submodules = match options.ignore_submodules {
        Some(IgnoreSubmodules::All) => IgnoreSubmodules::All,
        _ => IgnoreSubmodules::Dirty,
    };
    let against = |base: &str| {
        let args = listing_args(
            &[
                "diff-index",
                "--cached",
                "--raw",
                "-z",
                "--ita-invisible-in-index",
                submodules.as_arg(),
                base,
            ],
            pathspec,
        );
        run_listing(snapshot.git(&args)?, deadline, raw_listing_cap(options))
    };
    let listing = match against("HEAD") {
        Ok(listing) => listing,
        Err(error) => {
            if head_is_unborn(snapshot, deadline)? {
                against(snapshot.location().object_format.empty_tree())?
            } else {
                return Err(error);
            }
        }
    };
    Ok(within_cap(listing, |raw| parse_raw_z(raw, false)))
}

fn worktree_records(
    snapshot: &IndexSnapshot,
    options: &StatusOptions,
    pathspec: Option<&OsString>,
    deadline: Instant,
) -> Result<Partial<Vec<RawRecord>>, String> {
    let args = listing_args(
        &[
            "diff-files",
            "--raw",
            "-z",
            "--ita-invisible-in-index",
            IgnoreSubmodules::Dirty.as_arg(),
        ],
        pathspec,
    );
    let listing = run_listing(snapshot.git(&args)?, deadline, raw_listing_cap(options))?;
    let unread = unread_in(snapshot, &listing);
    Ok((within_cap(listing, |raw| parse_raw_z(raw, false)), unread))
}

fn untracked_paths(
    snapshot: &IndexSnapshot,
    options: &StatusOptions,
    pathspec: Option<&OsString>,
    deadline: Instant,
) -> Result<Partial<Vec<Vec<u8>>>, String> {
    let args = listing_args(
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--full-name",
        ],
        pathspec,
    );
    let listing = run_listing(snapshot.git(&args)?, deadline, options.output_cap)?;
    let unread = unread_in(snapshot, &listing);
    let paths = within_cap(listing, |stdout| {
        stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(<[u8]>::to_vec)
            .collect()
    });
    Ok((paths, unread))
}

fn worktree_length(snapshot: &IndexSnapshot, path: &[u8]) -> Option<u64> {
    std::fs::symlink_metadata(snapshot.location().toplevel.join(path_from_bytes(path)))
        .ok()
        .map(|metadata| metadata.len())
}

fn hashing_settles_it(snapshot: &IndexSnapshot, entry: &IndexEntry, deadline: Instant) -> bool {
    entry.recorded_size == 0
        || worktree_length(snapshot, &entry.path).is_some_and(|length| {
            length as u32 == entry.recorded_size
                || crate::command::git_converts_a_resized_file_before_reporting_it(deadline)
        })
}

pub(crate) fn status_nested(
    cwd: &Path,
    options: &StatusOptions,
    nesting: usize,
    deadline: Instant,
) -> Result<Status, String> {
    let snapshot = IndexSnapshot::take(cwd, deadline)?;
    let location = snapshot.location();
    let prefix: &[u8] = match options.scope {
        StatusScope::Repository => &[],
        StatusScope::WorkingDirectory => &location.prefix,
    };
    let pathspec = literal_pathspec(prefix);
    let (staged, worktree, untracked) = std::thread::scope(|scope| {
        let staged = scope.spawn(as_on_this_thread(|| {
            staged_records(&snapshot, options, pathspec.as_ref(), deadline)
        }));
        let untracked = (options.untracked == UntrackedFiles::All).then(|| {
            scope.spawn(as_on_this_thread(|| {
                untracked_paths(&snapshot, options, pathspec.as_ref(), deadline)
            }))
        });
        let worktree = worktree_records(&snapshot, options, pathspec.as_ref(), deadline);
        (joined(staged), worktree, untracked.map(joined))
    });
    let (worktree, unread_files) = worktree?;
    let (untracked, unread_folders) = untracked
        .transpose()?
        .unwrap_or_else(|| (Some(Vec::new()), None));
    let (Some(staged), Some(worktree), Some(untracked)) = (staged?, worktree, untracked) else {
        return Ok(Status::over_cap(location.prefix.clone()));
    };

    let mut codes: BTreeMap<Vec<u8>, [u8; 2]> = BTreeMap::new();
    let mut unmerged: BTreeMap<&[u8], u8> = BTreeMap::new();
    for entry in snapshot.entries() {
        if entry.stage != 0 && in_scope(&entry.path, prefix) {
            *unmerged.entry(&entry.path).or_default() |= 1 << (entry.stage - 1);
        }
    }
    for (path, mask) in &unmerged {
        codes.insert(path.to_vec(), unmerged_code(*mask));
    }
    for record in &staged {
        if unmerged.contains_key(record.path.as_slice()) {
            continue;
        }
        codes.entry(record.path.clone()).or_insert(*b"  ")[0] = record.letter();
    }

    let gitlinks: Vec<&IndexEntry> = snapshot
        .entries()
        .iter()
        .filter(|entry| entry.stage == 0 && entry.is_gitlink() && in_scope(&entry.path, prefix))
        .collect();
    let gitlink_paths: HashSet<&[u8]> =
        gitlinks.iter().map(|entry| entry.path.as_slice()).collect();
    let mut reported: HashSet<&[u8]> = HashSet::new();
    let mut candidates: Vec<&IndexEntry> = Vec::new();
    let mut worktree_codes: BTreeMap<Vec<u8>, u8> = BTreeMap::new();
    for record in &worktree {
        let path = record.path.as_slice();
        if unmerged.contains_key(path) {
            continue;
        }
        reported.insert(path);
        if gitlink_paths.contains(path) {
            continue;
        }
        let entry = snapshot.stage_zero(path);
        let content_may_match = record.letter() == b'M'
            && record.old_mode == record.new_mode
            && record.new_side_is_unhashed()
            && entry.is_some_and(|entry| hashing_settles_it(&snapshot, entry, deadline));
        match entry {
            Some(entry) if content_may_match => candidates.push(entry),
            _ => {
                worktree_codes.insert(record.path.clone(), record.letter());
            }
        }
    }
    for entry in snapshot.racy_entries() {
        if in_scope(&entry.path, prefix) && !reported.contains(entry.path.as_slice()) {
            candidates.push(entry);
        }
    }
    let candidate_paths: Vec<&[u8]> = candidates
        .iter()
        .map(|entry| entry.path.as_slice())
        .collect();
    let hashes = hash_worktree_files(&snapshot, &candidate_paths, None, deadline)?;
    for (entry, hash) in candidates.iter().zip(hashes) {
        match hash {
            Some(oid) if oid == entry.oid => {}
            Some(_) => {
                worktree_codes.insert(entry.path.clone(), b'M');
            }
            None => {
                let gone = worktree_length(&snapshot, &entry.path).is_none();
                worktree_codes.insert(entry.path.clone(), if gone { b'D' } else { b'M' });
            }
        }
    }

    if !gitlinks.is_empty() {
        let raw_paths: Vec<&[u8]> = gitlinks.iter().map(|entry| entry.path.as_slice()).collect();
        let rules = crate::submodules::rules(
            &snapshot,
            SubmodulePolicy {
                override_ignore: options.ignore_submodules,
                honor_diff_config: true,
                unset_default: IgnoreSubmodules::None,
            },
            &raw_paths,
            deadline,
        )?;
        let records: BTreeMap<&[u8], &RawRecord> = worktree
            .iter()
            .filter(|record| gitlink_paths.contains(record.path.as_slice()))
            .map(|record| (record.path.as_slice(), record))
            .collect();
        for entry in &gitlinks {
            let path = entry.path.as_slice();
            let effective = rules.effective(path);
            if effective == IgnoreSubmodules::All {
                continue;
            }
            if let Some(record) = records.get(path) {
                worktree_codes.insert(path.to_vec(), record.letter());
                continue;
            }
            if effective == IgnoreSubmodules::Dirty {
                continue;
            }
            let untracked = if effective == IgnoreSubmodules::Untracked
                || options.untracked == UntrackedFiles::No
            {
                UntrackedFiles::No
            } else {
                UntrackedFiles::All
            };
            if crate::submodules::is_dirty(&location.toplevel, path, untracked, nesting, deadline)?
            {
                worktree_codes.insert(path.to_vec(), b'M');
            }
        }
    }

    for (path, letter) in worktree_codes {
        codes.entry(path).or_insert(*b"  ")[1] = letter;
    }
    let mut entries: Vec<StatusEntry> = codes
        .into_iter()
        .map(|(path, code)| StatusEntry { code, path })
        .collect();
    let mut untracked = untracked;
    untracked.sort();
    entries.extend(
        untracked
            .into_iter()
            .map(|path| StatusEntry { code: *b"??", path }),
    );
    if Status::porcelain_len(&entries) > options.output_cap {
        return Ok(Status::over_cap(location.prefix.clone()));
    }
    Ok(Status {
        prefix: location.prefix.clone(),
        entries,
        truncated: false,
        unread: unread_files.or(unread_folders),
    })
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
