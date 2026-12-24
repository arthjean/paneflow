use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::command::{GitProfile, fetching_missing_objects, git};
use crate::raw_diff::{RAW_RECORD_SIZE_FACTOR, RawRecord, parse_raw_z, render_raw_z, run_listing};
use crate::snapshot::{GITLINK_TYPE, IndexSnapshot, MODE_TYPE_MASK, remaining, scratch_path};
use crate::submodules::{IgnoreSubmodules, SubmodulePolicy};
use crate::worktree_content::{ObjectSink, hash_worktree_files, path_from_bytes};

const ORACLE_STDOUT_CAP: u64 = 64 * 1024 * 1024;
const DELETED_SIDE: &str = "d";
const ADDED_SIDE: &str = "a";

pub struct RawListing {
    pub raw_z: Vec<u8>,
    pub truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flavor {
    DiffStat,
    NameStatus,
}

fn is_gitlink_mode(mode: u32) -> bool {
    mode & MODE_TYPE_MASK == GITLINK_TYPE
}

pub fn diff_stat_listing(
    cwd: &Path,
    base: &str,
    deadline: Instant,
    stdout_cap: u64,
) -> Result<RawListing, String> {
    let _refused = crate::shares::refused_where_a_pane_writes(cwd)?;
    let (_, records, truncated) =
        records_against(cwd, base, Flavor::DiffStat, deadline, stdout_cap)?;
    let fitting = records_within(&records, stdout_cap);
    Ok(RawListing {
        raw_z: render_raw_z(fitting),
        truncated: truncated || fitting.len() < records.len(),
    })
}

fn records_within(records: &[RawRecord], cap: u64) -> &[RawRecord] {
    let mut used = 0u64;
    let fitting = records
        .iter()
        .take_while(|record| {
            used += render_raw_z(std::slice::from_ref(record)).len() as u64;
            used <= cap
        })
        .count();
    &records[..fitting]
}

pub fn name_status_listing(
    cwd: &Path,
    base: &str,
    deadline: Instant,
    stdout_cap: u64,
) -> Result<Vec<u8>, String> {
    let over_cap = || format!("the worktree diff is over {stdout_cap} bytes");
    let _refused = crate::shares::refused_where_a_pane_writes(cwd)?;
    let (snapshot, records, truncated) = records_against(
        cwd,
        base,
        Flavor::NameStatus,
        deadline,
        stdout_cap.saturating_mul(RAW_RECORD_SIZE_FACTOR),
    )?;
    if truncated {
        return Err(over_cap());
    }
    let records = detect_renames(&snapshot, records, deadline)?;
    let mut out = Vec::new();
    for record in &records {
        out.extend_from_slice(record.status.as_bytes());
        out.push(0);
        if let Some(source) = &record.source {
            out.extend_from_slice(source);
            out.push(0);
        }
        out.extend_from_slice(&record.path);
        out.push(0);
    }
    if out.len() as u64 > stdout_cap {
        return Err(over_cap());
    }
    Ok(out)
}

fn records_against(
    cwd: &Path,
    base: &str,
    flavor: Flavor,
    deadline: Instant,
    stdout_cap: u64,
) -> Result<(IndexSnapshot, Vec<RawRecord>, bool), String> {
    let snapshot = IndexSnapshot::take(cwd, deadline)?;
    let mut args = vec!["diff-index", "--raw", "-z"];
    if flavor == Flavor::NameStatus {
        args.push("--ita-invisible-in-index");
    }
    args.extend([IgnoreSubmodules::Dirty.as_arg(), base, "--"]);
    let listing = run_listing(
        fetching_missing_objects(snapshot.git(&args)?),
        deadline,
        stdout_cap,
    )?;
    let mut records = parse_raw_z(&listing.stdout, listing.truncated);
    let last_listed = records.last().map(|record| record.path.clone());
    let listed =
        |path: &[u8]| !listing.truncated || last_listed.as_deref().is_some_and(|last| path <= last);

    let positions: HashMap<Vec<u8>, usize> = records
        .iter()
        .enumerate()
        .map(|(index, record)| (record.path.clone(), index))
        .collect();
    let candidates: Vec<_> = snapshot
        .racy_entries()
        .filter(|entry| match positions.get(&entry.path) {
            Some(index) => !records[*index].new_side_is_unhashed(),
            None => listed(&entry.path),
        })
        .collect();
    let paths: Vec<&[u8]> = candidates
        .iter()
        .map(|entry| entry.path.as_slice())
        .collect();
    let hashes = hash_worktree_files(&snapshot, &paths, None, deadline)?;
    let null = snapshot.location().object_format.null_oid().to_string();
    for (entry, hash) in candidates.iter().zip(hashes) {
        if hash.as_deref() == Some(entry.oid.as_str()) {
            continue;
        }
        match positions.get(&entry.path) {
            Some(index) => records[*index].new_oid = null.clone(),
            None => records.push(RawRecord {
                old_mode: entry.mode,
                new_mode: entry.mode,
                old_oid: entry.oid.clone(),
                new_oid: null.clone(),
                status: "M".to_string(),
                source: None,
                path: entry.path.clone(),
            }),
        }
    }

    let gitlinks: Vec<&[u8]> = snapshot
        .entries()
        .iter()
        .filter(|entry| entry.stage == 0 && entry.is_gitlink())
        .map(|entry| entry.path.as_slice())
        .chain(
            records
                .iter()
                .filter(|record| {
                    is_gitlink_mode(record.old_mode) || is_gitlink_mode(record.new_mode)
                })
                .map(|record| record.path.as_slice()),
        )
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !gitlinks.is_empty() {
        let rules = crate::submodules::rules(
            &snapshot,
            SubmodulePolicy {
                override_ignore: None,
                honor_diff_config: flavor == Flavor::NameStatus,
                unset_default: IgnoreSubmodules::Untracked,
            },
            &gitlinks,
            deadline,
        )?;
        let ignored: Vec<Vec<u8>> = gitlinks
            .iter()
            .filter(|path| rules.effective(path) == IgnoreSubmodules::All)
            .map(|path| path.to_vec())
            .collect();
        records.retain(|record| !ignored.contains(&record.path));
        if flavor == Flavor::NameStatus {
            let mut dirty = Vec::new();
            for entry in snapshot
                .entries()
                .iter()
                .filter(|entry| entry.stage == 0 && entry.is_gitlink())
            {
                let effective = rules.effective(&entry.path);
                let unchanged = !records.iter().any(|record| record.path == entry.path);
                if unchanged
                    && matches!(
                        effective,
                        IgnoreSubmodules::None | IgnoreSubmodules::Untracked
                    )
                    && listed(&entry.path)
                {
                    let untracked = if effective == IgnoreSubmodules::Untracked {
                        crate::status::UntrackedFiles::No
                    } else {
                        crate::status::UntrackedFiles::All
                    };
                    if crate::submodules::is_dirty(
                        &snapshot.location().toplevel,
                        &entry.path,
                        untracked,
                        0,
                        deadline,
                    )? {
                        dirty.push(RawRecord {
                            old_mode: entry.mode,
                            new_mode: entry.mode,
                            old_oid: entry.oid.clone(),
                            new_oid: entry.oid.clone(),
                            status: "M".to_string(),
                            source: None,
                            path: entry.path.clone(),
                        });
                    }
                }
            }
            records.extend(dirty);
        }
    }
    records.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((snapshot, records, listing.truncated))
}

struct OracleDir(PathBuf);

impl Drop for OracleDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Oracle<'a> {
    snapshot: &'a IndexSnapshot,
    dir: OracleDir,
}

impl Oracle<'_> {
    fn objects(&self) -> PathBuf {
        self.dir.0.join("objects")
    }

    fn worktree(&self) -> PathBuf {
        self.dir.0.join("worktree")
    }

    fn index(&self) -> PathBuf {
        self.dir.0.join("index")
    }

    fn command(&self, args: &[&str]) -> Command {
        let location = self.snapshot.location();
        let mut git_dir = OsString::from("--git-dir=");
        git_dir.push(&location.git_dir);
        let mut work_tree = OsString::from("--work-tree=");
        work_tree.push(self.worktree());
        let mut all: Vec<OsString> = vec![
            git_dir,
            work_tree,
            "-c".into(),
            "core.splitIndex=false".into(),
            "-c".into(),
            "index.sparse=false".into(),
        ];
        all.extend(args.iter().map(OsString::from));
        let mut command = fetching_missing_objects(git(GitProfile::Probe, all));
        command.current_dir(self.worktree());
        command.env("GIT_INDEX_FILE", self.index());
        command.env("GIT_OBJECT_DIRECTORY", self.objects());
        command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &location.objects);
        command
    }

    fn run(
        &self,
        args: &[&str],
        stdin: Option<Vec<u8>>,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        let command = self.command(args);
        let label = crate::snapshot::describe(&command);
        let output = match stdin {
            Some(stdin) => crate::command::run_feeding_stdin_keeping_stdout_head(
                command,
                stdin,
                remaining(deadline)?,
                ORACLE_STDOUT_CAP,
            )
            .map(|(output, _)| output),
            None => crate::command::run(command, remaining(deadline)?, ORACLE_STDOUT_CAP),
        }
        .map_err(|error| error.of(&label))?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(format!(
                "{label} failed: {}",
                String::from_utf8_lossy(&output.stderr)
                    .trim()
                    .lines()
                    .last()
                    .unwrap_or("non-zero exit")
            ))
        }
    }
}

fn submodule_head(
    snapshot: &IndexSnapshot,
    path: &[u8],
    deadline: Instant,
) -> Result<Option<String>, String> {
    let toplevel = &snapshot.location().toplevel;
    let submodule = toplevel.join(path_from_bytes(path));
    if crate::submodules::leads_out_of(toplevel, &submodule) {
        return Ok(None);
    }
    let mut command = git(GitProfile::Probe, ["rev-parse", "-q", "--verify", "HEAD"]);
    command.current_dir(submodule);
    let output = crate::command::run(command, remaining(deadline)?, 4096)
        .map_err(|error| error.of("git rev-parse"))?;
    if crate::worktree::says_no(&output) {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(format!(
            "git rev-parse failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(Some(
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
    ))
}

fn parse_name_status_z(stdout: &[u8]) -> Vec<RawRecord> {
    let mut fields = stdout
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    let mut records = Vec::new();
    while let Some(status) = fields.next() {
        let status = String::from_utf8_lossy(status).into_owned();
        let renamed = matches!(status.as_bytes().first(), Some(b'R' | b'C'));
        let first = fields.next().map(<[u8]>::to_vec);
        let (source, path) = if renamed {
            (first, fields.next().map(<[u8]>::to_vec))
        } else {
            (None, first)
        };
        let Some(path) = path else {
            break;
        };
        records.push(RawRecord {
            old_mode: 0,
            new_mode: 0,
            old_oid: String::new(),
            new_oid: String::new(),
            status,
            source,
            path,
        });
    }
    records
}

fn detect_renames(
    snapshot: &IndexSnapshot,
    records: Vec<RawRecord>,
    deadline: Instant,
) -> Result<Vec<RawRecord>, String> {
    let has = |letter: u8| records.iter().any(|record| record.letter() == letter);
    if !(has(b'A') && has(b'D')) {
        return Ok(records);
    }
    let oracle = Oracle {
        snapshot,
        dir: OracleDir(scratch_path("renames")?),
    };
    for dir in [oracle.objects(), oracle.worktree()] {
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    }
    let mut known: BTreeMap<Vec<u8>, (u32, String)> = BTreeMap::new();
    let mut to_hash: Vec<&RawRecord> = Vec::new();
    for record in records.iter().filter(|record| record.letter() == b'A') {
        if !record.new_side_is_unhashed() {
            known.insert(
                record.path.clone(),
                (record.new_mode, record.new_oid.clone()),
            );
        } else if is_gitlink_mode(record.new_mode) {
            if let Some(head) = submodule_head(snapshot, &record.path, deadline)? {
                known.insert(record.path.clone(), (record.new_mode, head));
            }
        } else {
            to_hash.push(record);
        }
    }
    let paths: Vec<&[u8]> = to_hash
        .iter()
        .map(|record| record.path.as_slice())
        .collect();
    let objects = oracle.objects();
    let hashes = hash_worktree_files(
        snapshot,
        &paths,
        Some(&ObjectSink { objects: &objects }),
        deadline,
    )?;
    for (record, hash) in to_hash.iter().zip(hashes) {
        if let Some(oid) = hash {
            known.insert(record.path.clone(), (record.new_mode, oid));
        }
    }
    let mut index_info = Vec::new();
    let mut entry = |side: &str, mode: u32, oid: &str, path: &[u8]| {
        index_info.extend_from_slice(format!("{mode:06o} {oid}\t{side}/").as_bytes());
        index_info.extend_from_slice(path);
        index_info.push(0);
    };
    for record in records.iter().filter(|record| record.letter() == b'D') {
        entry(DELETED_SIDE, record.old_mode, &record.old_oid, &record.path);
    }
    for (path, (mode, oid)) in &known {
        entry(ADDED_SIDE, *mode, oid, path);
    }
    oracle.run(
        &["update-index", "-z", "--index-info"],
        Some(index_info),
        deadline,
    )?;
    let tree = oracle.run(&["write-tree"], None, deadline)?;
    let tree = String::from_utf8_lossy(&tree).trim().to_string();
    let deleted = format!("{tree}:{DELETED_SIDE}");
    let added = format!("{tree}:{ADDED_SIDE}");
    let paired = oracle.run(
        &[
            "diff-tree",
            "-r",
            "-z",
            "-M",
            "--name-status",
            IgnoreSubmodules::None.as_arg(),
            &deleted,
            &added,
        ],
        None,
        deadline,
    )?;
    let mut combined: Vec<RawRecord> = records
        .into_iter()
        .filter(|record| match record.letter() {
            b'D' => false,
            b'A' => !known.contains_key(&record.path),
            _ => true,
        })
        .collect();
    combined.extend(parse_name_status_z(&paired));
    combined.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(combined)
}

#[cfg(test)]
#[path = "worktree_diff_tests.rs"]
pub(crate) mod tests;
