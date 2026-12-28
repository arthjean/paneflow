use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paneflow_home::FolderPlace;

use crate::hardening::listed_folders;
use crate::leads::data::entries_of;
use crate::pointers::{is_on_a_share, place_of, refused_unless_on_a_share};
use crate::shares::variable_of;
use crate::work_tree::{Way, shown};

#[cfg(windows)]
#[path = "git_for_windows.rs"]
mod git_for_windows;

const PATH: &str = "PATH";

const PLACES_PROGRAMS_ARE_READ_FROM: [&str; 2] = ["BASH_ENV", "GIT_EXEC_PATH"];

const SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

const TIME_A_PLACE_IS_KNOWN: Duration = Duration::from_secs(5);

pub const LEFT_OUT_OF_THE_PATH: &str = " (Paneflow left ";

const WRITTEN_BY_A_PANE: &str = "a sandboxed pane can write that folder";

const WAY_OUT: &str = "Close that pane, then trust its folder in Settings, Worktrees";

#[derive(Default)]
struct Known {
    panes: Vec<PathBuf>,
    places: HashMap<PathBuf, (Instant, bool)>,
    told: HashSet<PathBuf>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug, Default)]
pub struct LeftOut(Vec<Refused>);

#[derive(Clone, Debug)]
struct Refused {
    folder: PathBuf,
    because: &'static str,
}

impl Refused {
    fn written_by_a_pane(folder: PathBuf) -> Self {
        Self {
            folder,
            because: WRITTEN_BY_A_PANE,
        }
    }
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
                 {WAY_OUT}",
                shown(&folder.components().collect::<PathBuf>())
            ))
        })
    }
}

pub fn vet_every_launch() {
    paneflow_process::vet_every_launch_with(|command| {
        keep_panes_out_of_the_search_of(command).map(drop)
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

    for name in PLACES_PROGRAMS_ARE_READ_FROM {
        let place = variable_of(command, name).map(PathBuf::from);
        if place.is_some_and(|place| !place.is_absolute() || is_in_a_pane(&place)) {
            command.env_remove(name);
        }
    }
    let mut left_out = Vec::new();
    if let Some(path) = variable_of(command, PATH) {
        let (in_a_pane, kept): (Vec<_>, Vec<_>) = whole_folders_of(&path, started_in)
            .into_iter()
            .partition(|folder| is_in_a_pane(folder));
        left_out = in_a_pane
            .into_iter()
            .map(Refused::written_by_a_pane)
            .collect();
        #[cfg(windows)]
        let kept =
            git_for_windows::with_a_git_no_pane_wrote(command, kept, &is_in_a_pane, &mut left_out);
        let safe = joined(kept);
        if safe != path {
            command.env(PATH, safe);
        }
    }
    refuse_a_program_of_a_pane(command, &is_in_a_pane)?;
    Ok(LeftOut(left_out))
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
) -> io::Result<()> {
    let own_folder = std::env::current_exe().ok();
    let own_folder = own_folder.as_deref().and_then(Path::parent);
    let program = PathBuf::from(command.get_program());
    #[cfg(windows)]
    let adds_a_pane = git_for_windows::is_git(&program)
        && git_for_windows::folder_of_a_pane_git_adds(command, is_in_a_pane).is_some();
    let refused_because = |folder: &Path| {
        if own_folder != Some(folder) && is_in_a_pane(folder) {
            return Some(WRITTEN_BY_A_PANE);
        }
        #[cfg(windows)]
        if git_for_windows::is_git(&program) {
            return git_for_windows::refused_because(folder, adds_a_pane, is_in_a_pane);
        }
        None
    };
    let refusal = |kind: io::ErrorKind, folder: &Path, because: &str, program: &Path| {
        let reason = format!(
            "Paneflow does not run {} from {}, because {because}. {WAY_OUT}",
            program.display(),
            shown(folder)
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
        let because =
            refused_because(folder).or_else(|| is_led_into_a_pane().then_some(WRITTEN_BY_A_PANE));
        return because.map_or(Ok(()), |because| {
            let name = Path::new(program.file_name().unwrap_or(program.as_os_str()));
            refusal(io::ErrorKind::PermissionDenied, folder, because, name)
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
        return refusal(io::ErrorKind::NotFound, &whole, because, &program);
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
                "programs: Paneflow runs none from {}, because {WRITTEN_BY_A_PANE}",
                shown(place)
            );
        }
    }
    answer
}
