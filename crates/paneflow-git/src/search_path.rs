use std::cell::{LazyCell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use paneflow_home::FolderPlace;

use crate::hardening::listed_folders;
use crate::leads::data::entries_of;
use crate::pointers::{is_on_a_share, place_of, refused_unless_on_a_share};
use crate::shares::variable_of;
use crate::work_tree::{MOST_LINKS, Way, readable, shown};

#[cfg(windows)]
#[path = "git_for_windows.rs"]
mod git_for_windows;

#[path = "refusing_programs.rs"]
pub(crate) mod refusing_programs;

const PATH: &str = "PATH";

#[cfg(windows)]
const NO_PROGRAM_OF_THE_CURRENT_FOLDER: &str = "NoDefaultCurrentDirectoryInExePath";

const PLACES_PROGRAMS_ARE_READ_FROM: [&str; 3] = ["BASH_ENV", "GIT_EXEC_PATH", "GIT_TEMPLATE_DIR"];

const PROGRAMS_GIT_AND_SSH_START: [&str; 7] = [
    "GIT_ASKPASS",
    "GIT_PROXY_COMMAND",
    "SHELL",
    "SSH_ASKPASS",
    "SSH_PKCS11_HELPER",
    "SSH_SK_HELPER",
    "SSH_SK_PROVIDER",
];

const START_THE_NAME_OF_A_PROGRAM_OF_GIT: [&str; 4] =
    ["", "git-", "git-credential-", "git-remote-"];

const SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

const TIME_A_PLACE_IS_KNOWN: Duration = Duration::from_secs(5);

const TIME_LINKS_ARE_TRUSTED: Duration = Duration::from_secs(60);

pub const LEFT_OUT_OF_THE_PATH: &str = " (Paneflow left ";

pub(crate) const WAY_OUT: &str = "Close that pane, then trust its folder in Settings, Worktrees";

pub(crate) const WAY_OUT_OTHERWISE: &str =
    "Otherwise, close that pane, then trust its folder in Settings, Worktrees";

const WAY_OUT_WITH_ANOTHER_GIT: &str = ". Or install Git for Windows, put it in your PATH, then \
                                        restart Paneflow";

#[derive(Default)]
struct Known {
    panes: Vec<PathBuf>,
    places: HashMap<PathBuf, (Instant, bool)>,
    told: HashSet<PathBuf>,
    links: HashMap<PathBuf, LinksIntoAPane>,
}

#[derive(Clone)]
struct LinksIntoAPane {
    followed: Instant,
    checked: Instant,
    changed: Option<SystemTime>,
    links: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Links {
    Ignored,
    Followed,
    FollowedOnceUntilTheirFolderChanges,
}

#[cfg(test)]
thread_local! {
    static LATER: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

#[cfg(test)]
pub(crate) fn let_time_pass(time: Duration) {
    LATER.set(LATER.get() + time);
}

#[cfg(test)]
pub(crate) static FILES_LOOKED_FOR: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn is_a_file(place: &Path) -> bool {
    #[cfg(test)]
    FILES_LOOKED_FOR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    place.is_file()
}

fn now() -> Instant {
    #[cfg(test)]
    return Instant::now() + LATER.get();
    #[cfg(not(test))]
    Instant::now()
}

fn was_within(time: Duration, since: Instant) -> bool {
    now().saturating_duration_since(since) < time
}

impl Links {
    fn for_git(command: &Command) -> Self {
        if crate::command::is_probe(command) && !crate::command::may_fetch(command) {
            Self::FollowedOnceUntilTheirFolderChanges
        } else {
            Self::Followed
        }
    }
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Default)]
pub struct LeftOut {
    refused: Vec<Refused>,
    kept: Vec<PathBuf>,
    said: Vec<String>,
}

#[derive(Clone, Debug)]
struct Refused {
    folder: PathBuf,
    because: String,
}

#[derive(Clone, Debug)]
enum Why {
    PanesWrite(PathBuf),
    ALinkLeadsIntoAPane(PathBuf),
    #[cfg(windows)]
    PanesWriteTheGitItStarts(PathBuf),
    #[cfg(windows)]
    ItsProgramsAreUnknown,
}

impl Why {
    fn told(&self, panes: &[PathBuf]) -> String {
        match self {
            Self::PanesWrite(place) => {
                format!("{} can write that folder", who_writes(place, panes))
            }
            Self::ALinkLeadsIntoAPane(link) => format!(
                "its link {}, which you can remove, leads to a program that {} can write",
                readable(&link.file_name().unwrap_or_default().to_string_lossy()),
                who_writes(link, panes)
            ),
            #[cfg(windows)]
            Self::PanesWriteTheGitItStarts(place) => format!(
                "{} can write the folder of the Git it starts",
                who_writes(place, panes)
            ),
            #[cfg(windows)]
            Self::ItsProgramsAreUnknown => format!(
                "Paneflow cannot tell which programs that Git starts, and {} may have written them",
                one_of(panes)
            ),
        }
    }
}

pub(crate) fn who_writes(place: &Path, panes: &[PathBuf]) -> String {
    match Way::to(place).crossed(panes) {
        Some(pane) => one_of(std::slice::from_ref(pane)),
        None => one_of(panes),
    }
}

fn one_of(panes: &[PathBuf]) -> String {
    let named: Vec<String> = panes.iter().map(|pane| readable(&shown(pane))).collect();
    match &named[..] {
        [] => "a sandboxed pane".to_string(),
        [pane] => format!("the sandboxed pane in {pane}"),
        panes => format!("one of the sandboxed panes in {}", panes.join(", ")),
    }
}

fn way_out(program: &Path) -> String {
    let is_git = program
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("git"));
    let another = if cfg!(windows) && is_git {
        WAY_OUT_WITH_ANOTHER_GIT
    } else {
        ""
    };
    format!("{WAY_OUT}{another}")
}

impl LeftOut {
    pub fn explain(&self, output: &mut paneflow_process::BoundedOutput) {
        if self.refused.is_empty() && self.said.is_empty() || output.status.success() {
            return;
        }
        if let Some(reason) = self.explains(&String::from_utf8_lossy(&output.stderr)) {
            let ended = output.stderr.trim_ascii_end().len();
            output.stderr.truncate(ended);
            let reason = format!(" ({reason})\n");
            output.stderr.extend_from_slice(reason.as_bytes());
        }
    }

    pub(crate) fn explains(&self, failure: &str) -> Option<String> {
        if let Some(said) = self.said.iter().find(|said| failure.contains(*said)) {
            return Some(said.clone());
        }
        let is_of_a_name = |letter: char| letter.is_alphanumeric() || "-_.+".contains(letter);
        let words: HashSet<String> = failure
            .split(|letter| !is_of_a_name(letter))
            .map(|word| word.trim_matches('.').to_lowercase())
            .filter(|word| !word.is_empty())
            .collect();
        self.refused.iter().find_map(|Refused { folder, because }| {
            let program = entries_of(folder).into_iter().find_map(|(kind, name)| {
                let name = Path::new(&name);
                let is_named = |name: Option<&OsStr>| {
                    let name = name.unwrap_or_default().to_string_lossy().to_lowercase();
                    let command = name.strip_prefix("git-").unwrap_or(&name);
                    words.contains(&name) || words.contains(command)
                };
                let is_told = is_named(name.file_name()) || is_named(name.file_stem());
                let is_kept = || {
                    let mut kept = self.kept.iter();
                    kept.any(|kept| holds_a_program_named(kept, name))
                };
                (!kind.is_dir() && is_told && !is_kept()).then(|| name.display().to_string())
            })?;
            Some(format!(
                "Paneflow left {} out of the PATH, where {program} is, because {because}. \
                 {}",
                shown(&folder.components().collect::<PathBuf>()),
                way_out(Path::new(&program))
            ))
        })
    }
}

pub fn vet_every_launch() {
    paneflow_process::vet_every_launch_with(|command| {
        let links = if is_git_gh_or_ssh(Path::new(command.get_program())) {
            Links::for_git(command)
        } else {
            Links::Ignored
        };
        let started_in = command.get_current_dir().map(Path::to_path_buf);
        crate::leads::ssh::refuse_to_connect_through_a_pane(command)?;
        keep_panes_and_links_out(command, started_in.as_deref(), links).map(drop)
    });
}

pub fn keep_panes_out_of_the_search_of(command: &mut Command) -> io::Result<LeftOut> {
    let started_in = command.get_current_dir().map(Path::to_path_buf);
    keep_panes_out_of_the_path_of(command, started_in.as_deref())
}

pub(crate) fn keep_panes_out_of_the_path_of(
    command: &mut Command,
    started_in: Option<&Path>,
) -> io::Result<LeftOut> {
    let links = Links::for_git(command);
    keep_panes_and_links_out(command, started_in, links)
}

fn keep_panes_and_links_out(
    command: &mut Command,
    started_in: Option<&Path>,
    links: Links,
) -> io::Result<LeftOut> {
    let listed = listed_folders();
    if listed.as_ref().is_ok_and(Vec::is_empty) {
        return Ok(LeftOut::default());
    }
    let started_in = started_in.filter(|_| listed.is_ok());
    let panes = listed.unwrap_or_default();
    let places = LazyCell::new(|| panes.iter().map(|pane| place_of(pane)).collect());
    let is_in_a_pane = |place: &Path| is_in_a_pane(place, &panes, &places);
    let links_of = |folder: &Path| links_into_a_pane(folder, &panes, &is_in_a_pane, links);
    let program = PathBuf::from(command.get_program());
    let refusing_in = |folder: &Path| {
        let into_a_pane = links_of(folder);
        let is_the_program = |link: &PathBuf| link.file_name() == Some(program.as_os_str());
        if into_a_pane.iter().any(is_the_program) {
            return None;
        }
        refusing_programs::instead_of(&into_a_pane, &panes)
            .filter(|refusing| !is_in_a_pane(refusing.folder()))
    };
    let why_not = |folder: &Path| {
        if is_in_a_pane(folder) {
            return Some(Why::PanesWrite(folder.to_path_buf()));
        }
        let link = links_of(folder).into_iter().next()?;
        refusing_in(folder)
            .is_none()
            .then_some(Why::ALinkLeadsIntoAPane(link))
    };

    #[cfg(windows)]
    if is_git_gh_or_ssh(Path::new(command.get_program())) {
        command.env(NO_PROGRAM_OF_THE_CURRENT_FOLDER, "1");
    }
    for name in PLACES_PROGRAMS_ARE_READ_FROM {
        let place = variable_of(command, name).map(PathBuf::from);
        let may_be_of_a_pane = |place: PathBuf| {
            !place.is_absolute() || is_in_a_pane(&place) || !links_of(&place).is_empty()
        };
        if place.is_some_and(may_be_of_a_pane) {
            command.env_remove(name);
        }
    }
    let told = |why: &Why| why.told(&panes);
    let mut left_out = LeftOut::default();
    if let Some(path) = variable_of(command, PATH) {
        let mut kept = Vec::new();
        for folder in whole_folders_of(&path, started_in) {
            match why_not(&folder) {
                None => {
                    if let Some(refusing) = refusing_in(&folder)
                        && kept.iter().all(|kept| kept != refusing.folder())
                    {
                        kept.push(refusing.folder().to_path_buf());
                        left_out.said.extend_from_slice(refusing.said());
                    }
                    kept.push(folder);
                }
                Some(why) => left_out.refused.push(Refused {
                    because: told(&why),
                    folder,
                }),
            }
        }
        #[cfg(windows)]
        let kept = git_for_windows::with_a_git_no_pane_wrote(
            command,
            kept,
            &why_not,
            &told,
            &mut left_out.refused,
        );
        left_out.kept.clone_from(&kept);
        let safe = joined(kept);
        if safe != path {
            command.env(PATH, safe);
        }
    }
    let before = |folder: &Path| Some(refusing_in(folder)?.folder().to_path_buf());
    refuse_a_program_of_a_pane(command, &is_in_a_pane, &why_not, &before, &told)?;
    for name in PROGRAMS_GIT_AND_SSH_START {
        let named = variable_of(command, name);
        let is_run_from_where_ssh_starts = name == "SHELL"
            && named.as_ref().is_some_and(|named| {
                !named.is_empty() && !named.to_string_lossy().contains(std::path::is_separator)
            });
        let reads_a_file_of_a_pane = || {
            let shell = named.as_deref().filter(|_| name == "SHELL");
            let files = shell.map(|shell| files_a_shell_starts_with(shell, command));
            files.into_iter().flatten().any(|file| is_in_a_pane(&file))
        };
        if is_run_from_where_ssh_starts || reads_a_file_of_a_pane() {
            command.env_remove(name);
            continue;
        }
        let is_found_in_a_pane = |named: &OsString| {
            crate::leads::program_a_variable_names(named)
                .is_some_and(|program| !program.is_absolute() || is_in_a_pane(&program))
        };
        if named.as_ref().is_some_and(is_found_in_a_pane) {
            command.env_remove(name);
        }
    }
    Ok(left_out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamedBy {
    AnOptionalFilter,
    ASetup,
    Ssh,
}

pub(crate) fn link_into_a_pane(
    name: &str,
    named_by: NamedBy,
    path: &OsStr,
    bases: &[PathBuf],
    panes: &[PathBuf],
) -> Option<PathBuf> {
    let places = LazyCell::new(|| panes.iter().map(|pane| place_of(pane)).collect());
    let is_in_a_pane = |place: &Path| is_in_a_pane(place, panes, &places);
    let searched_from = |base: Option<&Path>| {
        let mut known = HashSet::new();
        let mut searched: Vec<Searched> = Vec::new();
        for folder in whole_folders_of(path, base) {
            if known.insert(folder.clone()) && !is_in_a_pane(&folder) {
                let links = Links::FollowedOnceUntilTheirFolderChanges;
                let links = links_into_a_pane(&folder, panes, &is_in_a_pane, links);
                searched.push(Searched {
                    folder,
                    links,
                    programs: OnceCell::new(),
                });
            }
        }
        searched
    };
    let paths = if bases.is_empty() {
        vec![searched_from(None)]
    } else {
        let below = |base: &PathBuf| searched_from(Some(base));
        bases.iter().map(below).collect()
    };
    let name = crate::leads::name_of_a_program(OsStr::new(name));
    let names = START_THE_NAME_OF_A_PROGRAM_OF_GIT.map(|start| format!("{start}{name}"));
    let may_be_lost = |searched: &&Vec<Searched>| searched.iter().any(Searched::has_links);
    paths.iter().filter(may_be_lost).find_map(|searched| {
        let mut names = names.iter();
        names.find_map(|name| link_found_first(name, named_by, searched))
    })
}

struct Searched {
    folder: PathBuf,
    links: Vec<PathBuf>,
    programs: OnceCell<HashSet<String>>,
}

impl Searched {
    fn programs(&self) -> &HashSet<String> {
        self.programs.get_or_init(|| {
            let entries = entries_of(&self.folder).into_iter();
            entries
                .map(|(_, program)| crate::leads::name_of_a_program(&program))
                .collect()
        })
    }

    fn has_links(&self) -> bool {
        !self.links.is_empty()
    }
}

fn link_found_first(name: &str, named_by: NamedBy, searched: &[Searched]) -> Option<PathBuf> {
    let has_the_name = |program: &OsStr| crate::leads::name_of_a_program(program) == name;
    let named_in = |searched: &Searched| {
        let named = |link: &&PathBuf| link.file_name().is_some_and(has_the_name);
        searched.links.iter().find(named).cloned()
    };
    let named = searched
        .iter()
        .enumerate()
        .find_map(|(at, searched)| Some((at, named_in(searched)?)));
    if named_by == NamedBy::Ssh && named.is_some() {
        return named.map(|(_, link)| link);
    }
    if cfg!(unix) {
        let (at, link) = named?;
        let mut before = searched[..at].iter();
        let is_kept = before.any(|before| holds_a_program_named(&before.folder, name));
        return (!is_kept).then_some(link);
    }
    let lost_with_its_folder = || {
        let mut left_out = searched.iter().filter(|searched| searched.has_links());
        let left_out = left_out.find(|left_out| left_out.programs().contains(name));
        let left_out = left_out.filter(|_| named_by != NamedBy::ASetup);
        left_out.map(|left_out| left_out.links[0].clone())
    };
    let lost = named.map(|(_, link)| link).or_else(lost_with_its_folder)?;
    let mut kept = searched.iter().filter(|searched| !searched.has_links());
    let is_kept = kept.any(|kept| holds_a_program_named(&kept.folder, name));
    (!is_kept).then_some(lost)
}

fn links_into_a_pane(
    folder: &Path,
    panes: &[PathBuf],
    is_in_a_pane: &dyn Fn(&Path) -> bool,
    links: Links,
) -> Vec<PathBuf> {
    if links == Links::Ignored || is_on_a_share(folder) {
        return Vec::new();
    }
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let is_recent = |since| was_within(TIME_A_PLACE_IS_KNOWN, since);
    let may_be_old = links == Links::FollowedOnceUntilTheirFolderChanges;
    let before = {
        let known = known();
        let before = known.links.get(folder).filter(|_| known.panes == panes);
        before.cloned()
    };
    if let Some(before) = &before
        && (is_recent(before.followed) || may_be_old && is_recent(before.checked))
    {
        return before.links.clone();
    }
    let now = now();
    let changed = {
        let _refused = refused_unless_on_a_share(folder);
        folder.metadata().and_then(|folder| folder.modified()).ok()
    };
    let found = match before {
        Some(before)
            if may_be_old
                && was_within(TIME_LINKS_ARE_TRUSTED, before.followed)
                && changed.is_some()
                && before.changed == changed =>
        {
            LinksIntoAPane {
                checked: now,
                ..before
            }
        }
        _ => LinksIntoAPane {
            followed: now,
            checked: now,
            changed,
            links: entries_of(folder)
                .into_iter()
                .filter(|(kind, _)| kind.is_symlink())
                .map(|(_, name)| folder.join(name))
                .filter(|link| leads_into_a_pane(link, is_in_a_pane))
                .collect(),
        },
    };
    let links = found.links.clone();
    let mut known = known();
    if known.panes == panes {
        known.links.insert(folder.to_path_buf(), found);
    }
    links
}

fn leads_into_a_pane(link: &Path, is_in_a_pane: &dyn Fn(&Path) -> bool) -> bool {
    let mut at = link.to_path_buf();
    for _ in 0..MOST_LINKS {
        let target = {
            let _refused = refused_unless_on_a_share(&at);
            std::fs::read_link(&at)
        };
        let Ok(target) = target else {
            return false;
        };
        at = at.parent().unwrap_or(&at).join(target);
        if is_on_a_share(&at) {
            return false;
        }
        if is_in_a_pane(at.parent().unwrap_or(&at)) {
            return true;
        }
    }
    true
}

fn is_git_gh_or_ssh(program: &Path) -> bool {
    let name = program.file_stem().unwrap_or_default();
    ["gh", "git", "ssh"]
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
}

fn files_a_shell_starts_with(shell: &OsStr, command: &Command) -> Vec<PathBuf> {
    let home = crate::shares::home_git_uses(|name| variable_of(command, name)).unwrap_or_default();
    let folder = |name: &str, default: PathBuf| {
        let named = variable_of(command, name).filter(|named| !named.is_empty());
        named.map_or(default, PathBuf::from)
    };
    let shell = shell.to_string_lossy();
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(&shell);
    match name.strip_suffix(".exe").unwrap_or(name) {
        "zsh" => vec![folder("ZDOTDIR", home).join(".zshenv")],
        "csh" | "tcsh" => vec![home.join(".tcshrc"), home.join(".cshrc")],
        "fish" => {
            let settings = folder("XDG_CONFIG_HOME", home.join(".config")).join("fish");
            let more = settings.join("conf.d");
            let names = entries_of(&more).into_iter().map(|(_, name)| name);
            let more: Vec<PathBuf> = names.map(|name| more.join(name)).collect();
            [vec![settings.join("config.fish")], more].concat()
        }
        _ => Vec::new(),
    }
}

fn whole_folders_of(path: &OsStr, started_in: Option<&Path>) -> Vec<PathBuf> {
    let started_in = started_in.map(|folder| crate::repo::strip_verbatim_prefix(folder.into()));
    std::env::split_paths(path)
        .filter(|entry| !entry.as_os_str().is_empty())
        .filter_map(|entry| match &started_in {
            Some(folder) => Some(folder.join(entry)),
            None => entry.is_absolute().then_some(entry),
        })
        .filter(|place| place.is_absolute() && !place.to_string_lossy().contains(SEPARATOR))
        .collect()
}

fn joined(folders: Vec<PathBuf>) -> OsString {
    match std::env::join_paths(folders) {
        Ok(joined) if !joined.is_empty() => joined,
        _ => crate::command::no_hooks_path().into(),
    }
}

fn refuse_a_program_of_a_pane(
    command: &mut Command,
    is_in_a_pane: &dyn Fn(&Path) -> bool,
    why_not: &dyn Fn(&Path) -> Option<Why>,
    before: &dyn Fn(&Path) -> Option<PathBuf>,
    told: &dyn Fn(&Why) -> String,
) -> io::Result<()> {
    let own_folder = std::env::current_exe().ok();
    let own_folder = own_folder.as_deref().and_then(Path::parent);
    let program = PathBuf::from(command.get_program());
    #[cfg(windows)]
    let adds_a_pane = git_for_windows::is_git(&program)
        && git_for_windows::folder_of_a_pane_git_adds(command, why_not).is_some();
    let refused_because = |folder: &Path| {
        if own_folder != Some(folder) && is_in_a_pane(folder) {
            return Some(Why::PanesWrite(folder.to_path_buf()));
        }
        #[cfg(windows)]
        if git_for_windows::is_git(&program) {
            return git_for_windows::refused_because(folder, adds_a_pane, why_not);
        }
        None
    };
    let refusal = |kind: io::ErrorKind, folder: &Path, because: &Why, program: &Path| {
        let reason = format!(
            "Paneflow does not run {} from {}, because {}. {}",
            program.display(),
            shown(folder),
            told(because),
            way_out(program)
        );
        Err(io::Error::new(kind, reason))
    };
    if program.components().count() != 1 || program.is_absolute() {
        let program = command
            .get_current_dir()
            .map_or_else(|| program.clone(), |folder| folder.join(&program));
        let program = std::path::absolute(&program).unwrap_or(program);
        let folder = program.parent().unwrap_or(&program);
        let is_led_into_a_pane = || own_folder != Some(folder) && is_in_a_pane(&program);
        let because = refused_because(folder)
            .or_else(|| is_led_into_a_pane().then(|| Why::PanesWrite(program.clone())));
        return because.map_or(Ok(()), |because| {
            let name = Path::new(program.file_name().unwrap_or(program.as_os_str()));
            refusal(io::ErrorKind::PermissionDenied, folder, &because, name)
        });
    }
    let own_path = command
        .get_envs()
        .find(|(name, _)| name.eq_ignore_ascii_case(PATH))
        .map(|(_, path)| path.unwrap_or_default().to_os_string());
    let of_paneflow = std::env::var_os(PATH).unwrap_or_default();
    let mut searched: Vec<PathBuf> = Vec::new();
    if let Some(path) = &own_path {
        searched.extend(std::env::split_paths(path));
    }
    if cfg!(windows) {
        searched.extend(own_folder.map(Path::to_path_buf));
        let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
        searched.extend(windows.iter().map(|windows| windows.join("System32")));
        searched.extend(windows);
    }
    searched.extend(std::env::split_paths(&of_paneflow));
    let is_there = |folder: &PathBuf| holds_program(folder, &program);
    let Some(found) = searched.iter().find(|folder| is_there(folder)) else {
        return Ok(());
    };
    let whole = std::path::absolute(found).unwrap_or_else(|_| found.clone());
    let refused_because = |folder: &Path| {
        let of_its_links = || why_not(folder).filter(|_| own_folder != Some(folder));
        refused_because(folder).or_else(of_its_links)
    };
    let Some(because) = refused_because(&whole) else {
        return Ok(());
    };
    let elsewhere = whole_folders_of(&of_paneflow, None)
        .into_iter()
        .find(|folder| {
            why_not(folder).is_none() && is_there(folder) && refused_because(folder).is_none()
        });
    let Some(elsewhere) = elsewhere else {
        return refusal(io::ErrorKind::NotFound, &whole, &because, &program);
    };
    let own_path = own_path.unwrap_or_default();
    let folders = std::env::split_paths(&own_path).filter(|folder| folder.is_absolute());
    command.env(
        PATH,
        joined(
            folders
                .chain(before(&elsewhere))
                .chain([elsewhere])
                .collect(),
        ),
    );
    Ok(())
}

fn holds_a_program_named(folder: &Path, name: impl AsRef<Path>) -> bool {
    let holds_file = || {
        let _refused = refused_unless_on_a_share(folder);
        let file = folder.join(&name);
        #[cfg(unix)]
        return is_a_file(&file) && refusing_programs::can_be_started(&file);
        #[cfg(windows)]
        is_a_file(&file)
    };
    holds_file() || cfg!(windows) && holds_program(folder, name.as_ref())
}

fn holds_program(folder: &Path, program: &Path) -> bool {
    let _refused = refused_unless_on_a_share(folder);
    let mut program = folder.join(program);
    if cfg!(windows) && program.extension().is_none() {
        program.set_extension("exe");
    }
    is_a_file(&program)
}

fn is_in_a_pane(
    place: &Path,
    panes: &[PathBuf],
    places: &impl Deref<Target = Vec<FolderPlace>>,
) -> bool {
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let is_recent = |since: &Instant| was_within(TIME_A_PLACE_IS_KNOWN, *since);
    {
        let mut known = known();
        if known.panes != panes {
            *known = Known {
                panes: panes.to_vec(),
                ..Known::default()
            };
        }
        if let Some((_, answer)) = known
            .places
            .get(place)
            .filter(|(since, _)| is_recent(since))
        {
            return *answer;
        }
    }
    let leads_to_a_pane = || {
        let way = Way::to(place);
        let is_held = |at: &FolderPlace| places.iter().any(|pane| pane.holds(at));
        way.hidden.is_some() || way.places().iter().any(is_held)
    };
    let answer = !is_on_a_share(place) && leads_to_a_pane();
    let mut known = known();
    if known.panes == panes {
        known.places.retain(|_, (since, _)| is_recent(since));
        known.places.insert(place.to_path_buf(), (now(), answer));
        if answer && known.told.insert(place.to_path_buf()) {
            log::info!(
                "programs: Paneflow runs none from {}, because {}",
                shown(place),
                Why::PanesWrite(place.to_path_buf()).told(panes)
            );
        }
    }
    answer
}
