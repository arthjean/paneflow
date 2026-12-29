use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use paneflow_home::FolderPlace;
use paneflow_process::{Launch, ProcError};

use crate::command::{
    GitProfile, NEUTRALIZED_FILTER_SETTINGS, REFUSING_FILTER_SETTINGS, REPOSITORY_CONFIG_SCOPES,
    git, is_probe,
};
use crate::config_text::Entry;
use crate::leads::data::{Data, LeftOutOf};
pub use crate::leads::says_a_filter_was_withheld;
use crate::leads::ssh::SshPlaces;
use crate::leads::{Lead, Search, UsersFiles, UsersSettings};
use crate::left_out::LeftOut;
use crate::pointers::{
    is_absent, is_on_a_share, is_the_null_device, is_there, place_named_in, place_of,
    refuse_if_a_pane_could_hide, refuse_shares_git_would_read, refused_unless_on_a_share,
    without_line_end,
};
use crate::private_config::{Layout, PrivateConfig, Setting};
use crate::work_tree::{Hidden, Way};

const CONFIG_QUERY_DEADLINE: Duration = crate::command::time_allowed(Duration::from_secs(5));

const CONFIG_QUERY_STDOUT_CAP: u64 = 1024 * 1024;

const FILE_QUERY_DEADLINE: Duration = Duration::from_secs(60);

const FILE_QUERY_STDOUT_CAP: u64 = 256 * 1024 * 1024;

pub(crate) const SANDBOX_REACHES_IT: &str = "a sandboxed pane can write this repository";

const WRITE_SUBMODULES: &[&str] = &["checkout", "read-tree", "reset", "restore", "switch"];

const NEVER_ENTER_THE_WORK_TREE: &[&str] = &[
    "branch",
    "check-ref-format",
    "clone",
    "commit-tree",
    "config",
    "for-each-ref",
    "init",
    "ls-tree",
    "merge-base",
    "mktree",
    "pr",
    "rev-list",
    "rev-parse",
    "show-ref",
    "symbolic-ref",
    "update-ref",
    "var",
    "worktree",
    "write-tree",
];

const CHECK_IGNORE: &str = "check-ignore";

const LFS_DRIVER: &str = "lfs";

const EVERY_FILTER: &str = "*";

pub(crate) const SETTINGS_PANEFLOW_DECIDES: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("core.protectHFS", "true"),
    ("core.protectNTFS", "true"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("submodule.recurse", "false"),
    ("safe.bareRepository", "explicit"),
    ("worktree.useRelativePaths", "false"),
    #[cfg(windows)]
    ("core.ignoreCase", "true"),
];

#[derive(Clone, Copy, Debug)]
enum Values {
    Flag,
    FlagOr(&'static [&'static str]),
    Sharing,
    Number,
    NumberOr(&'static [&'static str]),
    Word(&'static [&'static str]),
    Exactly(&'static [&'static str]),
    RemoteName,
    Reference,
    Refspec,
    Text,
}

impl Values {
    fn accept(self, value: Option<&str>) -> bool {
        let Some(value) = value else {
            return matches!(self, Self::Flag | Self::FlagOr(_));
        };
        let one_of = |words: &[&str]| words.iter().any(|word| value.eq_ignore_ascii_case(word));
        match self {
            Self::Flag => one_of(FLAGS),
            Self::FlagOr(words) => one_of(FLAGS) || one_of(words),
            Self::Sharing => {
                one_of(FLAGS)
                    || one_of(&["group", "umask"])
                    || is_a_mode_only_the_group_shares(value)
            }
            Self::Number => is_a_number(value),
            Self::NumberOr(words) => is_a_number(value) || one_of(words),
            Self::Word(words) => one_of(words),
            Self::Exactly(words) => words.contains(&value),
            Self::RemoteName => is_a_remote_name(value),
            Self::Reference => is_a_reference(value),
            Self::Refspec => is_a_refspec(value),
            Self::Text => !value.contains(|c: char| c.is_control() && !"\n\t".contains(c)),
        }
    }
}

const FLAGS: &[&str] = &["", "0", "1", "false", "no", "off", "on", "true", "yes"];

const HASHES: &[&str] = &["sha1", "sha256"];

const HARMLESS_SETTINGS: &[(&str, Values)] = &[
    (
        "branch.autosetupmerge",
        Values::FlagOr(&["always", "inherit", "simple"]),
    ),
    (
        "branch.autosetuprebase",
        Values::Word(&["always", "local", "never", "remote"]),
    ),
    ("checkout.defaultremote", Values::RemoteName),
    (
        "core.abbrev",
        Values::NumberOr(&["auto", "false", "no", "off"]),
    ),
    ("core.autocrlf", Values::FlagOr(&["input"])),
    ("core.bare", Values::Flag),
    ("core.bigfilethreshold", Values::Number),
    ("core.checkstat", Values::Word(&["default", "minimal"])),
    ("core.compression", Values::Number),
    ("core.eol", Values::Word(&["crlf", "lf", "native"])),
    ("core.filemode", Values::Flag),
    ("core.ignorecase", Values::Flag),
    ("core.logallrefupdates", Values::FlagOr(&["always"])),
    ("core.longpaths", Values::Flag),
    ("core.precomposeunicode", Values::Flag),
    (FORMAT_VERSION, Values::Exactly(&["0", "1"])),
    ("core.safecrlf", Values::FlagOr(&["warn"])),
    ("core.sharedrepository", Values::Sharing),
    ("core.sparsecheckout", Values::Flag),
    ("core.sparsecheckoutcone", Values::Flag),
    ("core.symlinks", Values::Flag),
    ("core.trustctime", Values::Flag),
    (
        "diff.algorithm",
        Values::Word(&["default", "histogram", "minimal", "myers", "patience"]),
    ),
    ("diff.renamelimit", Values::Number),
    ("diff.renames", Values::FlagOr(&["copies", "copy"])),
    ("extensions.compatobjectformat", Values::Exactly(HASHES)),
    ("extensions.noop", Values::Flag),
    ("extensions.objectformat", Values::Exactly(HASHES)),
    ("extensions.partialclone", Values::RemoteName),
    ("extensions.preciousobjects", Values::Flag),
    (
        "extensions.refstorage",
        Values::Exactly(&["files", "reftable"]),
    ),
    ("extensions.relativeworktrees", Values::Flag),
    ("index.sparse", Values::Flag),
    ("lfs.repositoryformatversion", Values::Number),
    ("user.email", Values::Text),
    ("user.name", Values::Text),
];

const HARMLESS_SETTINGS_OF_A_NAME: &[(&str, &str, Values)] = &[
    ("branch", "description", Values::Text),
    ("branch", "merge", Values::Reference),
    ("branch", "pushremote", Values::RemoteName),
    (
        "branch",
        "rebase",
        Values::FlagOr(&["i", "interactive", "m", "merges"]),
    ),
    ("branch", "remote", Values::RemoteName),
    ("remote", "fetch", Values::Refspec),
    ("remote", "promisor", Values::Flag),
    ("submodule", "active", Values::Flag),
    (
        "submodule",
        "ignore",
        Values::Word(&["all", "dirty", "none", "untracked"]),
    ),
];

const VARIABLES_GIT_RUNS_FROM: [&str; 10] = [
    "EDITOR",
    "GIT_COMMON_DIR",
    "GIT_DIFFTOOL_EXTCMD",
    "GIT_DIR",
    "GIT_EDITOR",
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
    "GIT_SEQUENCE_EDITOR",
    "PAGER",
    "VISUAL",
];

const SECTIONS_NO_CHECKOUT_NEEDS: &[&str] = &["credential", "http", "include", "includeif", "url"];

const FORMAT_VERSION: &str = "core.repositoryformatversion";

const WORKTREE_CONFIGURATION: &str = "extensions.worktreeconfig";

const FILES_GIT_READS_RULES_FROM: [&str; 2] = ["core.attributesfile", "core.excludesfile"];

const RULES_CAP: u64 = 4 * 1024 * 1024;

fn is_a_number(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let digits = digits
        .strip_suffix(['k', 'K', 'm', 'M', 'g', 'G'])
        .unwrap_or(digits);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_a_remote_name(value: &str) -> bool {
    value == "."
        || value.split('/').all(|part| {
            part.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
                && !part.contains("..")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
}

fn is_a_mode_only_the_group_shares(value: &str) -> bool {
    value.len() <= 5
        && value.starts_with('0')
        && u32::from_str_radix(value, 8).is_ok_and(|mode| mode & !0o070 == 0o600)
}

fn is_a_reference(value: &str) -> bool {
    value.strip_prefix("refs/").is_some_and(|name| {
        name.split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with('.'))
            && !name.contains("..")
            && !name.contains(|c: char| c.is_control() || " ~^:?[\\".contains(c))
    })
}

fn is_a_refspec(value: &str) -> bool {
    let spec = value.strip_prefix(['+', '^']).unwrap_or(value);
    match spec.split_once(':') {
        Some((from, to)) => is_a_reference(from) && is_a_reference(to),
        None => is_a_reference(spec),
    }
}

enum Reach {
    Itself,
    Outside {
        git_dirs: Vec<PathBuf>,
        work_tree: Option<PathBuf>,
        followed: Vec<(PathBuf, PathBuf)>,
    },
}

struct Around<'a> {
    command: Option<&'a Command>,
    of_the_folder: Option<crate::directory_env::Env>,
}

impl<'a> Around<'a> {
    fn of(repository: &Repository, command: Option<&'a Command>) -> Self {
        let of_the_folder = command
            .is_none()
            .then(|| crate::directory_env::directory_env(&repository.cwd))
            .flatten();
        Self {
            command,
            of_the_folder,
        }
    }

    fn variable(&self, name: &str) -> Option<OsString> {
        if let Some(command) = self.command {
            return crate::shares::variable_of(command, name);
        }
        self.of_the_folder
            .iter()
            .flat_map(|variables| variables.iter())
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.into())
            .or_else(|| default_variable(name))
    }

    fn give_to(&self, question: &mut Command) {
        for (key, value) in self.command.into_iter().flat_map(Command::get_envs) {
            match value {
                Some(value) => question.env(key, value),
                None => question.env_remove(key),
            };
        }
        for (key, value) in self
            .of_the_folder
            .iter()
            .flat_map(|variables| variables.iter())
        {
            question.env(key, value);
        }
        question.envs(crate::command::ANSWER_IN_ENGLISH.iter().copied());
    }

    fn rules_kept_on_a_share(&self, root: &Path) -> Option<Vec<u8>> {
        let ask = ["config", "--type=path", "--get", "core.excludesFile"];
        let mut ask = git(GitProfile::Probe, ask);
        self.give_to(&mut ask);
        let places = crate::shares::UsersPlaces::by(|name| self.variable(name));
        let [default, _] = &places.rules;
        crate::left_out::rules_kept_on_a_share(default.as_deref(), ask, root)
    }

    fn variables_that_name_a_program(&self) -> Vec<Entry> {
        let entry = |key: &&str| {
            let value = self.variable(key)?.to_string_lossy().into_owned();
            Some(Entry {
                key: key.to_string(),
                value: Some(value),
            })
        };
        VARIABLES_GIT_RUNS_FROM.iter().filter_map(entry).collect()
    }

    fn places_of_ssh(&self) -> SshPlaces {
        SshPlaces::by(|name| self.variable(name))
    }

    fn settings_of_the_user(&self) -> UsersFiles {
        let places = crate::shares::UsersPlaces::by(|name| self.variable(name));
        let has_no_system = self.variable("GIT_CONFIG_NOSYSTEM").is_some_and(|value| {
            !["", "0", "false", "no", "off"]
                .iter()
                .any(|no| value == *no)
        });
        let system = match self.variable("GIT_CONFIG_SYSTEM") {
            _ if has_no_system => Vec::new(),
            Some(system) => Some(PathBuf::from(system))
                .filter(|system| !is_the_null_device(system))
                .into_iter()
                .collect(),
            None => crate::shares::system_settings()
                .iter()
                .flat_map(|listed| listed.to_str())
                .flat_map(str::lines)
                .map(PathBuf::from)
                .collect(),
        };
        UsersFiles {
            global: places.settings,
            system,
            rules: places.rules.into_iter().flatten().collect(),
            variables: Vec::new(),
        }
    }
}

fn share_it_comes_from(program: &Path, path: &OsStr) -> Option<PathBuf> {
    if program.is_absolute() {
        return is_on_a_share(program).then(|| program.to_path_buf());
    }
    let (shared, local): (Vec<PathBuf>, Vec<PathBuf>) =
        std::env::split_paths(path).partition(|folder| is_on_a_share(folder));
    let shared = shared.into_iter().next()?;
    let _refused = refused_unless_on_a_share(Path::new(""));
    let is_local = local.iter().any(|folder| {
        let program = folder.join(program).with_extension("exe");
        program.is_file()
    });
    (!is_local).then_some(shared)
}

fn default_variable(name: &str) -> Option<OsString> {
    crate::shares::variable_of(&git(GitProfile::Probe, ["config"]), name)
}

fn may_write_submodules(command: &Command) -> bool {
    let [subcommand, _] = crate::command::subcommand_and_operation(command);
    subcommand.is_some_and(|subcommand| WRITE_SUBMODULES.contains(&subcommand.as_str()))
        && !command
            .get_args()
            .any(|arg| arg == "--no-recurse-submodules")
}

struct Repository {
    cwd: PathBuf,
    git_dir: Option<PathBuf>,
    work_tree: Option<PathBuf>,
}

impl Repository {
    fn named_by(command: &Command) -> Self {
        let cwd = command
            .get_current_dir()
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        Self {
            git_dir: named_directory(command, "GIT_DIR", "--git-dir=", &cwd),
            work_tree: named_directory(command, "GIT_WORK_TREE", "--work-tree=", &cwd),
            cwd,
        }
    }

    fn refuse_a_share(&self) -> Result<(), String> {
        let named = std::iter::once(&self.cwd).chain(&self.git_dir);
        let on_a_share = cfg!(windows)
            .then(|| {
                named
                    .into_iter()
                    .find(|path| is_on_a_share(path) || is_on_a_share(&Way::to(path).real))
            })
            .flatten();
        on_a_share.map_or(Ok(()), |path| {
            Err(format!(
                "{} is not on a local drive. Paneflow keeps Git off network shares there. Move the \
                 repository to a local drive, or trust the folder in Settings, Worktrees",
                crate::work_tree::shown(path)
            ))
        })
    }

    fn discovered_roots(&self) -> Vec<PathBuf> {
        let cwd = real_path(&self.cwd);
        let _refused = refused_unless_on_a_share(&cwd);
        cwd.ancestors()
            .filter(|dir| dir.join(".git").symlink_metadata().is_ok())
            .map(Path::to_path_buf)
            .collect()
    }

    fn refuse_a_hidden_git_directory_below(&self, root: Option<&Path>) -> Result<(), String> {
        if root == Some(self.cwd.as_path()) {
            return Ok(());
        }
        let cwd = crate::repo::strip_verbatim_prefix(real_path(&self.cwd));
        for dir in cwd.ancestors().take_while(|dir| Some(*dir) != root) {
            let dot_git = dir.join(".git");
            if let Err(error) = dot_git.symlink_metadata()
                && !is_absent(&error)
            {
                refuse_if_a_pane_could_hide(Hidden::new(&dot_git, &error))?;
            }
        }
        Ok(())
    }

    fn discovered(&self) -> Option<(PathBuf, PathBuf)> {
        self.discovered_roots().into_iter().find_map(|root| {
            let root = crate::repo::strip_verbatim_prefix(root);
            let git_dir = crate::worktree::repo_git_dir(&root)?;
            is_there(&git_dir.join("HEAD"))
                .unwrap_or_default()
                .then_some((git_dir, root))
        })
    }

    fn judged_among(
        &self,
        folders: &[PathBuf],
        command: Option<&Command>,
        purpose: Purpose,
    ) -> Judged {
        if folders.is_empty() {
            return Judged::default();
        }
        let around = Around::of(self, command);
        let home = crate::shares::home_git_uses(|name| around.variable(name));
        let reach = self.reach_of(folders);
        let (git_dirs, work_tree) = match &reach {
            Reach::Itself => (Vec::new(), None),
            Reach::Outside {
                git_dirs,
                work_tree,
                ..
            } => (git_dirs.clone(), work_tree.clone()),
        };
        let bases: Vec<PathBuf> = match &reach {
            Reach::Itself => Vec::new(),
            Reach::Outside { .. } => {
                let started_in = std::iter::once(&self.cwd).chain(&work_tree);
                let mut bases: Vec<PathBuf> = started_in.chain(&git_dirs).cloned().collect();
                bases.sort();
                bases.dedup();
                bases
            }
        };
        let makes_a_git_directory = command.is_some_and(|command| {
            let [subcommand, _] = crate::command::subcommand_and_operation(command);
            subcommand.as_deref() == Some("worktree")
        });
        let is_local = match &reach {
            Reach::Itself => true,
            Reach::Outside { followed, .. } => followed
                .iter()
                .all(|(path, real)| !is_on_a_share(path) && !is_on_a_share(real)),
        };
        let holds_here = |condition: &str| self.is_included_when(condition, &around, is_local);
        let holds = |condition: &str| makes_a_git_directory || holds_here(condition);
        let variable = |name: &str| {
            let value = around.variable(name)?;
            Some(value.to_string_lossy().into_owned())
        };
        let is_for_a_setup = purpose == Purpose::ToRunAProgram;
        let mut own = Search::of(folders, bases, home, &holds, &variable);
        own.weighs_every_setting = is_for_a_setup;
        if matches!(reach, Reach::Itself) {
            own.here = self.discovered_roots().into_iter().take(1).collect();
            own.here.push(self.cwd.clone());
        }
        if let Reach::Outside { followed, .. } = &reach {
            own.starts_from(followed);
        }
        let through = |lead: &Lead| format!("{SANDBOX_REACHES_IT} through {lead}");
        let mut lead_of_a_setup = None;
        let mut because = match reach {
            Reach::Itself => Some(SANDBOX_REACHES_IT.to_string()),
            Reach::Outside { .. } => {
                lead_of_a_setup = own.in_the_repository(&git_dirs).err().map(Arc::new);
                lead_of_a_setup.as_deref().map(through)
            }
        };
        let reached_through_the_repository = because.is_some();
        let mut files = around.settings_of_the_user();
        if is_for_a_setup {
            files.variables = around.variables_that_name_a_program();
        }
        let mut search = own.when(&holds_here);
        let users = search.in_the_settings_of_the_user(&files);
        let may_use_ssh = [Purpose::ToAct, Purpose::ToRunAProgram].contains(&purpose);
        let ssh = may_use_ssh
            .then(|| {
                let places = around.places_of_ssh();
                let mut search = search.when(&holds_here);
                search.weighs_every_setting = false;
                let lead = search.in_what_ssh_uses(&places).err()?;
                Some(SshLedIntoAPane {
                    because: lead.told_of_ssh(folders),
                    beside: if self.discovered_roots().is_empty() {
                        Repositories::None
                    } else if reached_through_the_repository {
                        Repositories::OneAPaneWrites
                    } else {
                        Repositories::OneOfTheUser
                    },
                })
            })
            .flatten();
        let users = users.unwrap_or_else(|error| UsersSettings {
            failure: Some(error),
            ..UsersSettings::default()
        });
        if let Some(lead) = &users.lead {
            because.get_or_insert_with(|| {
                format!("a sandboxed pane can write your Git settings through {lead}")
            });
        }
        let updates_submodules =
            command.is_some_and(may_write_submodules) && search.updates_submodules();
        if because.is_none() && (updates_submodules || is_for_a_setup) {
            let lead = own.in_the_submodules_of(&git_dirs, work_tree.clone());
            lead_of_a_setup = lead.err().map(Arc::new);
            because = lead_of_a_setup.as_deref().map(through);
        }
        let lead_of_a_setup = lead_of_a_setup.or_else(|| users.lead.clone());
        let why_no_setup = lead_of_a_setup
            .filter(|_| is_for_a_setup)
            .map(|lead| lead.told_of_git(folders));
        let started_in = work_tree.clone().unwrap_or_else(|| self.cwd.clone());
        let shares = if because.is_some() {
            Shares::Kept
        } else {
            let data = (&*git_dirs, work_tree.as_deref());
            self.shares_beside_a_pane(&mut search, data, &around, purpose)
        };
        Judged {
            reached: because.map(|because| Reached {
                because,
                users: users.clone(),
            }),
            users,
            shares,
            ssh,
            why_no_setup,
            started_in: Some(started_in),
            kept_in_place: search.kept_in_place,
        }
    }

    fn shares_beside_a_pane(
        &self,
        search: &mut Search<'_>,
        (git_dirs, work_tree): (&[PathBuf], Option<&Path>),
        around: &Around<'_>,
        purpose: Purpose,
    ) -> Shares {
        let is_for_git = [Purpose::ToRead, Purpose::ToAct].contains(&purpose);
        if !cfg!(windows) || !is_for_git {
            return Shares::Kept;
        }
        let path = around.variable("PATH").unwrap_or_default();
        let program = match around.command {
            Some(command) => PathBuf::from(command.get_program()),
            None => PathBuf::from("git"),
        };
        if let Some(folder) = share_it_comes_from(&program, &path) {
            search.meets_a_share(&folder);
        }
        let [subcommand, _] = around
            .command
            .map_or([None, None], crate::command::subcommand_and_operation);
        let subcommand = subcommand.as_deref().unwrap_or_default();
        let data = Data {
            git_dirs,
            work_tree,
            lists_worktrees: subcommand == "worktree",
        };
        search.finds_the_shares_near(&data);
        if purpose == Purpose::ToRead && search.share_it_needs().is_none() {
            return Shares::Withheld { lead: None };
        }
        let args = around
            .command
            .map(crate::command::args_of_the_subcommand)
            .unwrap_or_default();
        let needs_a_share = search.share_it_needs().is_some();
        let left_out_of = |root: &Path| {
            let git_dir = git_dirs
                .iter()
                .find(|git_dir| git_dir.join("HEAD").is_file());
            let git_dir = git_dir.or(git_dirs.first());
            let rules = needs_a_share.then(|| around.rules_kept_on_a_share(root));
            let copies = crate::snapshot::PrivateFolder::for_settings();
            let copy = rules.flatten().zip(copies.as_ref().ok());
            let left_out = LeftOut {
                root,
                git_dir: git_dir.map_or(root, PathBuf::as_path),
                prepare: &|question| around.give_to(question),
                rules_of_the_user: copy.and_then(|(rules, copies)| copies.keep(&rules).ok()),
            };
            left_out.folders(subcommand, &args)
        };
        let enters = !NEVER_ENTER_THE_WORK_TREE.contains(&subcommand);
        let left_out_of: Option<LeftOutOf<'_>> = enters.then_some(&left_out_of);
        let Some(lead) = search.in_the_data(&data, left_out_of) else {
            return Shares::Kept;
        };
        match search.share_it_needs() {
            None => Shares::Withheld {
                lead: Some(lead.to_string()),
            },
            Some(share) => Shares::Needed(format!(
                "Git also needs {}, which is on a network share, and a sandboxed pane could choose \
                 another share for it through {lead}",
                crate::work_tree::readable(&crate::work_tree::shown(share))
            )),
        }
    }

    fn is_included_when(&self, condition: &str, around: &Around<'_>, is_local: bool) -> bool {
        const IN_A_REPOSITORY: &str = "gitdir:**";
        let ask = || -> Result<Vec<u8>, String> {
            let folder = crate::snapshot::PrivateFolder::for_settings()?;
            let kept = |text: &str| folder.keep(text.as_bytes());
            let mut text = String::new();
            for (condition, name) in [(IN_A_REPOSITORY, "found"), (condition, "holds")] {
                let marker = kept(&format!("[paneflow]\n\t{name} = true\n"))?;
                text += &crate::config_text::Entry {
                    key: format!("includeif.{condition}.path"),
                    value: Some(marker.display().to_string()),
                }
                .written();
            }
            let mut question = git(GitProfile::Probe, ["config", "--includes", "--name-only"]);
            question
                .arg("--file")
                .arg(kept(&text)?)
                .args(["--get-regexp", r"^paneflow\."]);
            around.give_to(&mut question);
            question
                .current_dir(&self.cwd)
                .env("GIT_CONFIG_GLOBAL", crate::command::no_repository())
                .env("GIT_CONFIG_NOSYSTEM", "1");
            if let Some(git_dir) = &self.git_dir {
                question.env("GIT_DIR", git_dir);
            }
            crate::command::record_question(&mut question).map_err(|error| error.to_string())?;
            let question = if is_local {
                Launch::without_network_shares(question)
            } else {
                question.into()
            };
            paneflow_process::run_with_timeout(
                question,
                CONFIG_QUERY_DEADLINE,
                CONFIG_QUERY_STDOUT_CAP,
            )
            .map(|answer| answer.stdout)
            .map_err(|error| error.to_string())
        };
        ask().map_or(true, |answer| {
            let answer = String::from_utf8_lossy(&answer);
            let has = |name: &str| answer.lines().any(|line| line.trim_end() == name);
            has("paneflow.holds") || !has("paneflow.found")
        })
    }

    fn reach_of(&self, folders: &[PathBuf]) -> Reach {
        let folders: Vec<FolderPlace> = folders.iter().map(|folder| place_of(folder)).collect();
        let followed = std::cell::RefCell::new(Vec::<(PathBuf, PathBuf)>::new());
        let is_reached = |path: &PathBuf| {
            let is_known = |(known, _): &(PathBuf, PathBuf)| known.as_os_str() == path.as_os_str();
            if followed.borrow().iter().any(is_known) {
                return false;
            }
            let way = Way::to(path);
            let is_in_a_folder =
                |place: &FolderPlace| folders.iter().any(|folder| folder.holds(place));
            if way.hidden.is_some() || way.places().iter().any(is_in_a_folder) {
                return true;
            }
            followed.borrow_mut().push((path.clone(), way.real));
            false
        };
        if is_reached(&self.cwd) {
            return Reach::Itself;
        }
        let mut git_dirs = Vec::new();
        let mut roots = Vec::new();
        match &self.git_dir {
            Some(git_dir) => git_dirs.extend(with_common_dir(git_dir.clone())),
            None => {
                roots = self.discovered_roots();
                for root in &roots {
                    git_dirs.extend(with_common_dir(root.join(".git")));
                    if let Some(named) = crate::worktree::named_in_the_git_file_of(root) {
                        git_dirs.extend(with_common_dir(root.join(named)));
                    }
                }
            }
        }
        let work_tree = self.work_tree.clone().or_else(|| roots.first().cloned());
        let holds_a_folder = |work_tree: &PathBuf| {
            let work_tree = place_of(&real_path(work_tree));
            folders.iter().any(|folder| work_tree.holds(folder))
        };
        let read_by_git = git_dirs.iter().chain(&roots).chain(&work_tree);
        if read_by_git.into_iter().any(is_reached) || work_tree.as_ref().is_some_and(holds_a_folder)
        {
            return Reach::Itself;
        }
        Reach::Outside {
            git_dirs,
            work_tree,
            followed: followed.into_inner(),
        }
    }

    fn at(folder: &Path) -> Self {
        Self {
            cwd: folder.to_path_buf(),
            git_dir: None,
            work_tree: None,
        }
    }

    fn located(&self, only_reads: bool) -> Result<Option<Located>, String> {
        match &self.git_dir {
            Some(git_dir) => {
                let work_tree = self.work_tree.as_deref().filter(|_| !only_reads);
                Located::at(git_dir, work_tree).map(Some)
            }
            None => {
                let discovered = self.discovered();
                let root = discovered.as_ref().map(|(_, root)| root.as_path());
                self.refuse_a_hidden_git_directory_below(root)?;
                discovered
                    .map(|(git_dir, root)| Located::at(&git_dir, Some(&root)))
                    .transpose()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NamedBack {
    ByItsPlace,
    OnlyByItsConfiguration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Located {
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    root: Option<PathBuf>,
    named_back: NamedBack,
}

impl Located {
    fn at(git_dir: &Path, root: Option<&Path>) -> Result<Self, String> {
        let real = |path: &Path| {
            crate::pointers::canonical(path).map_err(|error| {
                format!(
                    "its git directory {} cannot be found: {error}",
                    path.display()
                )
            })
        };
        let git_dir = real(git_dir)?;
        let root = root.map(real).transpose()?;
        let elsewhere = || {
            format!(
                "its git directory {} does not name this folder back",
                crate::repo::strip_verbatim_prefix(git_dir.clone()).display()
            )
        };
        let pointer = git_dir.join("commondir");
        let mut named_back = NamedBack::ByItsPlace;
        let common_dir = if let Some(named) = crate::pointers::read(&pointer)? {
            let named = without_line_end(&named);
            let common_dir = real(&place_named_in(&pointer, &git_dir, named)?)?;
            if git_dir.parent() != Some(&common_dir.join("worktrees"))
                || root
                    .as_ref()
                    .is_some_and(|root| !crate::worktree::is_the_git_dir_of(&git_dir, root))
            {
                return Err(elsewhere());
            }
            common_dir
        } else {
            if root
                .as_ref()
                .is_some_and(|root| !place_of(root).holds(&place_of(&git_dir)))
            {
                named_back = NamedBack::OnlyByItsConfiguration;
            }
            git_dir.clone()
        };
        Ok(Self {
            git_dir: crate::repo::strip_verbatim_prefix(git_dir),
            common_dir: crate::repo::strip_verbatim_prefix(common_dir),
            root: root.map(crate::repo::strip_verbatim_prefix),
            named_back,
        })
    }

    pub(crate) fn root_apart_from_its_git_directory(&self) -> Option<&Path> {
        self.root
            .as_deref()
            .filter(|root| !place_of(root).holds(&place_of(&self.common_dir)))
    }

    fn folder_git_starts_in(&self) -> Option<PathBuf> {
        let listed = || {
            let file = self.git_dir.join("gitdir");
            let named = crate::pointers::read(&file).ok()??;
            let pointer = place_named_in(&file, &self.git_dir, without_line_end(&named));
            Some(pointer.ok()?.parent()?.to_path_buf())
        };
        let beside = || {
            (self.git_dir.file_name() == Some(OsStr::new(".git")))
                .then(|| self.git_dir.parent().map(Path::to_path_buf))
                .flatten()
        };
        self.root.clone().or_else(beside).or_else(listed)
    }

    fn accepts(&self, configured: &Configured) -> Result<(), String> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let config = self.git_dir.join("config");
        let named = configured.work_tree.as_ref();
        let place = named
            .map(|named| place_named_in(&config, &self.git_dir, named))
            .transpose()?;
        match place.zip(named) {
            Some((place, named)) if real_path(&place) != real_path(root) => {
                Err(format!("its core.worktree names another folder: {named}"))
            }
            None if self.named_back == NamedBack::OnlyByItsConfiguration => Err(format!(
                "its git directory {} does not name this folder back: {}. If you put it there \
                 yourself, trust the folder in Settings, Worktrees, or run: git \
                 --git-dir=\"<git directory>\" config core.worktree \"<folder>\"",
                self.git_dir.display(),
                root.display()
            )),
            _ => Ok(()),
        }
    }
}

fn accepted(
    repository: &Repository,
    reached: &Reached,
    only_reads: bool,
) -> Result<Option<(Located, Configured)>, ProcError> {
    let _refused = crate::shares::refused_here().map_err(|reason| reached.refusal(reason))?;
    repository
        .refuse_a_share()
        .map_err(|reason| reached.refusal(reason))?;
    let located = repository
        .located(only_reads)
        .map_err(|reason| reached.refusal(reason))?;
    let Some(located) = located else {
        return Ok(None);
    };
    refuse_shares_git_would_read(&located).map_err(|reason| reached.refusal(reason))?;
    let mut configured = Configured::read(&located, reached)?;
    configured
        .filters
        .extend(reached.users.filters.iter().cloned());
    located
        .accepts(&configured)
        .map_err(|reason| reached.refusal(reason))?;
    Ok(Some((located, configured)))
}

pub(crate) fn located_in(folder: &Path) -> Result<Option<Located>, String> {
    Repository::at(folder).located(false)
}

pub(crate) fn accepted_in(folder: &Path) -> Result<Option<Located>, String> {
    let repository = Repository::at(folder);
    let Some(reached) = reached_from_a_sandbox(&repository) else {
        return repository.located(false);
    };
    accepted(&repository, &reached, false)
        .map(|accepted| accepted.map(|(located, _)| located))
        .map_err(|error| error.to_string())
}

pub(crate) fn common_dir_of_a_restricted(folder: &Path) -> Result<Option<PathBuf>, String> {
    let repository = Repository::at(folder);
    let Some(reached) = reached_from_a_sandbox(&repository) else {
        return Ok(None);
    };
    accepted(&repository, &reached, false)
        .map_err(|error| error.to_string())?
        .map(|(located, _)| Some(located.common_dir))
        .ok_or_else(|| reached.refusal("it is not a git repository").to_string())
}

fn named_directory(command: &Command, key: &str, option: &str, cwd: &Path) -> Option<PathBuf> {
    let from_env = command
        .get_envs()
        .find(|(name, _)| *name == key)
        .and_then(|(_, value)| value)
        .map(OsStr::to_os_string);
    let from_args = || {
        command.get_args().find_map(|arg| {
            arg.to_str()
                .and_then(|arg| arg.strip_prefix(option))
                .map(OsString::from)
        })
    };
    from_env.or_else(from_args).map(|dir| cwd.join(dir))
}

pub(crate) fn with_common_dir(git_dir: PathBuf) -> impl Iterator<Item = PathBuf> {
    let common_dir = crate::repo::common_dir_named_in(&git_dir);
    std::iter::once(git_dir).chain(common_dir)
}

fn real_path(path: &Path) -> PathBuf {
    crate::pointers::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

struct Reached {
    because: String,
    users: UsersSettings,
}

impl Reached {
    fn refusal(&self, reason: impl std::fmt::Display) -> ProcError {
        ProcError::Refused(format!("{}, and {reason}", self.because))
    }
}

#[must_use = "the settings Git was given are removed with it"]
pub struct SettingsKept {
    _copies: Option<Arc<crate::snapshot::PrivateFolder>>,
    _in_place: Vec<Arc<File>>,
    left_out: crate::search_path::LeftOut,
    ssh: Option<String>,
}

impl SettingsKept {
    pub fn explain(&self, output: &mut paneflow_process::BoundedOutput) {
        self.left_out.explain(output);
        if let Some(told) = self.why_ssh_did_not_run(&output.stderr)
            && !output.status.success()
        {
            let ended = output.stderr.trim_ascii_end().len();
            output.stderr.truncate(ended);
            output
                .stderr
                .extend_from_slice(format!("\n{told}\n").as_bytes());
        }
    }

    pub(crate) fn why_ssh_did_not_run(&self, stderr: &[u8]) -> Option<&str> {
        let told = self.ssh.as_deref()?;
        let is_told = String::from_utf8_lossy(stderr).contains(told);
        is_told.then_some(told)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    OnlyToKnowWhoReachesIt,
    ToRead,
    ToAct,
    ToRunAProgram,
}

impl Purpose {
    fn of(command: &Command) -> Self {
        if is_probe(command) && !crate::command::may_fetch(command) {
            Self::ToRead
        } else {
            Self::ToAct
        }
    }
}

#[derive(Default)]
enum Shares {
    #[default]
    Kept,
    Withheld {
        lead: Option<String>,
    },
    Needed(String),
}

struct SshLedIntoAPane {
    because: String,
    beside: Repositories,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Repositories {
    None,
    OneAPaneWrites,
    OneOfTheUser,
}

fn has_a_remote_over_ssh(command: &Command) -> bool {
    let ask = |question: &[&str]| {
        let mut ask = git(GitProfile::Probe, question);
        if let Some(folder) = command.get_current_dir() {
            ask.current_dir(folder);
        }
        let around = Around {
            command: Some(command),
            of_the_folder: None,
        };
        around.give_to(&mut ask);
        let answer = crate::shares::answer_to(ask).ok()?;
        let is_answered = answer.status.success() || answer.status.code() == Some(1);
        is_answered.then(|| String::from_utf8_lossy(&answer.stdout).into_owned())
    };
    let remotes = ask(&["remote", "-v"]);
    let of_branches = ask(&["config", "--get-regexp", r"^branch\..*\.(push)?remote$"]);
    let (Some(remotes), Some(of_branches)) = (remotes, of_branches) else {
        return true;
    };
    let mut addresses = remotes
        .lines()
        .filter_map(|line| line.split('\t').nth(1))
        .chain(
            of_branches
                .lines()
                .filter_map(|line| line.rsplit(' ').next()),
        );
    addresses.any(is_an_address_of_ssh)
}

pub(crate) fn is_an_address_of_ssh(address: &str) -> bool {
    if let Some((scheme, _)) = address.split_once("://") {
        return scheme.to_lowercase().contains("ssh");
    }
    let host = address.split_once(':').map_or("", |(host, _)| host);
    let is_a_drive = cfg!(windows) && host.len() == 1;
    !host.is_empty() && !is_a_drive && !host.contains('/')
}

impl SshLedIntoAPane {
    fn keep_out_of(&self, command: &mut Command) -> Result<String, String> {
        let program = Path::new(command.get_program()).file_stem();
        let asks_ssh_itself = program.is_some_and(|name| name.eq_ignore_ascii_case("gh"));
        let may_ask = || match self.beside {
            Repositories::None => false,
            Repositories::OneAPaneWrites => true,
            Repositories::OneOfTheUser => has_a_remote_over_ssh(command),
        };
        if asks_ssh_itself && may_ask() {
            return Err(format!("Paneflow does not run gh, {}", self.because));
        }
        let told = format!("error: Paneflow does not run ssh for Git, {}", self.because);
        let quoted = told.replace('\'', r"'\''");
        command
            .env(
                "GIT_SSH_COMMAND",
                format!("printf '%s\\n' '{quoted}' >&2; false"),
            )
            .env("GIT_SSH_VARIANT", "ssh");
        Ok(told)
    }
}

#[derive(Default)]
pub(crate) struct Judged {
    reached: Option<Reached>,
    users: UsersSettings,
    shares: Shares,
    ssh: Option<SshLedIntoAPane>,
    why_no_setup: Option<String>,
    started_in: Option<PathBuf>,
    kept_in_place: Vec<Arc<File>>,
}

impl Judged {
    pub(crate) fn is_reached(&self) -> bool {
        self.reached.is_some()
    }

    pub(crate) fn keeps_off_shares(&self) -> Result<bool, String> {
        match &self.shares {
            Shares::Kept => Ok(false),
            Shares::Withheld { .. } => Ok(true),
            Shares::Needed(why_not) => Err(why_not.clone()),
        }
    }

    pub(crate) fn keep_panes_out_of_the_settings_of(
        &self,
        command: &mut Command,
    ) -> Result<SettingsKept, String> {
        if let Some(failure) = &self.users.failure {
            return Err(failure.clone());
        }
        self.users.give_to(command);
        let ssh = self.ssh.as_ref();
        let ssh = ssh.map(|ssh| ssh.keep_out_of(command)).transpose()?;
        let started_in = self.started_in.as_deref();
        let left_out = crate::search_path::keep_panes_out_of_the_path_of(command, started_in);
        Ok(SettingsKept {
            _copies: self.users.copies.clone(),
            _in_place: self.kept_in_place.clone(),
            left_out: left_out.map_err(|error| error.to_string())?,
            ssh,
        })
    }
}

pub fn is_restricted(cwd: &Path, folders: &[PathBuf]) -> bool {
    Repository::at(cwd)
        .judged_among(folders, None, Purpose::OnlyToKnowWhoReachesIt)
        .is_reached()
}

pub(crate) fn a_sandbox_reaches(folder: &Path) -> bool {
    reached_from_a_sandbox(&Repository::at(folder)).is_some()
}

pub(crate) fn reads_without_shares(folder: &Path) -> Result<bool, String> {
    let judged = judged(&Repository::at(folder), None, Purpose::ToRead);
    Ok(judged.is_reached() || judged.keeps_off_shares()?)
}

pub(crate) fn asks_without_shares(question: &Command) -> Result<bool, String> {
    let repository = Repository::named_by(question);
    judged(&repository, Some(question), Purpose::ToRead).keeps_off_shares()
}

fn reached_from_a_sandbox(repository: &Repository) -> Option<Reached> {
    judged(repository, None, Purpose::OnlyToKnowWhoReachesIt).reached
}

pub(crate) fn keep_panes_out_of_a_setup(
    command: &mut Command,
    folder: &Path,
) -> Result<Option<String>, String> {
    let judged = judged(
        &Repository::at(folder),
        Some(command),
        Purpose::ToRunAProgram,
    );
    if let Some(failure) = judged.users.failure {
        return Err(failure);
    }
    if let Some(because) = judged.why_no_setup {
        return Err(format!("Paneflow does not start this setup, {because}"));
    }
    let ssh = judged.ssh.map(|ssh| ssh.keep_out_of(command));
    ssh.transpose()
}

pub(crate) fn judged_for(command: &Command, folder: &Path) -> Judged {
    judged(&Repository::at(folder), Some(command), Purpose::ToAct)
}

fn judged(repository: &Repository, command: Option<&Command>, purpose: Purpose) -> Judged {
    let Some(home) = home() else {
        return Judged::default();
    };
    match paneflow_home::sandboxed_folders_in(&home) {
        Ok(folders) => repository.judged_among(&folders, command, purpose),
        Err(error) => {
            log::warn!("git: {error}");
            let because = format!("Paneflow has to assume that {SANDBOX_REACHES_IT} ({error})");
            Judged {
                ssh: Some(SshLedIntoAPane {
                    because: format!("because {because}. {}", crate::search_path::WAY_OUT),
                    beside: Repositories::OneAPaneWrites,
                }),
                reached: Some(Reached {
                    because,
                    users: UsersSettings::default(),
                }),
                ..Judged::default()
            }
        }
    }
}

pub(crate) struct Withheld {
    because: String,
    private: Option<PrivateConfig>,
    _claim: Option<paneflow_home::FolderClaim>,
    _refused: crate::shares::SharesRefused,
}

impl Withheld {
    pub(crate) fn because(&self) -> &str {
        &self.because
    }

    pub(crate) fn finish(self, output: &mut paneflow_process::BoundedOutput) {
        if let Some(private) = self.private {
            private.finish(output);
        }
    }
}

pub(crate) struct Held {
    pub withheld: Option<Withheld>,
    without_shares: Option<(Option<String>, crate::shares::SharesRefused)>,
    kept: SettingsKept,
}

impl Held {
    pub(crate) fn is_only_off_shares(&self) -> bool {
        self.without_shares.is_some()
    }

    pub(crate) fn finish(self, output: &mut paneflow_process::BoundedOutput) {
        self.kept.explain(output);
        if let Some((Some(lead), _)) = &self.without_shares
            && !output.status.success()
        {
            let ended = output.stderr.trim_ascii_end().len();
            output.stderr.truncate(ended);
            let reason = format!(
                " (Paneflow kept Git off network shares, because {SANDBOX_REACHES_IT} through \
                 {lead})\n"
            );
            output.stderr.extend_from_slice(reason.as_bytes());
        }
        if let Some(withheld) = self.withheld {
            withheld.finish(output);
        }
    }
}

pub(crate) fn withhold_repository_commands(command: &mut Command) -> Result<Held, ProcError> {
    let repository = Repository::named_by(command);
    let judged = judged(&repository, Some(command), Purpose::of(command));
    let kept = judged
        .keep_panes_out_of_the_settings_of(command)
        .map_err(ProcError::Refused)?;
    let without_shares = match judged.shares {
        Shares::Kept => None,
        Shares::Needed(why_not) => return Err(ProcError::Refused(why_not)),
        Shares::Withheld { lead } => {
            let refused = crate::shares::refused_here().map_err(ProcError::Refused)?;
            Some((lead, refused))
        }
    };
    let withheld = judged
        .reached
        .map(|reached| withheld_from(command, &repository, reached))
        .transpose()?;
    Ok(Held {
        withheld,
        without_shares,
        kept,
    })
}

fn withheld_from(
    command: &mut Command,
    repository: &Repository,
    reached: Reached,
) -> Result<Withheld, ProcError> {
    let only_reads = is_probe(command);
    let refused = |reason: String| reached.refusal(reason);
    let shares = crate::shares::refused_here().map_err(refused)?;
    repository.refuse_a_share().map_err(refused)?;
    let Some(located) = repository.located(only_reads).map_err(refused)? else {
        command.env("GIT_DIR", crate::command::no_repository());
        return Ok(Withheld {
            because: reached.because,
            private: None,
            _claim: None,
            _refused: shares,
        });
    };
    let claim = if only_reads {
        None
    } else {
        Some(crate::work_tree::claim_to_write_in(&located).map_err(refused)?)
    };
    let Some((found_again, configured)) = accepted(repository, &reached, only_reads)?
        .filter(|(found_again, _)| *found_again == located)
    else {
        return Err(reached.refusal("it changed while Paneflow checked it"));
    };
    let rules = read_rules(&configured, &found_again, &reached)?;
    let Located {
        git_dir,
        common_dir,
        root,
        ..
    } = found_again;
    if configured.settings.is_empty()
        && std::fs::metadata(common_dir.join("config")).is_ok_and(|config| config.len() > 0)
    {
        return Err(reached.refusal("git does not read its configuration"));
    }
    let root = root.filter(|_| repository.git_dir.is_none());
    let bare = root.is_some()
        && configured.bare
        && configured.work_tree.is_none()
        && git_dir == common_dir;
    let layout = Layout {
        git_dir: &git_dir,
        common_dir: &common_dir,
        work_tree: root
            .as_deref()
            .filter(|_| !bare && repository.work_tree.is_none()),
        bare,
        only_reads,
    };
    let private =
        PrivateConfig::give_to(command, &layout, &configured.settings).map_err(|error| {
            reached.refusal(format!(
                "Paneflow cannot keep its configuration apart: {error}"
            ))
        })?;
    let mut settings: Vec<(String, String)> = SETTINGS_PANEFLOW_DECIDES
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    settings.push((
        "core.hooksPath".to_string(),
        crate::command::no_hooks_path().display().to_string(),
    ));
    for (key, read) in rules {
        let copy = private
            .keep(key, &read)
            .map_err(|error| reached.refusal(format!("Paneflow cannot copy its {key}: {error}")))?;
        settings.push((key.to_string(), copy.display().to_string()));
    }
    let withheld = if only_reads {
        NEUTRALIZED_FILTER_SETTINGS
    } else {
        REFUSING_FILTER_SETTINGS
    };
    for driver in &configured.filters {
        for (setting, value) in withheld {
            settings.push((format!("filter.{driver}.{setting}"), (*value).to_string()));
        }
    }
    crate::command::push_config(command, settings);
    crate::command::withhold_lazy_fetch(command);
    Ok(Withheld {
        because: reached.because,
        private: Some(private),
        _claim: claim,
        _refused: shares,
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FilteredFiles<'a> {
    WrittenBySwitchingTo(&'a str),
    WrittenByANewCheckoutOf(&'a str),
    StoredFrom {
        git_dir: &'a Path,
        kept_out: &'a [String],
    },
}

pub(crate) fn refuse_files_of_withheld_filters(
    folder: &Path,
    files: FilteredFiles<'_>,
) -> Result<(), String> {
    let mut repository = Repository {
        cwd: folder.to_path_buf(),
        git_dir: None,
        work_tree: None,
    };
    if let FilteredFiles::StoredFrom { git_dir, .. } = files {
        repository.git_dir = Some(git_dir.to_path_buf());
        repository.work_tree = Some(folder.to_path_buf());
    } else if let Some(root) = repository.discovered_roots().into_iter().next() {
        repository.cwd = crate::repo::strip_verbatim_prefix(root);
    }
    let Some(reached) = reached_from_a_sandbox(&repository) else {
        return Ok(());
    };
    let withheld = accepted(&repository, &reached, false)
        .map_err(|error| error.to_string())?
        .map(|(_, configured)| configured.filters)
        .unwrap_or_default();
    if withheld.is_empty() {
        return Ok(());
    }
    refuse_a_file_of(&repository, files, &withheld, &reached)
}

pub(crate) fn refuse_withheld_filters_in_a_new_checkout(
    private_git_dir: &Path,
    commit: &str,
    known: &KnownRepository,
) -> Result<(), String> {
    if known.withheld_filters.is_empty() {
        return Ok(());
    }
    let repository = Repository {
        cwd: private_git_dir.to_path_buf(),
        git_dir: Some(private_git_dir.to_path_buf()),
        work_tree: None,
    };
    let files = FilteredFiles::WrittenByANewCheckoutOf(commit);
    refuse_a_file_of(&repository, files, &known.withheld_filters, &known.reached)
}

fn refuse_a_file_of(
    repository: &Repository,
    files: FilteredFiles<'_>,
    withheld: &BTreeSet<String>,
    reached: &Reached,
) -> Result<(), String> {
    let named = files_of_a_filter(repository, files, withheld).map_err(|error| {
        reached
            .refusal(format!(
                "Paneflow cannot tell which files use the filters its own configuration sets ({}): {error}",
                withheld.iter().cloned().collect::<Vec<_>>().join(", ")
            ))
            .to_string()
    })?;
    match named {
        None => Ok(()),
        Some((file, driver)) if reached.users.filters.contains(&driver) => Err(reached
            .refusal(format!(
                "your own Git settings set the filter \"{driver}\", which {file} uses. Paneflow does \
                 not run that filter while a sandboxed pane could change it, and the file would be \
                 wrong without it. Close that pane, then trust its folder in Settings, Worktrees"
            ))
            .to_string()),
        Some((file, driver)) => Err(reached
            .refusal(format!(
                "its own configuration sets the filter \"{driver}\", which {file} uses. Paneflow does not run that filter, and the file would be wrong without it. Run git in a terminal if you trust this repository"
            ))
            .to_string()),
    }
}

fn files_of_a_filter(
    repository: &Repository,
    files: FilteredFiles<'_>,
    drivers: &BTreeSet<String>,
) -> Result<Option<(String, String)>, String> {
    let changed_here = ["diff-files", "--name-only", "-z", "--ignore-submodules=all"];
    let (listed, attribute_sources) = match files {
        FilteredFiles::WrittenBySwitchingTo(target) => {
            let target = resolved_commit(repository, target)?;
            let range = ["diff-tree", "-r", "--name-only", "-z", "--no-renames"];
            let written = match ask(repository, range.into_iter().chain(["HEAD", &target]), None) {
                Ok(written) => written,
                Err(_) => files_in(repository, &target)?,
            };
            let changed = ask(repository, changed_here, None)?;
            ([written, changed].concat(), vec![Some(target), None])
        }
        FilteredFiles::WrittenByANewCheckoutOf(target) => {
            let target = resolved_commit(repository, target)?;
            (files_in(repository, &target)?, vec![Some(target)])
        }
        FilteredFiles::StoredFrom { kept_out, .. } => {
            let stored = ["ls-files", "-z", "-c", "-o", "--exclude-standard", "--"];
            let kept_out = kept_out.iter().map(String::as_str);
            let stored = stored.into_iter().chain(["."]).chain(kept_out);
            (ask(repository, stored, None)?, vec![None])
        }
    };
    if listed.is_empty() {
        return Ok(None);
    }
    let mut names = listed.split(|byte| *byte == 0);
    if names.any(|name| !name.is_empty() && crate::snapshot::names_a_place_outside(name)) {
        return Err("it names a file outside of its folder".to_string());
    }
    for source in attribute_sources {
        let source = source.map(|commit| format!("--source={commit}"));
        let query = ["check-attr", "-z", "--stdin"]
            .into_iter()
            .chain(source.as_deref())
            .chain(["filter"]);
        let attributes = ask(repository, query, Some(listed.clone()))?;
        let fields: Vec<&[u8]> = attributes.split(|byte| *byte == 0).collect();
        let named = fields.as_chunks::<3>().0.iter().find(|[_, _, driver]| {
            std::str::from_utf8(driver).is_ok_and(|driver| {
                drivers.contains(driver)
                    || drivers.contains(EVERY_FILTER)
                        && !["set", "unset", "unspecified"].contains(&driver)
            })
        });
        if let Some([file, _, driver]) = named {
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            return Ok(Some((text(file), text(driver))));
        }
    }
    Ok(None)
}

#[cfg(windows)]
pub(crate) fn files_a_switch_may_change(
    checkout: &Path,
    target: &str,
) -> Result<(PathBuf, Vec<String>), String> {
    const SUBMODULE: &str = "160000";
    let mut repository = Repository {
        cwd: checkout.to_path_buf(),
        git_dir: None,
        work_tree: None,
    };
    let root = repository
        .discovered_roots()
        .into_iter()
        .next()
        .ok_or_else(|| format!("{} is not a git repository", checkout.display()))?;
    repository.cwd = root.clone();
    let target = resolved_commit(&repository, target)?;
    let indexed = ask(&repository, ["ls-files", "-s", "-z"], None)?;
    let list = ["ls-tree", "-r", "--full-tree", "-z", &target];
    let committed = ask(&repository, list, None)?;
    let mut files = Vec::new();
    for listed in [indexed, committed] {
        let listed = String::from_utf8(listed)
            .map_err(|_| "a file name in this repository is not UTF-8".to_string())?;
        files.extend(
            listed
                .split('\0')
                .filter(|entry| !entry.starts_with(SUBMODULE))
                .filter_map(|entry| entry.split_once('\t'))
                .map(|(_, name)| name.to_string()),
        );
    }
    Ok((root, files))
}

fn resolved_commit(repository: &Repository, target: &str) -> Result<String, String> {
    let named = |name: String| {
        let commit = format!("{name}^{{commit}}");
        let verify = ["rev-parse", "--verify", "--quiet", "--end-of-options"];
        ask(
            repository,
            verify.into_iter().chain([commit.as_str()]),
            None,
        )
    };
    let tracked = || {
        let pattern = format!("refs/remotes/*/{target}");
        let list = ["for-each-ref", "--count=1", "--format=%(objectname)"];
        ask(repository, list.into_iter().chain([pattern.as_str()]), None)
    };
    let found = named(format!("refs/heads/{target}"))
        .or_else(|_| named(target.to_string()))
        .or_else(|_| tracked())?;
    let commit = String::from_utf8_lossy(&found).trim().to_string();
    if commit.is_empty() {
        return Err(format!("{target} names no commit"));
    }
    Ok(commit)
}

pub(crate) fn give_the_sparse_checkout_of(folder: &Path, new_git_dir: &Path) -> Result<(), String> {
    let repository = Repository {
        cwd: folder.to_path_buf(),
        git_dir: None,
        work_tree: None,
    };
    let Some(reached) = reached_from_a_sandbox(&repository) else {
        return Ok(());
    };
    let configured = accepted(&repository, &reached, false).map_err(|error| error.to_string())?;
    for setting in configured
        .into_iter()
        .flat_map(|(_, configured)| configured.settings)
    {
        if setting.of_one_worktree && is_sparse_checkout_setting(&setting.key) {
            let value = setting.value.as_deref().unwrap_or("true");
            crate::private_config::config_file(
                &new_git_dir.join("config.worktree"),
                &[&setting.key, value],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn is_sparse_checkout_setting(key: &str) -> bool {
    matches!(
        key,
        "core.sparsecheckout" | "core.sparsecheckoutcone" | "index.sparse"
    )
}

fn files_in(repository: &Repository, commit: &str) -> Result<Vec<u8>, String> {
    let list = ["ls-tree", "-r", "--full-tree", "--name-only", "-z", commit];
    ask(repository, list, None)
}

fn ask<'a>(
    repository: &Repository,
    args: impl IntoIterator<Item = &'a str>,
    stdin: Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let args: Vec<&str> = args.into_iter().collect();
    let mut query = git(GitProfile::Probe, &args);
    query
        .current_dir(&repository.cwd)
        .env("GIT_NO_LAZY_FETCH", "1");
    if let Some(git_dir) = &repository.git_dir {
        query.env("GIT_DIR", git_dir);
    }
    if let Some(work_tree) = &repository.work_tree {
        query.env("GIT_WORK_TREE", work_tree);
    }
    let (output, truncated) = crate::command::run_feeding_stdin_keeping_stdout_head(
        query,
        stdin.unwrap_or_default(),
        FILE_QUERY_DEADLINE,
        FILE_QUERY_STDOUT_CAP,
    )
    .map_err(|error| error.of(&format!("git {}", args[0])))?;
    if truncated {
        return Err(format!("git {} listed too much to check", args[0]));
    }
    let found_nothing = args[0] == CHECK_IGNORE && output.status.code() == Some(1);
    if !output.status.success() && !found_nothing {
        return Err(format!(
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrackedNames {
    #[cfg(windows)]
    MayBeIgnored,
    AreNotIgnored,
}

pub(crate) fn ignored_among(
    checkout: &Path,
    git_dir: &Path,
    names: &[String],
    tracked: TrackedNames,
) -> Result<BTreeSet<String>, String> {
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let repository = Repository {
        cwd: checkout.to_path_buf(),
        git_dir: Some(git_dir.to_path_buf()),
        work_tree: Some(checkout.to_path_buf()),
    };
    let whatever_is_tracked = (tracked != TrackedNames::AreNotIgnored).then_some("--no-index");
    let query = [CHECK_IGNORE, "-z", "--stdin"];
    let query = query.into_iter().chain(whatever_is_tracked);
    let ignored = ask(&repository, query, Some(names.join("\0").into_bytes()))?;
    let ignored = String::from_utf8_lossy(&ignored);
    Ok(ignored.split('\0').map(str::to_string).collect())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Configured {
    filters: BTreeSet<String>,
    work_tree: Option<String>,
    bare: bool,
    settings: Vec<Setting>,
    rules: BTreeMap<&'static str, String>,
}

pub(crate) struct KnownRepository {
    pub located: Located,
    pub settings: Vec<Setting>,
    pub settings_of_the_user: Vec<Setting>,
    pub rules: Vec<(&'static str, Vec<u8>)>,
    pub withheld_filters: BTreeSet<String>,
    reached: Reached,
}

pub(crate) fn known_repository(folder: &Path) -> Result<KnownRepository, String> {
    let repository = Repository::at(folder);
    let users = judged(&repository, None, Purpose::OnlyToKnowWhoReachesIt).users;
    if let Some(failure) = users.failure {
        return Err(failure);
    }
    let reached = Reached {
        because: SANDBOX_REACHES_IT.to_string(),
        users,
    };
    let (located, configured) = accepted(&repository, &reached, false)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{} is not a git repository", folder.display()))?;
    let rules = read_rules(&configured, &located, &reached).map_err(|error| error.to_string())?;
    Ok(KnownRepository {
        settings_of_the_user: settings_of_the_user(&located, &reached)
            .map_err(|error| error.to_string())?,
        located,
        settings: configured.settings,
        rules,
        withheld_filters: configured.filters,
        reached,
    })
}

fn read_rules(
    configured: &Configured,
    located: &Located,
    reached: &Reached,
) -> Result<Vec<(&'static str, Vec<u8>)>, ProcError> {
    let read = |(key, named): (&&'static str, &String)| {
        rules_in(named, located)
            .map(|rules| (*key, rules))
            .map_err(|reason| {
                reached.refusal(format!(
                    "its {key} names {named:?}, which Paneflow does not read: {reason}"
                ))
            })
    };
    configured.rules.iter().map(read).collect()
}

fn rules_in(named: &str, located: &Located) -> Result<Vec<u8>, String> {
    if named.is_empty() || is_the_null_device(Path::new(named)) {
        return Ok(Vec::new());
    }
    if named.starts_with([':', '%']) {
        return Err("it is not a plain path".to_string());
    }
    let path = match named.strip_prefix('~') {
        Some(rest) => {
            let rest = rest.strip_prefix('/').ok_or("it is not a plain path")?;
            std::env::home_dir()
                .ok_or("the home folder cannot be found")?
                .join(rest)
        }
        None => located
            .folder_git_starts_in()
            .ok_or("its folder cannot be found")?
            .join(named),
    };
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        let on_a_drive = matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_))
        );
        if !on_a_drive {
            return Err("it is not on a local drive".to_string());
        }
        if crate::work_tree::a_link_leads_to(&path).map_err(|hidden| hidden.refusal())? {
            return Err("a link leads to it".to_string());
        }
    }
    if path.is_dir() {
        return Err("it is a folder, not a file".to_string());
    }
    match paneflow_home::read_regular_capped(&path, RULES_CAP) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read.map_err(|error| error.to_string()),
    }
}

impl Configured {
    fn read(located: &Located, reached: &Reached) -> Result<Self, ProcError> {
        #[cfg(test)]
        act_as_a_live_pane(Moment::BeforeTheCheck);
        let mut query = git(
            GitProfile::Probe,
            [
                "--no-pager",
                "config",
                "--list",
                "--show-scope",
                "-z",
                "--no-includes",
            ],
        );
        query
            .current_dir(&located.git_dir)
            .env("GIT_DIR", &located.git_dir)
            .env("GIT_WORK_TREE", &located.git_dir);
        crate::directory_env::apply(&mut query);
        reached.users.give_to(&mut query);
        Self::parse(&Self::listed_by(query, reached)?).map_err(|reason| reached.refusal(reason))
    }

    fn listed_by(mut query: Command, reached: &Reached) -> Result<Vec<u8>, ProcError> {
        crate::command::record_question(&mut query)?;
        let output = paneflow_process::run_with_timeout(
            Launch::without_network_shares(query),
            CONFIG_QUERY_DEADLINE,
            CONFIG_QUERY_STDOUT_CAP,
        )?;
        if !output.status.success() {
            crate::shares::refuse_the_file_git_cannot_read(&output.stderr)
                .map_err(|reason| reached.refusal(reason))?;
            return Err(reached.refusal(format!(
                "its configuration cannot be read: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(output.stdout)
    }

    fn parse(listing: &[u8]) -> Result<Self, String> {
        let mut configured = Self::default();
        let fields: Vec<&[u8]> = listing.split(|byte| *byte == 0).collect();
        for [scope, entry] in fields.as_chunks::<2>().0 {
            if !REPOSITORY_CONFIG_SCOPES
                .iter()
                .any(|repository| repository.as_bytes() == *scope)
            {
                continue;
            }
            let entry = std::str::from_utf8(entry).map_err(|_| "its configuration is not UTF-8")?;
            let (key, value) = match entry.split_once('\n') {
                Some((key, value)) => (key, Some(value)),
                None => (entry, None),
            };
            if key.starts_with("includeif.") {
                return Err("its configuration includes another file on a condition".to_string());
            }
            if key == "include.path" {
                configured.filters.insert(EVERY_FILTER.to_string());
            }
            if key == "core.worktree" {
                configured.work_tree = Some(value.unwrap_or_default().to_string());
            }
            if key == "core.bare" {
                configured.bare = value.is_none_or(is_true);
            }
            if runs_a_command_for_lfs(key) {
                configured.filters.insert(LFS_DRIVER.to_string());
            }
            let driver = key
                .strip_prefix("filter.")
                .and_then(|rest| rest.rsplit_once('.'));
            configured
                .filters
                .extend(driver.map(|(driver, _)| driver.to_string()));
            if let Some(file) = FILES_GIT_READS_RULES_FROM.iter().find(|file| **file == key) {
                configured
                    .rules
                    .insert(file, value.unwrap_or_default().to_string());
            }
            let harmless = is_harmless(key, value);
            let is_the_format = key == FORMAT_VERSION || key.starts_with("extensions.");
            if !harmless && key != WORKTREE_CONFIGURATION && is_the_format {
                return Err(format!(
                    "it uses a repository format Paneflow does not know: {key} is {:?}. If you set \
                     it yourself, trust the folder in Settings, Worktrees",
                    value.unwrap_or_default()
                ));
            }
            if harmless {
                configured.settings.push(Setting {
                    key: key.to_string(),
                    value: value.map(str::to_string),
                    of_one_worktree: *scope == b"worktree",
                });
            }
        }
        Ok(configured)
    }
}

const SCOPES_OF_THE_USER: &[&[u8]] = &[b"system", b"global"];

fn settings_of_the_user(located: &Located, reached: &Reached) -> Result<Vec<Setting>, ProcError> {
    let cannot = |error: std::io::Error| {
        reached.refusal(format!("Paneflow cannot read your Git settings: {error}"))
    };
    let apart = crate::snapshot::private_scratch_folder("settings").map_err(cannot)?;
    let listed = ["objects", "refs"]
        .iter()
        .try_for_each(|folder| std::fs::create_dir(apart.join(folder)))
        .map_err(cannot)
        .and_then(|()| {
            let list = ["config", "--list", "--show-scope", "-z"];
            let mut query = git(GitProfile::Probe, list);
            query
                .current_dir(&located.git_dir)
                .env("GIT_DIR", &located.git_dir)
                .env("GIT_COMMON_DIR", &apart);
            crate::directory_env::apply(&mut query);
            reached.users.give_to(&mut query);
            crate::shares::refuse_settings_kept_there(&query)
                .map_err(|reason| reached.refusal(reason))?;
            Configured::listed_by(query, reached)
        });
    let _ = std::fs::remove_dir_all(&apart);
    let listed = listed?;
    let fields: Vec<&[u8]> = listed.split(|byte| *byte == 0).collect();
    let entries = fields.as_chunks::<2>().0.iter();
    Ok(entries
        .filter(|[scope, _]| SCOPES_OF_THE_USER.contains(scope))
        .filter_map(|[_, entry]| setting_of_the_user(entry))
        .collect())
}

fn setting_of_the_user(entry: &[u8]) -> Option<Setting> {
    let entry = std::str::from_utf8(entry).ok()?;
    let (key, value) = match entry.split_once('\n') {
        Some((key, value)) => (key, Some(value)),
        None => (entry, None),
    };
    let (section, _) = key.split_once('.')?;
    (!SECTIONS_NO_CHECKOUT_NEEDS.contains(&section)).then(|| Setting {
        key: key.to_string(),
        value: value.map(str::to_string),
        of_one_worktree: false,
    })
}

fn is_true(value: &str) -> bool {
    ["true", "yes", "on"]
        .iter()
        .any(|yes| value.eq_ignore_ascii_case(yes))
        || value.parse::<i64>().is_ok_and(|number| number != 0)
}

pub(crate) fn is_harmless(key: &str, value: Option<&str>) -> bool {
    let of_a_name = || {
        let (section, rest) = key.split_once('.')?;
        let (_, setting) = rest.rsplit_once('.')?;
        HARMLESS_SETTINGS_OF_A_NAME
            .iter()
            .find(|(named, known, _)| *named == section && *known == setting)
            .map(|(_, _, values)| *values)
    };
    HARMLESS_SETTINGS
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, values)| *values)
        .or_else(of_a_name)
        .is_some_and(|values| values.accept(value))
}

fn runs_a_command_for_lfs(key: &str) -> bool {
    key.starts_with("lfs.extension.")
        || key.starts_with("lfs.customtransfer.")
        || (key.starts_with("lfs.") && key.ends_with("standalonetransferagent"))
        || (key.starts_with("credential.") && key.ends_with("helper"))
        || matches!(key, "core.sshcommand" | "core.askpass" | "core.gitproxy")
}

pub(crate) fn listed_folders() -> std::io::Result<Vec<PathBuf>> {
    home().map_or_else(
        || Ok(Vec::new()),
        |home| paneflow_home::sandboxed_folders_in(&home),
    )
}

#[cfg(not(any(test, feature = "test-support")))]
pub(crate) fn state_home() -> Option<PathBuf> {
    home()
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn state_home() -> Option<PathBuf> {
    TEST_HOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .or_else(|| {
            paneflow_home::paneflow_home()
                .filter(|at| !paneflow_home::is_default_home(at) && !is_shared_by_a_test_run(at))
        })
        .or_else(|| Some(crate::fixture::private_temp_root().join("home")))
}

#[cfg(not(any(test, feature = "test-support")))]
fn home() -> Option<PathBuf> {
    paneflow_home::paneflow_home()
}

#[cfg(any(test, feature = "test-support"))]
fn home() -> Option<PathBuf> {
    TEST_HOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .or_else(paneflow_home::paneflow_home)
}

#[cfg(any(test, feature = "test-support"))]
fn is_shared_by_a_test_run(home: &Path) -> bool {
    home == std::env::temp_dir().join("home")
}

#[cfg(any(test, feature = "test-support"))]
static TEST_HOME: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn read_sandboxed_folders_from(home: &Path) {
    *TEST_HOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(home.to_path_buf());
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moment {
    BeforeTheCheck,
    BeforeGit,
    AfterARefusedDeletion,
    BeforeTheFolderMoves,
    BetweenDeletions,
    BeforeTheGitDirectoryGoes,
    BeforeTheFilesGo,
    BeforeAWorktreeIsRegistered,
    BeforeTheClaim,
    BeforeTheFolderIsOpened,
    BeforeTheFileIsWritten,
    WhilePublishing,
    BetweenSteps,
    BeforeTheFolderIsUsed,
    WhileAFolderIsInUse,
}

#[cfg(test)]
type LivePane = Box<dyn Fn(Moment)>;

#[cfg(test)]
thread_local! {
    static LIVE_PANE: std::cell::RefCell<Option<LivePane>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn while_a_live_pane<T>(act: impl Fn(Moment) + 'static, run: impl FnOnce() -> T) -> T {
    LIVE_PANE.set(Some(Box::new(act)));
    let outcome = run();
    LIVE_PANE.set(None);
    outcome
}

#[cfg(test)]
pub(crate) fn act_as_a_live_pane(moment: Moment) {
    LIVE_PANE.with_borrow(|pane| {
        if let Some(act) = pane {
            act(moment);
        }
    });
}

#[cfg(test)]
#[path = "hardening_tests.rs"]
mod tests;
