use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use paneflow_process::{BoundedOutput, Launch, NoNetworkShares, ProcError};

use crate::command::{GitProfile, git};
use crate::pointers::{is_absent, is_on_a_share, is_openly_on_a_share, is_the_null_device};

const QUESTION_DEADLINE: Duration = crate::command::time_allowed(Duration::from_secs(5));

const SETTINGS_CAP: u64 = 4 * 1024 * 1024;

const LISTING_DEADLINE: Duration = crate::command::time_allowed(Duration::from_secs(60));

const LISTING_CAP: u64 = 256 * 1024 * 1024;

const NAMES_ANOTHER_FILE: &[&[u8]] = &[b"include", b"excludesfile", b"attributesfile"];

pub struct SharesRefused {
    _on_this_thread: NoNetworkShares,
}

pub fn refuse_indirect_shares(path: &Path) -> Result<Option<SharesRefused>, String> {
    if cfg!(windows) && !is_openly_on_a_share(path) {
        refused_here().map(Some)
    } else {
        Ok(None)
    }
}

pub fn refused_where_a_pane_writes(folder: &Path) -> Result<Option<SharesRefused>, String> {
    if cfg!(windows)
        && (NoNetworkShares::already_on_this_thread()
            || crate::hardening::reads_without_shares(folder)?)
    {
        refused_here().map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn refused_for_a_read(question: &Command) -> Result<Option<SharesRefused>, String> {
    let is_refused = cfg!(windows) && crate::hardening::asks_without_shares(question)?;
    is_refused.then(refused_here).transpose()
}

pub(crate) fn refused_here() -> Result<SharesRefused, String> {
    NoNetworkShares::on_this_thread()
        .map(|refused| SharesRefused {
            _on_this_thread: refused,
        })
        .map_err(|error| format!("Paneflow cannot give up its access to network shares: {error}"))
}

pub fn refused_on_another_thread() -> impl FnOnce() -> std::io::Result<Option<SharesRefused>> + Send
{
    let refused = NoNetworkShares::already_on_this_thread();
    move || {
        refused
            .then(refused_here)
            .transpose()
            .map_err(std::io::Error::other)
    }
}

pub(crate) fn as_on_this_thread<T>(
    work: impl FnOnce() -> Result<T, String>,
) -> impl FnOnce() -> Result<T, String> {
    let refused_there_too = refused_on_another_thread();
    move || {
        let _refused = refused_there_too().map_err(|error| error.to_string())?;
        work()
    }
}

pub(crate) fn refuse_settings_kept_there(command: &Command) -> Result<(), String> {
    if !cfg!(windows) {
        return Ok(());
    }
    let _refused = refused_here()?;
    let variable = |name: &str| variable_of(command, name);
    let UsersPlaces { settings, rules } = UsersPlaces::by(variable);
    for file in settings.iter().chain(rules.iter().flatten()) {
        refuse_if_kept_there(file)?;
    }
    let system = variable("GIT_CONFIG_SYSTEM")
        .map(PathBuf::from)
        .or_else(system_settings);
    let name_no_other_file = system.is_some_and(|system| {
        !settings
            .iter()
            .chain([&system])
            .any(|file| may_name_another_file(file))
    });
    if name_no_other_file {
        Ok(())
    } else {
        refuse_named_files_kept_there(command)
    }
}

pub(crate) fn variable_of(command: &Command, name: &str) -> Option<OsString> {
    command
        .get_envs()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map_or_else(
            || std::env::var_os(name),
            |(_, value)| value.map(OsStr::to_os_string),
        )
}

pub(crate) struct UsersPlaces {
    pub settings: Vec<PathBuf>,
    pub rules: [Option<PathBuf>; 2],
}

impl UsersPlaces {
    pub(crate) fn by(variable: impl Fn(&str) -> Option<OsString>) -> Self {
        let home = home_git_uses(&variable);
        let config_home = variable("XDG_CONFIG_HOME")
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")))
            .map(|folder| folder.join("git"));
        let below_config_home = |name: &str| config_home.as_ref().map(|folder| folder.join(name));
        let settings = match variable("GIT_CONFIG_GLOBAL") {
            Some(settings) => Some(PathBuf::from(settings))
                .filter(|settings| !is_the_null_device(settings))
                .into_iter()
                .collect(),
            None => below_config_home("config")
                .into_iter()
                .chain(home.map(|home| home.join(".gitconfig")))
                .collect(),
        };
        let rules = ["ignore", "attributes"].map(below_config_home);
        Self { settings, rules }
    }
}

pub(crate) fn home_git_uses(variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home_of_windows = || {
        let mut home = variable("HOMEDRIVE")?;
        home.push(variable("HOMEPATH")?);
        let home = PathBuf::from(home);
        let is_used = match home.metadata() {
            Ok(found) => found.is_dir(),
            Err(error) => !is_absent(&error) || is_on_a_share(&home),
        };
        is_used.then_some(home)
    };
    variable("HOME")
        .map(PathBuf::from)
        .or_else(home_of_windows)
        .or_else(|| variable("USERPROFILE").map(PathBuf::from))
}

pub(crate) fn system_settings() -> Option<PathBuf> {
    static SYSTEM: OnceLock<Option<PathBuf>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            let mut question = git(GitProfile::Probe, ["var", "GIT_CONFIG_SYSTEM"]);
            question
                .env("GIT_DIR", crate::command::no_repository())
                .env_remove("GIT_CONFIG_NOSYSTEM");
            let answer = answer_to(question).ok()?;
            let path = String::from_utf8(answer.stdout).ok()?;
            Some(path.trim_end())
                .filter(|path| answer.status.success() && !path.is_empty())
                .map(PathBuf::from)
        })
        .clone()
}

fn may_name_another_file(settings: &Path) -> bool {
    if is_the_null_device(settings) {
        return false;
    }
    match paneflow_home::read_regular_capped(settings, SETTINGS_CAP) {
        Ok(content) => {
            let content = content.to_ascii_lowercase();
            NAMES_ANOTHER_FILE
                .iter()
                .any(|name| content.windows(name.len()).any(|part| part == *name))
        }
        Err(error) => !is_absent(&error),
    }
}

fn refuse_named_files_kept_there(command: &Command) -> Result<(), String> {
    let list = ["config", "--type=path", "-z", "--get-regexp"];
    let rules = r"^core\.(excludesfile|attributesfile)$";
    let mut question = git(GitProfile::Probe, list.into_iter().chain([rules]));
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => question.env(key, value),
            None => question.env_remove(key),
        };
    }
    question.envs(crate::command::ANSWER_IN_ENGLISH.iter().copied());
    if let Some(folder) = command.get_current_dir() {
        question.current_dir(folder);
    }
    let answer = answer_to(question)
        .map_err(|error| format!("Paneflow cannot check your Git settings: {error}"))?;
    let listed = String::from_utf8_lossy(&answer.stdout);
    let rules: BTreeMap<&str, &str> = listed
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
        .collect();
    rules
        .into_values()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .try_for_each(refuse_if_kept_there)?;
    refuse_the_file_git_cannot_read(&answer.stderr)
}

pub(crate) fn refuse_the_file_git_cannot_read(complaint: &[u8]) -> Result<(), String> {
    let complaint = String::from_utf8_lossy(complaint);
    let file = complaint
        .split_once("unable to access '")
        .and_then(|(_, named)| named.rsplit_once("': "));
    file.map_or(Ok(()), |(file, _)| refuse_if_kept_there(Path::new(file)))
}

pub(crate) fn answer_to(mut question: Command) -> Result<BoundedOutput, ProcError> {
    crate::command::record_question(&mut question)?;
    let question = Launch::without_network_shares(question);
    paneflow_process::run_with_timeout(question, QUESTION_DEADLINE, SETTINGS_CAP)
}

pub(crate) fn answer_with_shares(mut question: Command) -> Result<BoundedOutput, ProcError> {
    crate::command::record_question(&mut question)?;
    paneflow_process::run_with_timeout(question, QUESTION_DEADLINE, SETTINGS_CAP)
}

pub(crate) fn answer_without_shares(
    mut question: Command,
    stdin: Vec<u8>,
) -> Option<(Vec<u8>, Option<i32>)> {
    crate::command::record_question(&mut question).ok()?;
    let question = Launch::without_network_shares(question);
    let (answer, is_cut) = paneflow_process::run_with_timeout_feeding_stdin_keeping_stdout_head(
        question,
        stdin,
        LISTING_DEADLINE,
        LISTING_CAP,
    )
    .inspect_err(|error| log::warn!("git: ignored folders are not known: {error}"))
    .ok()?;
    (!is_cut).then(|| (answer.stdout, answer.status.code()))
}

fn refuse_if_kept_there(file: &Path) -> Result<(), String> {
    let _refused = refused_here()?;
    let is_kept_there = is_on_a_share(file)
        || file.metadata().is_err_and(|error| !is_absent(&error))
            && is_on_a_share(&crate::work_tree::Way::to(file).real);
    if !is_kept_there {
        return Ok(());
    }
    Err(format!(
        "your Git settings need {}, which is on a network share: trust the folder in Settings, \
         Worktrees, or move the file to a local drive",
        crate::work_tree::shown(file)
    ))
}
