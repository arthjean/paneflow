use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use paneflow_process::{Launch, NoNetworkShares};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitProfile {
    Probe,
    UserAction,
}

const INHERITED_REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
];

const PROBE_CONFIG: &[&str] = &[
    "core.fsmonitor=false",
    "safe.bareRepository=explicit",
    "diff.external=",
    "diff.autoRefreshIndex=false",
    "log.showSignature=false",
    REACH_DEEP_FOLDERS,
];

pub(crate) const REACH_DEEP_FOLDERS: &str = "core.longpaths=true";

const NO_LAZY_FETCH: &str = "GIT_NO_LAZY_FETCH";

const FILTERS_FOUND: &str = "PANEFLOW_FILTERS_FOUND";

pub(crate) const UNTRANSLATED_MESSAGES: (&str, &str) = ("LANGUAGE", "C");
pub(crate) const ANSWER_IN_ENGLISH: &[(&str, &str)] = &[("LC_ALL", "C"), UNTRANSLATED_MESSAGES];

const REFUSES_THE_OWNER: &str = "fatal: detected dubious ownership in repository at '";

const TRUST_SETTING: &str = "safe.directory";

pub(crate) fn why_git_failed(stderr: &[u8], asked_in: Option<&Path>) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    if let Some(refused) = stderr.strip_prefix(REFUSES_THE_OWNER) {
        return how_to_trust(refused, asked_in);
    }
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.to_ascii_lowercase().contains(TRUST_SETTING))
        .unwrap_or("non-zero exit")
        .to_string()
}

fn how_to_trust(refused: &str, asked_in: Option<&Path>) -> String {
    let owner = if cfg!(windows) {
        "another account owns it, as when a terminal opened with Run as administrator created it"
    } else {
        "another account owns it"
    };
    let repository = asked_in.and_then(repository_around);
    let command = repository
        .as_deref()
        .and_then(paneflow_home::same_in_every_shell)
        .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
        .filter(|path| {
            let named = refused.strip_prefix(path.as_str());
            named.is_some_and(|rest| rest.starts_with("'\n"))
        })
        .map(|path| format!("run: git config --global --add {TRUST_SETTING} \"{path}\""));
    let remedy = command.unwrap_or_else(|| {
        let folder = repository.as_deref().or(asked_in).map_or_else(
            || "its folder".to_owned(),
            |folder| crate::paths::readable(&folder.display().to_string()),
        );
        format!("add {folder} to the {TRUST_SETTING} entries of your global Git configuration file")
    });
    format!("git does not trust this repository, because {owner}. To use it, {remedy}")
}

fn repository_around(folder: &Path) -> Option<PathBuf> {
    let folder = crate::repo::canonicalize_or(folder);
    folder
        .ancestors()
        .find(|folder| folder.join(".git").symlink_metadata().is_ok())
        .map(Path::to_path_buf)
}

const UNREADABLE_FOLDER: &[u8] = b"warning: could not open directory '";

const SYSTEM_ERRORS: &[&str] = &[
    "Bad address",
    "Bad message",
    "Cannot allocate memory",
    "Connection timed out",
    "Device busy",
    "Device not configured",
    "Device or resource busy",
    "File name too long",
    "Filename too long",
    "Function not implemented",
    "Host is down",
    "Input/output error",
    "Invalid argument",
    "Key has expired",
    "No such device",
    "No such device or address",
    "Not enough space",
    "Operation not permitted",
    "Operation timed out",
    "Permission denied",
    "Remote I/O error",
    "Required key not available",
    "Resource busy",
    "Resource device",
    "Stale NFS file handle",
    "Stale file handle",
    "Structure needs cleaning",
    "Too many levels of symbolic links",
    "Too many open files",
    "Too many open files in system",
    "Transport endpoint is not connected",
    "Unknown error",
    "Value too large for defined data type",
    "Value too large to be stored in data type",
    "too many symbolic link levels",
];

const PROBE_ENV: &[(&str, &str)] = &[
    ("GIT_OPTIONAL_LOCKS", "0"),
    ANSWER_IN_ENGLISH[0],
    ANSWER_IN_ENGLISH[1],
    (NO_LAZY_FETCH, "1"),
];

const PROBE_DIFF_SUBCOMMANDS: &[&str] = &["diff", "show"];

const PROBE_DIFF_FLAGS: &[&str] = &["--no-ext-diff", "--no-textconv"];

const OPTIONS_WITH_VALUE: &[&str] = &["-c", "-C"];

const WORKTREE_READING_SUBCOMMANDS: &[&str] =
    &["status", "diff", "ls-files", "diff-files", "diff-index"];

const FILTER_QUERY_KEYS: &str = r"^(filter\..*\.(clean|smudge|process|required)|include\.path|includeif\..*\.path|core\.repositoryformatversion|extensions\.worktreeconfig)$";

const REPOSITORY_CONFIG_SCOPES: &[&str] = &["local", "worktree"];

const UNCACHEABLE_INCLUDE_CONDITIONS: &[&str] = &["onbranch:", "hasconfig:"];

const FILTER_CACHE_CAPACITY: usize = 64;

const RACY_CONFIG_WINDOW: Duration = Duration::from_secs(2);

const NEUTRALIZED_FILTER_SETTINGS: &[(&str, &str)] = &[
    ("clean", ""),
    ("smudge", ""),
    ("process", ""),
    ("required", "false"),
];

const FILTER_QUERY_DEADLINE: Duration = time_allowed(Duration::from_secs(5));

const FILTER_QUERY_STDOUT_CAP: u64 = 64 * 1024;

#[cfg(windows)]
const FILE_ONLY_WINDOWS_REPLACES: &str = r"System32\ntdll.dll";

pub fn git<I, S>(profile: GitProfile, args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new("git");
    for key in INHERITED_REPOSITORY_ENV {
        command.env_remove(key);
    }
    command.env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(any(test, feature = "test-support"))]
    crate::fixture::isolate(&mut command);
    if profile == GitProfile::Probe {
        command.envs(PROBE_ENV.iter().copied());
        for setting in PROBE_CONFIG {
            command.arg("-c").arg(setting);
        }
        let mut hooks_path = OsString::from("core.hooksPath=");
        hooks_path.push(no_hooks_path());
        command.arg("-c").arg(hooks_path);
    }
    let args: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    let subcommand = subcommand_index(&args);
    for (index, arg) in args.iter().enumerate() {
        command.arg(arg);
        if profile == GitProfile::Probe
            && Some(index) == subcommand
            && PROBE_DIFF_SUBCOMMANDS.contains(&arg.to_str().unwrap_or_default())
        {
            command.args(PROBE_DIFF_FLAGS);
        }
    }
    command
}

pub fn fetching_missing_objects(mut command: Command) -> Command {
    command.env_remove(NO_LAZY_FETCH);
    command
}

pub(crate) fn what_git_could_not_read(
    stderr: &[u8],
    is_a_file: impl Fn(&[u8]) -> bool,
) -> Option<String> {
    let is_about_a_file = |line: &[u8]| {
        SYSTEM_ERRORS.iter().any(|error| {
            line.strip_suffix(error.as_bytes())
                .and_then(|line| line.strip_suffix(b": "))
                .is_some_and(&is_a_file)
        })
    };
    stderr
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii_end)
        .find(|line| line.starts_with(UNREADABLE_FOLDER) || is_about_a_file(line))
        .map(|line| crate::paths::readable(&String::from_utf8_lossy(line)))
}

fn subcommand_index<S: AsRef<OsStr>>(args: &[S]) -> Option<usize> {
    let mut option_value_pending = false;
    for (index, arg) in args.iter().enumerate() {
        if option_value_pending {
            option_value_pending = false;
            continue;
        }
        let text = arg.as_ref().to_str().unwrap_or_default();
        if OPTIONS_WITH_VALUE.contains(&text) {
            option_value_pending = true;
            continue;
        }
        if text.starts_with('-') {
            continue;
        }
        return Some(index);
    }
    None
}

pub(crate) fn is_probe(command: &Command) -> bool {
    command
        .get_envs()
        .any(|(key, value)| key == PROBE_ENV[0].0 && value == Some(OsStr::new(PROBE_ENV[0].1)))
}

pub fn record_spawn(command: &Command) {
    let args: Vec<&OsStr> = command.get_args().collect();
    let subcommand = subcommand_index(&args).and_then(|index| args[index].to_str());
    crate::counters::record_spawn(is_probe(command), subcommand);
}

fn reads_the_worktree(command: &Command) -> bool {
    let args: Vec<&OsStr> = command.get_args().collect();
    subcommand_index(&args).is_some_and(|index| {
        WORKTREE_READING_SUBCOMMANDS.contains(&args[index].to_str().unwrap_or_default())
    })
}

fn neutralize_repository_filters(command: &mut Command) -> Result<(), paneflow_process::ProcError> {
    if !is_probe(command) || !reads_the_worktree(command) {
        return Ok(());
    }
    let cwd = command.get_current_dir().map(Path::to_path_buf);
    let drivers = filter_drivers_in(cwd.as_deref())?;
    neutralize_filters(command, &drivers);
    Ok(())
}

pub(crate) fn remember_the_filters_of(command: &mut Command, drivers: &BTreeSet<String>) {
    let drivers: Vec<&str> = drivers.iter().map(String::as_str).collect();
    command.env(FILTERS_FOUND, drivers.join("\n"));
}

fn filters_remembered_by(command: &mut Command) -> Option<BTreeSet<String>> {
    let found = command
        .get_envs()
        .find(|(name, _)| *name == FILTERS_FOUND)
        .and_then(|(_, drivers)| Some(drivers?.to_str()?.lines().map(str::to_string).collect()))?;
    command.env_remove(FILTERS_FOUND);
    Some(found)
}

fn prepare(command: &mut Command) -> Result<(), paneflow_process::ProcError> {
    let filters = filters_remembered_by(command);
    crate::directory_env::apply(command);
    match filters {
        Some(filters) => neutralize_filters(command, &filters),
        None => neutralize_repository_filters(command)?,
    }
    #[cfg(test)]
    crate::moments::reach(crate::moments::Moment::BeforeGit);
    record_spawn(command);
    Ok(())
}

#[cfg(not(test))]
pub(crate) const fn time_allowed(shipped: Duration) -> Duration {
    shipped
}

#[cfg(test)]
pub(crate) const fn time_allowed(_shipped: Duration) -> Duration {
    Duration::from_secs(600)
}

#[cfg(not(test))]
fn refuse_when_out_of_time() -> Result<(), paneflow_process::ProcError> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static SLOW: std::cell::Cell<Option<Slow>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Slow {
    after: usize,
    left: usize,
}

#[cfg(test)]
pub(crate) struct OutOfTime;

#[cfg(test)]
impl OutOfTime {
    pub(crate) fn once_after(answered: usize) -> Self {
        SLOW.set(Some(Slow {
            after: answered,
            left: 1,
        }));
        Self
    }

    pub(crate) fn has_struck(&self) -> bool {
        SLOW.get().is_some_and(|slow| slow.left == 0)
    }
}

#[cfg(test)]
impl Drop for OutOfTime {
    fn drop(&mut self) {
        SLOW.set(None);
    }
}

#[cfg(test)]
fn refuse_when_out_of_time() -> Result<(), paneflow_process::ProcError> {
    let Some(mut slow) = SLOW.get().filter(|slow| slow.left > 0) else {
        return Ok(());
    };
    let answers = slow.after > 0;
    if answers {
        slow.after -= 1;
    } else {
        slow.left -= 1;
    }
    SLOW.set(Some(slow));
    if answers {
        Ok(())
    } else {
        Err(paneflow_process::ProcError::Timeout)
    }
}

fn launch(command: Command) -> Result<Launch, paneflow_process::ProcError> {
    refuse_when_out_of_time()?;
    if !NoNetworkShares::already_on_this_thread() {
        return Ok(command.into());
    }
    crate::shares::refuse_settings_kept_there(&command)
        .map_err(paneflow_process::ProcError::Refused)?;
    Ok(Launch::without_network_shares(command))
}

pub(crate) fn filter_drivers_in(
    cwd: Option<&Path>,
) -> Result<BTreeSet<String>, paneflow_process::ProcError> {
    match cwd.and_then(cached_filter_drivers) {
        Some(drivers) => Ok(drivers),
        None => query_filter_drivers(cwd),
    }
}

fn neutralize_filters(command: &mut Command, drivers: &BTreeSet<String>) {
    push_config(
        command,
        drivers.iter().flat_map(|driver| {
            NEUTRALIZED_FILTER_SETTINGS
                .iter()
                .map(move |(setting, value)| {
                    (format!("filter.{driver}.{setting}"), (*value).to_string())
                })
        }),
    );
}

fn push_config(command: &mut Command, settings: impl IntoIterator<Item = (String, String)>) {
    let on_the_command = command
        .get_envs()
        .find(|(key, _)| *key == "GIT_CONFIG_COUNT")
        .and_then(|(_, value)| value)
        .map(OsStr::to_os_string);
    let mut count = on_the_command
        .or_else(|| std::env::var_os("GIT_CONFIG_COUNT"))
        .and_then(|count| count.to_str()?.parse::<usize>().ok())
        .unwrap_or(0);
    for (key, value) in settings {
        command.env(format!("GIT_CONFIG_KEY_{count}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{count}"), value);
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
}

const CONVERTS_RESIZED_FILES_SINCE: (u32, u32) = (2, 98);

pub(crate) fn git_converts_a_resized_file_before_reporting_it(deadline: Instant) -> bool {
    static VERSION: OnceLock<(u32, u32)> = OnceLock::new();
    let version = VERSION.get().copied().or_else(|| {
        let asked = git(GitProfile::Probe, ["version"]);
        let told = crate::snapshot::stdout_of(asked, deadline, FILTER_QUERY_STDOUT_CAP);
        let version = told
            .map_err(|error| log::debug!("paneflow-git: no git version: {error}"))
            .ok()
            .and_then(|told| git_version(&String::from_utf8_lossy(&told)))?;
        Some(*VERSION.get_or_init(|| version))
    });
    version.is_some_and(|version| version >= CONVERTS_RESIZED_FILES_SINCE)
}

fn git_version(told: &str) -> Option<(u32, u32)> {
    let mut numbers = told.strip_prefix("git version ")?.split('.');
    Some((
        numbers.next()?.parse().ok()?,
        numbers.next()?.trim().parse().ok()?,
    ))
}

fn query_filter_drivers(
    cwd: Option<&Path>,
) -> Result<BTreeSet<String>, paneflow_process::ProcError> {
    let started = SystemTime::now();
    let mut query = git(
        GitProfile::Probe,
        [
            "config",
            "--show-scope",
            "--show-origin",
            "-z",
            "--get-regexp",
            FILTER_QUERY_KEYS,
        ],
    );
    if let Some(dir) = cwd {
        query.current_dir(dir);
    }
    record_spawn(&query);
    let query = launch(query)?;
    let output =
        paneflow_process::run_with_timeout(query, FILTER_QUERY_DEADLINE, FILTER_QUERY_STDOUT_CAP)?;
    let base = cwd.and_then(git_working_base);
    let listing = repository_filter_listing(&output.stdout, base.as_deref()).ok_or_else(|| {
        paneflow_process::ProcError::Refused(
            "git reported a filter driver whose name is not UTF-8".to_string(),
        )
    })?;
    let answered =
        output.status.success() || (output.status.code() == Some(1) && output.stdout.is_empty());
    if answered && let (Some(cwd), Some(watched)) = (cwd, listing.watched) {
        remember_filter_drivers(cwd, watched, &listing.drivers, started);
    }
    Ok(listing.drivers)
}

struct FilterListing {
    drivers: BTreeSet<String>,
    watched: Option<BTreeSet<PathBuf>>,
}

fn git_working_base(cwd: &Path) -> Option<PathBuf> {
    let top = cwd.ancestors().find(|dir| dir.join(".git").exists())?;
    if cwd.starts_with(top.join(".git")) {
        Some(cwd.to_path_buf())
    } else {
        Some(top.to_path_buf())
    }
}

fn repository_filter_listing(listing: &[u8], base: Option<&Path>) -> Option<FilterListing> {
    let mut drivers = BTreeSet::new();
    let mut watched = base.map(|_| BTreeSet::new());
    let fields: Vec<&[u8]> = listing.split(|byte| *byte == 0).collect();
    for [scope, origin, entry] in fields.as_chunks::<3>().0 {
        if !REPOSITORY_CONFIG_SCOPES
            .iter()
            .any(|wanted| wanted.as_bytes() == *scope)
        {
            continue;
        }
        let (key, value) = match entry.iter().position(|byte| *byte == b'\n') {
            Some(split) => (&entry[..split], Some(&entry[split + 1..])),
            None => (*entry, None),
        };
        let key = std::str::from_utf8(key).ok()?;
        if let Some((driver, _)) = key
            .strip_prefix("filter.")
            .and_then(|rest| rest.rsplit_once('.'))
        {
            drivers.insert(driver.to_string());
        }
        let Some(files) = watched.as_mut() else {
            continue;
        };
        let origin_file = std::str::from_utf8(origin)
            .ok()
            .and_then(|origin| origin.strip_prefix("file:"))
            .zip(base)
            .map(|(origin, base)| base.join(origin))
            .filter(|origin_file| origin_file.is_file());
        let Some(origin_file) = origin_file else {
            watched = None;
            continue;
        };
        match include_target(key, value, &origin_file) {
            IncludeTarget::NotAnInclude => {}
            IncludeTarget::File(target) => {
                files.insert(target);
            }
            IncludeTarget::Uncacheable => {
                watched = None;
                continue;
            }
        }
        if key == "extensions.worktreeconfig" {
            watched = None;
            continue;
        }
        if let Some(files) = watched.as_mut() {
            files.insert(origin_file);
        }
    }
    Some(FilterListing { drivers, watched })
}

enum IncludeTarget {
    NotAnInclude,
    File(PathBuf),
    Uncacheable,
}

fn include_target(key: &str, value: Option<&[u8]>, origin_file: &Path) -> IncludeTarget {
    let condition = match key {
        "include.path" => None,
        _ => match key
            .strip_prefix("includeif.")
            .and_then(|rest| rest.strip_suffix(".path"))
        {
            Some(condition) => Some(condition),
            None => return IncludeTarget::NotAnInclude,
        },
    };
    if condition.is_some_and(|condition| {
        UNCACHEABLE_INCLUDE_CONDITIONS
            .iter()
            .any(|prefix| condition.starts_with(prefix))
    }) {
        return IncludeTarget::Uncacheable;
    }
    let Some(path) = value.and_then(|value| std::str::from_utf8(value).ok()) else {
        return IncludeTarget::Uncacheable;
    };
    if let Some(home_relative) = path.strip_prefix("~/") {
        return dirs::home_dir().map_or(IncludeTarget::Uncacheable, |home| {
            IncludeTarget::File(home.join(home_relative))
        });
    }
    if path.starts_with('~') || path.starts_with("%(") {
        return IncludeTarget::Uncacheable;
    }
    let path = Path::new(path);
    if path.is_absolute() {
        return IncludeTarget::File(path.to_path_buf());
    }
    origin_file
        .parent()
        .map_or(IncludeTarget::Uncacheable, |dir| {
            IncludeTarget::File(dir.join(path))
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&metadata),
    })
}

struct CachedFilters {
    local_config: PathBuf,
    watched: Vec<(PathBuf, Option<FileStamp>)>,
    drivers: BTreeSet<String>,
}

fn filter_cache() -> &'static Mutex<HashMap<PathBuf, CachedFilters>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedFilters>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn local_config_path(cwd: &Path) -> Option<PathBuf> {
    let git_dir = crate::repo::find_git_dir(cwd.to_str()?)?;
    Some(crate::repo::resolve_main_git_dir(&git_dir)?.join("config"))
}

pub fn cached_filter_drivers(cwd: &Path) -> Option<BTreeSet<String>> {
    let local_config = local_config_path(cwd)?;
    let cache = filter_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let held = cache.get(cwd)?;
    (held.local_config == local_config
        && held
            .watched
            .iter()
            .all(|(path, stamp)| file_stamp(path) == *stamp))
    .then(|| held.drivers.clone())
}

fn remember_filter_drivers(
    cwd: &Path,
    mut watched: BTreeSet<PathBuf>,
    drivers: &BTreeSet<String>,
    queried_at: SystemTime,
) {
    let Some(local_config) = local_config_path(cwd) else {
        return;
    };
    watched.insert(local_config.clone());
    let racy_after = queried_at
        .checked_sub(RACY_CONFIG_WINDOW)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut stamps = Vec::with_capacity(watched.len());
    for path in watched {
        let stamp = file_stamp(&path);
        if stamp
            .as_ref()
            .is_some_and(|stamp| stamp.modified.is_none_or(|modified| modified >= racy_after))
        {
            return;
        }
        stamps.push((path, stamp));
    }
    let mut cache = filter_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= FILTER_CACHE_CAPACITY && !cache.contains_key(cwd) {
        cache.clear();
    }
    cache.insert(
        cwd.to_path_buf(),
        CachedFilters {
            local_config,
            watched: stamps,
            drivers: drivers.clone(),
        },
    );
}

pub fn run(
    mut command: Command,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<paneflow_process::BoundedOutput, paneflow_process::ProcError> {
    prepare(&mut command)?;
    let command = launch(command)?;
    paneflow_process::run_with_timeout_keeping_stderr_tail(command, deadline, stdout_cap)
}

pub fn run_keeping_stdout_head(
    mut command: Command,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<(paneflow_process::BoundedOutput, bool), paneflow_process::ProcError> {
    prepare(&mut command)?;
    let command = launch(command)?;
    paneflow_process::run_with_timeout_keeping_stdout_head(command, deadline, stdout_cap)
}

pub fn run_feeding_stdin_keeping_stdout_head(
    mut command: Command,
    stdin: Vec<u8>,
    deadline: Duration,
    stdout_cap: u64,
) -> Result<(paneflow_process::BoundedOutput, bool), paneflow_process::ProcError> {
    prepare(&mut command)?;
    let command = launch(command)?;
    paneflow_process::run_with_timeout_feeding_stdin_keeping_stdout_head(
        command, stdin, deadline, stdout_cap,
    )
}

pub fn no_hooks_path() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(path_nothing_can_create)
}

#[cfg(unix)]
fn path_nothing_can_create() -> PathBuf {
    PathBuf::from("/dev/null/none")
}

#[cfg(windows)]
fn path_nothing_can_create() -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(windows)
        .join(FILE_ONLY_WINDOWS_REPLACES)
        .join("none")
}

pub(crate) fn no_repository() -> PathBuf {
    no_hooks_path().join("no-repository")
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
