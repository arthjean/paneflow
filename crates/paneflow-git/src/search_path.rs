use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_home::FolderPlace;

use crate::hardening::listed_folders;
use crate::leads::data::entries_of;
use crate::pointers::{is_on_a_share, place_of, refused_unless_on_a_share};
use crate::shares::variable_of;
use crate::work_tree::{Way, readable, shown};

#[cfg(windows)]
#[path = "git_for_windows.rs"]
mod git_for_windows;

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
}

struct LinksOfThePath {
    since: Instant,
    path: OsString,
    panes: Vec<PathBuf>,
    links: Arc<HashMap<String, Vec<PathBuf>>>,
}

static LINKS_OF_THE_PATH: Mutex<Option<LinksOfThePath>> = Mutex::new(None);

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Default)]
pub struct LeftOut(Vec<Refused>);

#[derive(Clone, Debug)]
struct Refused {
    folder: PathBuf,
    because: String,
}

#[derive(Clone, Debug)]
enum Why {
    PanesWrite(PathBuf),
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
        if self.0.is_empty() || output.status.success() {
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
        let is_of_a_name = |letter: char| letter.is_alphanumeric() || "-_.+".contains(letter);
        let words: HashSet<String> = failure
            .split(|letter| !is_of_a_name(letter))
            .map(|word| word.trim_matches('.').to_lowercase())
            .filter(|word| !word.is_empty())
            .collect();
        self.0.iter().find_map(|Refused { folder, because }| {
            let program = entries_of(folder).into_iter().find_map(|(kind, name)| {
                let name = Path::new(&name);
                let is_named = |name: Option<&OsStr>| {
                    name.is_some_and(|name| words.contains(&name.to_string_lossy().to_lowercase()))
                };
                let is_told = is_named(name.file_name()) || is_named(name.file_stem());
                (!kind.is_dir() && is_told).then(|| name.display().to_string())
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
        keep_panes_out_of_the_search_of(command)?;
        crate::leads::ssh::refuse_to_connect_through_a_pane(command)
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
    let listed = listed_folders();
    if listed.as_ref().is_ok_and(Vec::is_empty) {
        return Ok(LeftOut::default());
    }
    let started_in = started_in.filter(|_| listed.is_ok());
    let panes = listed.unwrap_or_default();
    let places = LazyCell::new(|| panes.iter().map(|pane| place_of(pane)).collect());
    let is_in_a_pane = |place: &Path| is_in_a_pane(place, &panes, &places);

    #[cfg(windows)]
    if starts_ssh(Path::new(command.get_program())) {
        command.env(NO_PROGRAM_OF_THE_CURRENT_FOLDER, "1");
    }
    for name in PLACES_PROGRAMS_ARE_READ_FROM {
        let place = variable_of(command, name).map(PathBuf::from);
        if place.is_some_and(|place| !place.is_absolute() || is_in_a_pane(&place)) {
            command.env_remove(name);
        }
    }
    let told = |why: &Why| why.told(&panes);
    let written_by_a_pane = |folder: PathBuf| Refused {
        because: told(&Why::PanesWrite(folder.clone())),
        folder,
    };
    let mut left_out = Vec::new();
    if let Some(path) = variable_of(command, PATH) {
        let (in_a_pane, kept): (Vec<_>, Vec<_>) = whole_folders_of(&path, started_in)
            .into_iter()
            .partition(|folder| is_in_a_pane(folder));
        left_out = in_a_pane.into_iter().map(written_by_a_pane).collect();
        #[cfg(windows)]
        let kept = git_for_windows::with_a_git_no_pane_wrote(
            command,
            kept,
            &is_in_a_pane,
            &told,
            &mut left_out,
        );
        let safe = joined(kept);
        if safe != path {
            command.env(PATH, safe);
        }
    }
    refuse_a_program_of_a_pane(command, &is_in_a_pane, &told)?;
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
            crate::leads::program_a_variable_names(named).map_or_else(
                || {
                    let path = variable_of(command, PATH).unwrap_or_default();
                    link_into_a_pane(&named.to_string_lossy(), &path, &panes).is_some()
                },
                |program| !program.is_absolute() || is_in_a_pane(&program),
            )
        };
        if named.as_ref().is_some_and(is_found_in_a_pane) {
            command.env_remove(name);
        }
    }
    Ok(LeftOut(left_out))
}

pub(crate) fn link_into_a_pane(name: &str, path: &OsStr, panes: &[PathBuf]) -> Option<PathBuf> {
    let links = links_of_the_path(path, panes);
    let name = crate::leads::name_of_a_program(OsStr::new(name));
    START_THE_NAME_OF_A_PROGRAM_OF_GIT
        .iter()
        .filter_map(|start| links.get(&format!("{start}{name}")))
        .flatten()
        .find(|link| Way::to(link).crosses(panes))
        .cloned()
}

fn links_of_the_path(path: &OsStr, panes: &[PathBuf]) -> Arc<HashMap<String, Vec<PathBuf>>> {
    let known = || {
        LINKS_OF_THE_PATH
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let is_still_known = |known: &&LinksOfThePath| {
        known.since.elapsed() < TIME_A_PLACE_IS_KNOWN && known.path == path && known.panes == panes
    };
    if let Some(known) = known().as_ref().filter(is_still_known) {
        return Arc::clone(&known.links);
    }
    let mut links: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for folder in whole_folders_of(path, None) {
        if is_on_a_share(&folder) || Way::to(&folder).crosses(panes) {
            continue;
        }
        for (kind, name) in entries_of(&folder) {
            if kind.is_symlink() {
                let link = folder.join(&name);
                let name = crate::leads::name_of_a_program(&name);
                links.entry(name).or_default().push(link);
            }
        }
    }
    let links = Arc::new(links);
    *known() = Some(LinksOfThePath {
        since: Instant::now(),
        path: path.to_os_string(),
        panes: panes.to_vec(),
        links: Arc::clone(&links),
    });
    links
}

#[cfg(windows)]
fn starts_ssh(program: &Path) -> bool {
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
    told: &dyn Fn(&Why) -> String,
) -> io::Result<()> {
    let own_folder = std::env::current_exe().ok();
    let own_folder = own_folder.as_deref().and_then(Path::parent);
    let program = PathBuf::from(command.get_program());
    #[cfg(windows)]
    let adds_a_pane = git_for_windows::is_git(&program)
        && git_for_windows::folder_of_a_pane_git_adds(command, is_in_a_pane).is_some();
    let refused_because = |folder: &Path| {
        if own_folder != Some(folder) && is_in_a_pane(folder) {
            return Some(Why::PanesWrite(folder.to_path_buf()));
        }
        #[cfg(windows)]
        if git_for_windows::is_git(&program) {
            return git_for_windows::refused_because(folder, adds_a_pane, is_in_a_pane);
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
    let Some(because) = refused_because(&whole) else {
        return Ok(());
    };
    let elsewhere = whole_folders_of(&of_paneflow, None)
        .into_iter()
        .find(|folder| {
            !is_in_a_pane(folder) && is_there(folder) && refused_because(folder).is_none()
        });
    let Some(elsewhere) = elsewhere else {
        return refusal(io::ErrorKind::NotFound, &whole, &because, &program);
    };
    let own_path = own_path.unwrap_or_default();
    let folders = std::env::split_paths(&own_path).filter(|folder| folder.is_absolute());
    command.env(PATH, joined(folders.chain([elsewhere]).collect()));
    Ok(())
}

fn holds_program(folder: &Path, program: &Path) -> bool {
    let _refused = refused_unless_on_a_share(folder);
    let mut program = folder.join(program);
    if cfg!(windows) && program.extension().is_none() {
        program.set_extension("exe");
    }
    program.is_file()
}

fn is_in_a_pane(
    place: &Path,
    panes: &[PathBuf],
    places: &impl Deref<Target = Vec<FolderPlace>>,
) -> bool {
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let is_recent = |since: &Instant| since.elapsed() < TIME_A_PLACE_IS_KNOWN;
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
        known
            .places
            .insert(place.to_path_buf(), (Instant::now(), answer));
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
