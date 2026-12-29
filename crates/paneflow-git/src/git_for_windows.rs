use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

use super::{
    PATH, Refused, TIME_A_PLACE_IS_KNOWN, Why, holds_program, refused_unless_on_a_share,
    variable_of, whole_folders_of,
};

const SYSTEMS: [&str; 5] = ["ucrt64", "mingw64", "clangarm64", "mingw32", "clang64"];

const LIBRARIES_OF_A_GIT_THAT_ADDS_NOTHING: [&str; 2] = ["msys-2.0.dll", "cygwin1.dll"];

const MAX_LAUNCHERS_IN_A_ROW: usize = 4;

#[derive(Clone, Debug)]
struct Install {
    root: PathBuf,
    systems: Vec<PathBuf>,
    programs: Vec<PathBuf>,
}

impl Install {
    fn of_windows(root: &Path, systems: Vec<PathBuf>) -> Self {
        let mut programs: Vec<PathBuf> = systems
            .iter()
            .flat_map(|system| {
                let helpers = system.join("libexec").join("git-core");
                let programs = system.join("bin");
                [programs.join("git.exe"), programs, helpers]
            })
            .collect();
        programs.push(tools_of(root));
        if has_a_shell(root) {
            programs.push(tools_of(root).join("sh.exe"));
        }
        Self {
            root: root.to_path_buf(),
            systems,
            programs,
        }
    }

    fn is_started_by(&self, folder: &Path) -> Option<&'static str> {
        ["cmd", "bin"]
            .into_iter()
            .find(|name| !self.systems.is_empty() && is_same(folder, &self.root.join(name)))
    }
}

type Installs = HashMap<PathBuf, (Instant, Option<Install>)>;

static INSTALLS: LazyLock<Mutex<Installs>> = LazyLock::new(Mutex::default);

pub(super) fn is_git(program: &Path) -> bool {
    program
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("git"))
}

pub(super) fn folder_of_a_pane_git_adds(
    command: &Command,
    why_not: &dyn Fn(&Path) -> Option<Why>,
) -> Option<PathBuf> {
    crate::shares::home_git_uses(|name| variable_of(command, name))
        .map(|home| home.join("bin"))
        .filter(|added| why_not(added).is_some())
}

pub(super) fn refused_because(
    folder: &Path,
    adds_a_pane: bool,
    why_not: &dyn Fn(&Path) -> Option<Why>,
) -> Option<Why> {
    judged(folder, adds_a_pane, why_not).err()
}

pub(super) fn with_a_git_no_pane_wrote(
    command: &mut Command,
    mut kept: Vec<PathBuf>,
    why_not: &dyn Fn(&Path) -> Option<Why>,
    told: &dyn Fn(&Why) -> String,
    left_out: &mut Vec<Refused>,
) -> Vec<PathBuf> {
    let is_git = is_git(Path::new(command.get_program()));
    let added = folder_of_a_pane_git_adds(command, why_not);
    let holds_git = |folder: &Path| holds_program(folder, Path::new("git"));
    let of_paneflow = std::env::var_os(PATH).unwrap_or_default();
    let elsewhere = whole_folders_of(&of_paneflow, None)
        .into_iter()
        .filter(|folder| is_git && !kept.contains(folder) && why_not(folder).is_none());
    let mut refused = Vec::new();
    let mut chosen = None;
    for folder in kept.iter().cloned().chain(elsewhere) {
        if !holds_git(&folder) {
            continue;
        }
        match judged(&folder, added.is_some(), why_not) {
            Ok(install) => {
                chosen = Some((folder, install));
                break;
            }
            Err(why) => refused.push(Refused {
                folder,
                because: told(&why),
            }),
        }
    }
    let holds_any = chosen.is_some() || !refused.is_empty();
    kept.retain(|folder| refused.iter().all(|refused| refused.folder != *folder));
    left_out.append(&mut refused);
    if let Some((folder, _)) = &chosen
        && !kept.contains(folder)
    {
        kept.push(folder.clone());
    }
    let Some(added) = added.filter(|_| holds_any) else {
        return kept;
    };
    if left_out.iter().all(|refused| refused.folder != added) {
        let why = why_not(&added).unwrap_or_else(|| Why::PanesWrite(added.clone()));
        left_out.push(Refused {
            because: told(&why),
            folder: added,
        });
    }
    let Some((_, install)) = chosen else {
        return kept;
    };
    let Some(system) = install.systems.first() else {
        return kept;
    };
    let own = system.join("bin");
    let tools = tools_of(&install.root);
    let mut kept: Vec<PathBuf> = kept
        .into_iter()
        .filter(|folder| !is_same(folder, &own))
        .filter_map(|folder| {
            let Some(other) = install_of(&folder) else {
                return Some(folder);
            };
            match other.is_started_by(&folder) {
                None => Some(folder),
                Some("bin") if judged(&folder, true, why_not).is_ok() => {
                    Some(tools_of(&other.root))
                }
                Some(_) => None,
            }
        })
        .collect();
    if is_git {
        kept.retain(|folder| !is_same(folder, &tools));
        kept.insert(0, tools);
    } else if !kept.iter().any(|folder| is_same(folder, &tools)) {
        kept.push(tools);
    }
    kept.insert(0, own);
    let name = system.file_name().unwrap_or_default();
    command.env("MSYSTEM", name.to_ascii_uppercase());
    if variable_of(command, "PLINK_PROTOCOL").is_none() {
        command.env("PLINK_PROTOCOL", "ssh");
    }
    kept
}

fn judged(
    folder: &Path,
    adds_a_pane: bool,
    why_not: &dyn Fn(&Path) -> Option<Why>,
) -> Result<Install, Why> {
    let install = install_of(folder).ok_or(Why::ItsProgramsAreUnknown)?;
    if let Some(place) = install
        .programs
        .iter()
        .find(|place| why_not(place).is_some())
    {
        return Err(Why::PanesWriteTheGitItStarts(place.clone()));
    }
    if adds_a_pane && !install.systems.is_empty() && !has_a_shell(&install.root) {
        return Err(Why::ItsProgramsAreUnknown);
    }
    Ok(install)
}

fn install_of(folder: &Path) -> Option<Install> {
    let known = || INSTALLS.lock().unwrap_or_else(PoisonError::into_inner);
    let is_recent = |since: &Instant| since.elapsed() < TIME_A_PLACE_IS_KNOWN;
    if let Some((_, install)) = known().get(folder).filter(|(since, _)| is_recent(since)) {
        return install.clone();
    }
    let install = holds_program(folder, Path::new("git"))
        .then(|| install_led_to_by(folder, MAX_LAUNCHERS_IN_A_ROW))
        .flatten();
    let mut known = known();
    known.retain(|_, (since, _)| is_recent(since));
    known.insert(folder.to_path_buf(), (Instant::now(), install.clone()));
    install
}

fn install_led_to_by(folder: &Path, launchers_left: usize) -> Option<Install> {
    let _refused = refused_unless_on_a_share(folder);
    if let Some(next) = program_a_shim_starts(folder) {
        let next = next?;
        let started = next.parent()?;
        let is_git = is_git(&next) && next.is_absolute() && holds_program(started, &next);
        let left = launchers_left.checked_sub(1).filter(|_| is_git)?;
        let mut install = install_led_to_by(started, left)?;
        install.programs.extend([started.to_path_buf(), next]);
        return Some(install);
    }
    let above = folder.parent()?;
    let adds_nothing = LIBRARIES_OF_A_GIT_THAT_ADDS_NOTHING
        .iter()
        .any(|library| folder.join(library).is_file());
    if adds_nothing {
        let helpers = ["lib", "libexec"].map(|name| above.join(name).join("git-core"));
        return Some(Install {
            root: above.to_path_buf(),
            systems: Vec::new(),
            programs: [vec![folder.join("git.exe")], helpers.to_vec()].concat(),
        });
    }
    let is_named = |folder: &Path, names: &[&str]| {
        let name = folder.file_name().unwrap_or_default();
        names.iter().any(|other| name.eq_ignore_ascii_case(other))
    };
    let system = match above.parent() {
        Some(system) if is_named(folder, &["git-core"]) && is_named(above, &["libexec"]) => system,
        _ if is_named(folder, &["bin"]) => above,
        _ => folder,
    };
    if is_named(system, &SYSTEMS) && system.join("bin").join("git.exe").is_file() {
        return Some(Install::of_windows(system.parent()?, vec![system.into()]));
    }
    if !is_named(folder, &["cmd", "bin"]) {
        return None;
    }
    let systems: Vec<PathBuf> = SYSTEMS
        .iter()
        .map(|name| above.join(name))
        .filter(|system| system.join("bin").join("git.exe").is_file())
        .collect();
    (!systems.is_empty()).then(|| Install::of_windows(above, systems))
}

fn program_a_shim_starts(folder: &Path) -> Option<Option<PathBuf>> {
    if let Ok(target) = std::fs::read_link(folder.join("git.exe")) {
        return Some(Some(folder.join(target)));
    }
    let shim = folder.join("git.shim");
    if !shim.exists() {
        return None;
    }
    let text = std::fs::read_to_string(shim).unwrap_or_default();
    let settings: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.trim(), value.trim().trim_matches('"')))
        .collect();
    match settings[..] {
        [("path", program)] => Some(Some(PathBuf::from(program))),
        _ => Some(None),
    }
}

fn tools_of(root: &Path) -> PathBuf {
    root.join("usr").join("bin")
}

fn has_a_shell(root: &Path) -> bool {
    tools_of(root).join("sh.exe").is_file()
}

fn is_same(folder: &Path, other: &Path) -> bool {
    let spelled = |path: &Path| {
        let path = path.to_string_lossy().replace('/', r"\").to_lowercase();
        path.trim_end_matches('\\').to_string()
    };
    spelled(folder) == spelled(other)
}
