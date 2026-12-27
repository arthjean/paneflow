use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::command::{GitProfile, git, push_config, withhold_lazy_fetch};
use crate::leads::data::entries_of;
use crate::pointers::is_absent;
use crate::snapshot::PrivateFolder;
use crate::tracked_names::{FileSpelled, TrackedNames};
use crate::worktree_content::path_from_bytes;

const NEEDS_NO_TARGET: &[&str] = &[
    "",
    "add",
    "cat-file",
    "check-attr",
    "check-ignore",
    "checkout-index",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "hash-object",
    "log",
    "ls-files",
    "show",
    "sparse-checkout",
    "status",
    "update-index",
];

const GOES_TO_A_TARGET: &[&str] = &["checkout", "read-tree", "reset", "restore", "switch"];

const NAMES_A_NEW_BRANCH: &[&str] = &["-b", "-B", "-c", "-C", "--orphan"];

const RULES: &str = ".gitignore";

const RULES_CAP: u64 = 4 * 1024 * 1024;

const IGNORED_AMONG_THESE: [&str; 4] = ["check-ignore", "--no-index", "--stdin", "-z"];

const MOST_LEVELS_OF_RULES: usize = 16;

pub(crate) struct LeftOut<'a> {
    pub root: &'a Path,
    pub git_dir: &'a Path,
    pub prepare: &'a dyn Fn(&mut Command),
    pub rules_of_the_user: Option<PathBuf>,
}

impl LeftOut<'_> {
    pub(crate) fn folders(&self, subcommand: &str, args: &[String]) -> HashSet<PathBuf> {
        self.names(subcommand, args)
            .unwrap_or_default()
            .iter()
            .map(|name| self.root.join(path_from_bytes(name)))
            .collect()
    }

    fn names(&self, subcommand: &str, args: &[String]) -> Option<BTreeSet<Vec<u8>>> {
        let is_given = |names: &[&str]| args.iter().any(|arg| names.contains(&arg.as_str()));
        let lists_ignored_files = args.iter().any(|arg| arg.starts_with("--ignored"))
            || is_given(&["-i"])
            || is_given(&["-o", "--others"]) && !is_given(&["--exclude-standard"]);
        if lists_ignored_files {
            return None;
        }
        let targets = self.targets(subcommand, args)?;
        let list = ["ls-files", "-o", "-i", "--exclude-standard"];
        let list = list.into_iter().chain(["--directory", "-z"]);
        let listed = self.answer(git(GitProfile::Probe, list), Vec::new())?;
        let candidates = listed
            .split(|byte| *byte == 0)
            .filter_map(|entry| {
                let folder = entry.strip_suffix(b"/");
                folder.or_else(|| self.is_a_link(entry).then_some(entry))
            })
            .map(<[u8]>::to_vec)
            .collect();
        let mut left_out = self.ignored_from_outside(candidates)?;
        if left_out.is_empty() {
            return Some(left_out);
        }
        let indexed = git(GitProfile::Probe, ["ls-files", "--cached", "-z"]);
        let indexed = self.answer(indexed, Vec::new())?;
        let indexed = names_in(&indexed).map(<[u8]>::to_vec).collect();
        let mut indexed = TrackedNames::of(self.root, indexed);
        left_out.retain(|name| !indexed.may_open(name));
        for target in targets {
            if left_out.is_empty() {
                break;
            }
            self.take_out_what_leads_to(&target, &mut left_out)?;
        }
        Some(left_out)
    }

    fn ignored_from_outside(&self, mut candidates: BTreeSet<Vec<u8>>) -> Option<BTreeSet<Vec<u8>>> {
        let mut links = BTreeMap::new();
        candidates.retain(|name| {
            folders_above(name).into_iter().all(|folder| {
                let folder = folder.strip_suffix(b"/").unwrap_or_default().to_vec();
                !*links
                    .entry(folder)
                    .or_insert_with_key(|folder| self.is_a_link(folder))
            })
        });
        let mut ignored = BTreeSet::new();
        for _ in 0..MOST_LEVELS_OF_RULES {
            if candidates.is_empty() {
                break;
            }
            let mut ask = git(GitProfile::Probe, IGNORED_AMONG_THESE);
            (self.prepare)(&mut ask);
            ask.current_dir(self.root);
            let found = self.ignored_among(ask, &candidates)?;
            candidates = candidates
                .difference(&found)
                .filter(|name| !self.is_a_link(name))
                .flat_map(|name| self.folders_and_links_in(name))
                .collect();
            ignored.extend(found);
        }
        Some(ignored)
    }

    fn folders_and_links_in(&self, name: &[u8]) -> Vec<Vec<u8>> {
        entries_of(&self.root.join(path_from_bytes(name)))
            .into_iter()
            .filter(|(kind, entry)| !kind.is_file() && !entry.eq_ignore_ascii_case(".git"))
            .filter_map(|(_, entry)| {
                let entry = entry.to_str()?;
                Some([name, b"/", entry.as_bytes()].concat())
            })
            .collect()
    }

    fn ignored_among(
        &self,
        question: Command,
        names: &BTreeSet<Vec<u8>>,
    ) -> Option<BTreeSet<Vec<u8>>> {
        let names: Vec<&[u8]> = names.iter().map(Vec::as_slice).collect();
        let (answer, code) = self.asked(question, names.join(&0))?;
        let found = answer.split(|byte| *byte == 0);
        let found = found.filter(|name| !name.is_empty()).map(<[u8]>::to_vec);
        matches!(code, Some(0 | 1)).then(|| found.collect())
    }

    fn targets(&self, subcommand: &str, args: &[String]) -> Option<Vec<String>> {
        if NEEDS_NO_TARGET.contains(&subcommand) {
            return Some(Vec::new());
        }
        if !GOES_TO_A_TARGET.contains(&subcommand) {
            return None;
        }
        let mut targets = Vec::new();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            let named = match arg {
                "--" if subcommand == "switch" => continue,
                "--" => break,
                "-" => "@{-1}",
                _ if NAMES_A_NEW_BRANCH.contains(&arg) => {
                    args.next();
                    continue;
                }
                _ => match arg.strip_prefix("--source=") {
                    Some(source) => source,
                    None if arg.starts_with('-') => continue,
                    None => arg,
                },
            };
            let found = [format!("refs/heads/{named}"), named.to_string()];
            let found: Vec<String> = found.iter().filter_map(|name| self.tree(name)).collect();
            if found.is_empty() {
                return None;
            }
            targets.extend(found);
        }
        Some(targets)
    }

    fn tree(&self, name: &str) -> Option<String> {
        if name.starts_with('-') {
            return None;
        }
        let tree = format!("{name}^{{tree}}");
        let ask = ["rev-parse", "--verify", "--quiet", &tree];
        let answer = self.answer(git(GitProfile::Probe, ask), Vec::new())?;
        let tree = String::from_utf8(answer).ok()?.trim().to_string();
        (!tree.is_empty()).then_some(tree)
    }

    fn take_out_what_leads_to(&self, target: &str, left_out: &mut BTreeSet<Vec<u8>>) -> Option<()> {
        let ask = ["diff-index", "--cached", "--name-only", "-z"];
        let ask = ask.into_iter().chain(["--no-renames", target]);
        let changes = self.answer(git(GitProfile::Probe, ask), Vec::new())?;
        let changed = names_in(&changes).map(<[u8]>::to_vec).collect();
        let mut changed = TrackedNames::of(self.root, changed);
        let mut asked = BTreeSet::new();
        left_out.retain(|name| {
            if changed.may_open(name) {
                return false;
            }
            match changed.how_a_file_above_is_spelled(RULES, name) {
                FileSpelled::Nowhere => true,
                FileSpelled::AsItIs => {
                    asked.insert(name.clone());
                    true
                }
                FileSpelled::OtherwiseOrInDoubt => false,
            }
        });
        if !asked.is_empty() {
            let has_other_rules = |folder: &[u8]| changed.has(&[folder, RULES.as_bytes()].concat());
            let still = self.still_ignored_in(target, &asked, has_other_rules)?;
            left_out.retain(|name| !asked.contains(name) || still.contains(name));
        }
        Some(())
    }

    fn still_ignored_in(
        &self,
        target: &str,
        asked: &BTreeSet<Vec<u8>>,
        has_other_rules: impl Fn(&[u8]) -> bool,
    ) -> Option<BTreeSet<Vec<u8>>> {
        let above = asked.iter().flat_map(|name| folders_above(name));
        let (folders, kept): (BTreeSet<Vec<u8>>, BTreeSet<Vec<u8>>) =
            above.partition(|folder| has_other_rules(folder));
        if folders.iter().any(|folder| folder.contains(&b'\n')) {
            return None;
        }
        let mut wanted = Vec::new();
        for folder in &folders {
            wanted.extend_from_slice(target.as_bytes());
            wanted.push(b':');
            wanted.extend_from_slice(folder);
            wanted.extend_from_slice(RULES.as_bytes());
            wanted.push(b'\n');
        }
        let blobs = self.answer(git(GitProfile::Probe, ["cat-file", "--batch"]), wanted)?;
        let rules = rules_in(&blobs, &folders)?;
        let apart = PrivateFolder::for_settings().ok()?;
        let apart = apart.folder();
        let work_tree = crate::repo::strip_verbatim_prefix(apart.join("tree"));
        for name in asked {
            let copy = work_tree.join(path_from_bytes(name));
            if self.is_a_link(name) {
                std::fs::create_dir_all(copy.parent()?).ok()?;
                std::fs::write(copy, "").ok()?;
            } else {
                std::fs::create_dir_all(copy).ok()?;
            }
        }
        for (folder, text) in rules {
            std::fs::write(work_tree.join(path_from_bytes(folder)).join(RULES), text).ok()?;
        }
        for folder in kept {
            let rules = path_from_bytes(&folder).join(RULES);
            if self.root.join(&rules).is_symlink() {
                continue;
            }
            let text = paneflow_home::read_regular_capped(&self.root.join(&rules), RULES_CAP);
            match text {
                Ok(text) => std::fs::write(work_tree.join(rules), text).ok()?,
                Err(error) if is_absent(&error) => {}
                Err(_) => return None,
            }
        }
        let mut ask = git(GitProfile::Probe, IGNORED_AMONG_THESE);
        (self.prepare)(&mut ask);
        ask.current_dir(&work_tree)
            .env(
                "GIT_DIR",
                crate::repo::strip_verbatim_prefix(self.git_dir.to_path_buf()),
            )
            .env("GIT_WORK_TREE", &work_tree);
        self.ignored_among(ask, asked)
    }

    fn is_a_link(&self, name: &[u8]) -> bool {
        !name.is_empty() && self.root.join(path_from_bytes(name)).is_symlink()
    }

    fn answer(&self, mut question: Command, stdin: Vec<u8>) -> Option<Vec<u8>> {
        (self.prepare)(&mut question);
        question.current_dir(self.root);
        let (answer, code) = self.asked(question, stdin)?;
        (code == Some(0)).then_some(answer)
    }

    fn asked(&self, mut question: Command, stdin: Vec<u8>) -> Option<(Vec<u8>, Option<i32>)> {
        withhold_lazy_fetch(&mut question);
        if let Some(rules) = &self.rules_of_the_user {
            let rules = rules.display().to_string();
            push_config(&mut question, [("core.excludesFile".to_string(), rules)]);
        }
        crate::shares::answer_without_shares(question, stdin)
    }
}

fn names_in(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

fn folders_above(name: &[u8]) -> Vec<Vec<u8>> {
    let ends = name.iter().enumerate().filter(|(_, byte)| **byte == b'/');
    std::iter::once(Vec::new())
        .chain(ends.map(|(at, _)| name[..=at].to_vec()))
        .collect()
}

fn rules_in<'a>(
    mut blobs: &'a [u8],
    folders: &'a BTreeSet<Vec<u8>>,
) -> Option<BTreeMap<&'a [u8], &'a [u8]>> {
    let mut rules = BTreeMap::new();
    for folder in folders {
        let end = blobs.iter().position(|byte| *byte == b'\n')?;
        let head = std::str::from_utf8(&blobs[..end]).unwrap_or(" missing");
        blobs = &blobs[end + 1..];
        if head.ends_with(" missing") {
            continue;
        }
        let size: usize = head.rsplit(' ').next()?.parse().ok()?;
        rules.insert(folder.as_slice(), blobs.get(..size)?);
        blobs = blobs.get(size + 1..)?;
    }
    Some(rules)
}

pub(crate) fn rules_kept_on_a_share(
    default: Option<&Path>,
    mut question: Command,
    root: &Path,
) -> Option<Vec<u8>> {
    withhold_lazy_fetch(&mut question);
    question.current_dir(root);
    let named = crate::shares::answer_with_shares(question).ok()?;
    let named = String::from_utf8(named.stdout).ok()?;
    let named = Some(Path::new(named.trim_end_matches(['\r', '\n'])));
    let named = named.filter(|path| *path != OsStr::new("")).or(default)?;
    if !crate::pointers::is_on_a_share(named) {
        return None;
    }
    paneflow_home::read_regular_capped(named, RULES_CAP).ok()
}
