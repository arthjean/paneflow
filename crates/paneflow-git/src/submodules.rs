use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::command::{GitProfile, git};
use crate::pointers::{place_named_in, without_line_end};
use crate::snapshot::{IndexSnapshot, remaining};
use crate::status::{StatusOptions, StatusScope, UntrackedFiles};
use crate::worktree_content::path_from_bytes;

const CONFIG_STDOUT_CAP: u64 = 4 * 1024 * 1024;
const GITMODULES: &[u8] = b".gitmodules";
pub(crate) const DIRT_PROBE_OUTPUT_CAP: u64 = 64 * 1024;
const MAX_NESTING: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IgnoreSubmodules {
    None,
    Untracked,
    Dirty,
    All,
}

impl IgnoreSubmodules {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "untracked" => Some(Self::Untracked),
            "dirty" => Some(Self::Dirty),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_arg(self) -> &'static str {
        match self {
            Self::None => "--ignore-submodules=none",
            Self::Untracked => "--ignore-submodules=untracked",
            Self::Dirty => "--ignore-submodules=dirty",
            Self::All => "--ignore-submodules=all",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SubmodulePolicy {
    pub override_ignore: Option<IgnoreSubmodules>,
    pub honor_diff_config: bool,
    pub unset_default: IgnoreSubmodules,
}

pub(crate) struct SubmoduleRules {
    policy: SubmodulePolicy,
    diff_default: Option<IgnoreSubmodules>,
    per_path: HashMap<Vec<u8>, Option<IgnoreSubmodules>>,
    gitmodules_unmerged: bool,
}

impl SubmoduleRules {
    pub fn effective(&self, path: &[u8]) -> IgnoreSubmodules {
        if let Some(forced) = self.policy.override_ignore {
            return forced;
        }
        let default = match self.diff_default {
            Some(configured) if self.policy.honor_diff_config => configured,
            _ => self.policy.unset_default,
        };
        match self.per_path.get(path) {
            Some(Some(configured)) => *configured,
            Some(None) if self.gitmodules_unmerged => IgnoreSubmodules::All,
            Some(None) | None => default,
        }
    }
}

fn config_pairs(stdout: &[u8]) -> Vec<(String, String)> {
    stdout
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            let text = String::from_utf8_lossy(record);
            let (key, value) = text.split_once('\n').unwrap_or((&text, ""));
            (key.to_string(), value.to_string())
        })
        .collect()
}

fn query_config(
    snapshot: &IndexSnapshot,
    source: Option<OsString>,
    pattern: &str,
    deadline: Instant,
) -> Result<Vec<(String, String)>, String> {
    let mut args: Vec<OsString> = vec!["config".into(), "-z".into()];
    if let Some(source) = source {
        args.push(source);
    }
    args.push("--get-regexp".into());
    args.push(pattern.into());
    let command = snapshot.git(&args)?;
    let output = crate::command::run(command, remaining(deadline)?, CONFIG_STDOUT_CAP)
        .map_err(|error| error.of("git config"))?;
    match output.status.code() {
        Some(0) => Ok(config_pairs(&output.stdout)),
        Some(1) => Ok(Vec::new()),
        _ => Err(format!(
            "git config failed: {}",
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .lines()
                .last()
                .unwrap_or("non-zero exit")
        )),
    }
}

fn gitmodules_source(
    snapshot: &IndexSnapshot,
    deadline: Instant,
) -> Result<Option<OsString>, String> {
    let file = snapshot.location().toplevel.join(".gitmodules");
    if file.is_file() {
        let mut arg = OsString::from("--file=");
        arg.push(file.as_os_str());
        return Ok(Some(arg));
    }
    if snapshot.stage_zero(GITMODULES).is_some() {
        return Ok(Some("--blob=:.gitmodules".into()));
    }
    if crate::raw_diff::head_is_unborn(snapshot, deadline)? {
        return Ok(None);
    }
    let mut probe = git(GitProfile::Probe, ["cat-file", "-e", "HEAD:.gitmodules"]);
    probe.current_dir(snapshot.cwd());
    snapshot.apply(&mut probe);
    let output = crate::command::run(probe, remaining(deadline)?, 4096)
        .map_err(|error| error.of("git cat-file"))?;
    Ok(output
        .status
        .success()
        .then(|| "--blob=HEAD:.gitmodules".into()))
}

fn strictly_parsed(key: &str, value: &str) -> Result<IgnoreSubmodules, String> {
    IgnoreSubmodules::parse(value).ok_or_else(|| format!("bad {key} value: {value}"))
}

pub(crate) fn rules(
    snapshot: &IndexSnapshot,
    policy: SubmodulePolicy,
    gitlinks: &[&[u8]],
    deadline: Instant,
) -> Result<SubmoduleRules, String> {
    let mut rules = SubmoduleRules {
        policy,
        diff_default: None,
        per_path: HashMap::new(),
        gitmodules_unmerged: false,
    };
    if policy.override_ignore.is_some() || gitlinks.is_empty() {
        return Ok(rules);
    }
    let configured = query_config(
        snapshot,
        None,
        r"^(diff\.ignoresubmodules|submodule\..*\.ignore)$",
        deadline,
    )?;
    let mut configured_by_name: HashMap<String, IgnoreSubmodules> = HashMap::new();
    for (key, value) in &configured {
        if key == "diff.ignoresubmodules" {
            rules.diff_default = Some(strictly_parsed(key, value)?);
        } else if let Some(name) = key
            .strip_prefix("submodule.")
            .and_then(|rest| rest.strip_suffix(".ignore"))
        {
            configured_by_name.insert(name.to_string(), strictly_parsed(key, value)?);
        }
    }
    let declared = match gitmodules_source(snapshot, deadline)? {
        Some(source) => query_config(
            snapshot,
            Some(source),
            r"^submodule\..*\.(path|ignore)$",
            deadline,
        )?,
        None => Vec::new(),
    };
    let mut name_by_path: HashMap<Vec<u8>, String> = HashMap::new();
    let mut declared_ignore: HashMap<String, IgnoreSubmodules> = HashMap::new();
    for (key, value) in &declared {
        let Some(rest) = key.strip_prefix("submodule.") else {
            continue;
        };
        if let Some(name) = rest.strip_suffix(".path") {
            name_by_path.insert(value.as_bytes().to_vec(), name.to_string());
        } else if let Some(name) = rest.strip_suffix(".ignore")
            && let Some(ignore) = IgnoreSubmodules::parse(value)
        {
            declared_ignore.insert(name.to_string(), ignore);
        }
    }
    rules.gitmodules_unmerged = snapshot
        .stages(GITMODULES)
        .iter()
        .any(|entry| entry.stage != 0);
    for path in gitlinks {
        if let Some(name) = name_by_path.get(*path) {
            let ignore = configured_by_name
                .get(name)
                .or_else(|| declared_ignore.get(name))
                .copied();
            rules.per_path.insert(path.to_vec(), ignore);
        }
    }
    Ok(rules)
}

pub(crate) fn checked_out_git_dir(submodule: &Path) -> Result<Option<PathBuf>, String> {
    let dot_git = submodule.join(".git");
    crate::pointers::refuse_a_way_to_a_share(&dot_git)?;
    let Ok(metadata) = std::fs::metadata(&dot_git) else {
        return Ok(None);
    };
    let git_dir = if metadata.is_file() {
        let content = crate::pointers::read(&dot_git)?.unwrap_or_default();
        let target = content
            .trim()
            .strip_prefix("gitdir: ")
            .ok_or_else(|| format!("invalid gitfile format: {}", dot_git.display()))?;
        place_named_in(&dot_git, submodule, target)?
    } else {
        dot_git
    };
    let shared = git_dir.join("commondir");
    if let Some(named) = crate::pointers::read(&shared)? {
        place_named_in(&shared, &git_dir, without_line_end(&named))?;
    }
    if git_dir.join("HEAD").is_file() {
        Ok(Some(git_dir))
    } else if git_dir.is_dir() {
        Err(format!(
            "'{}' not recognized as a git repository",
            git_dir.display()
        ))
    } else {
        Ok(None)
    }
}

pub(crate) fn refuse_deeper_nesting(toplevel: &Path, nesting: usize) -> Result<(), String> {
    if nesting >= MAX_NESTING {
        return Err(format!(
            "submodules nest deeper than {MAX_NESTING} levels under {}",
            toplevel.display()
        ));
    }
    Ok(())
}

pub(crate) fn leads_out_of(toplevel: &Path, submodule: &Path) -> bool {
    let Ok(below) = submodule.strip_prefix(toplevel) else {
        return crate::hardening::a_sandbox_reaches(toplevel);
    };
    let has_a_link = below
        .ancestors()
        .filter(|path| !path.as_os_str().is_empty())
        .any(|path| match toplevel.join(path).symlink_metadata() {
            Ok(found) => found.is_symlink(),
            Err(error) => !crate::pointers::is_absent(&error),
        });
    if !has_a_link || !crate::hardening::a_sandbox_reaches(toplevel) {
        return false;
    }
    let (Ok(root), Ok(real)) = (
        crate::pointers::canonical(toplevel),
        crate::pointers::canonical(submodule),
    ) else {
        return true;
    };
    !real.starts_with(root)
}

pub(crate) fn checked_out_commit(
    toplevel: &Path,
    submodule: &Path,
    deadline: Instant,
) -> Result<Option<String>, String> {
    if leads_out_of(toplevel, submodule) {
        return Ok(None);
    }
    let Some(git_dir) = checked_out_git_dir(submodule)? else {
        return Ok(None);
    };
    let mut named = std::ffi::OsString::from("--git-dir=");
    named.push(&git_dir);
    let verify = ["rev-parse", "-q", "--verify", "HEAD"].map(Into::into);
    let mut command = git(GitProfile::Probe, [named].into_iter().chain(verify));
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

pub(crate) fn is_dirty(
    toplevel: &Path,
    path: &[u8],
    untracked: UntrackedFiles,
    nesting: usize,
    deadline: Instant,
) -> Result<bool, String> {
    refuse_deeper_nesting(toplevel, nesting)?;
    let submodule = toplevel.join(path_from_bytes(path));
    if leads_out_of(toplevel, &submodule) {
        return Ok(true);
    }
    if checked_out_git_dir(&submodule)?.is_none() {
        return Ok(false);
    }
    let options = StatusOptions {
        untracked,
        ignore_submodules: None,
        scope: StatusScope::Repository,
        output_cap: DIRT_PROBE_OUTPUT_CAP,
    };
    crate::status::status_nested(&submodule, &options, nesting + 1, deadline)
        .map(|status| status.truncated || status.unread.is_some() || !status.entries.is_empty())
}
