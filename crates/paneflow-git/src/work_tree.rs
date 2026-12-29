use std::ffi::OsStr;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_home::{ClaimError, Claimant, FolderClaim, FolderPlace, claim_folders_placed_by};
use paneflow_process::NoNetworkShares;

use crate::hardening::{
    Located, SANDBOX_REACHES_IT, accepted_in, is_restricted, listed_folders, located_in, state_home,
};
use crate::pointers::{
    is_absent, is_on_a_share, place_of, refused_on_this_thread, refused_unless_on_a_share,
};

const PATIENCE: Duration = Duration::from_secs(3);

const ONLY_READ_BY_GIT: &[&str] = &["hooks", "info", "modules"];

pub(crate) const MOST_LINKS: usize = 64;

#[cfg(windows)]
const NETWORK_DEVICES: &[&str] = &[
    r"\Device\Mup",
    r"\Device\LanmanRedirector",
    r"\Device\WebDavRedirector",
];

const RETRY_DELAY: Duration = Duration::from_millis(50);

pub struct WorkTreeHold {
    _claim: Option<FolderClaim>,
    restricted: bool,
    beside_a_pane: bool,
    repository: PathBuf,
    work_tree: PathBuf,
    git_directory: Option<Located>,
    _refused: Option<crate::shares::SharesRefused>,
}

impl WorkTreeHold {
    pub(crate) fn is_restricted(&self) -> bool {
        self.restricted
    }

    pub(crate) fn git_directory(&self) -> Option<&Located> {
        self.git_directory.as_ref()
    }

    pub(crate) fn is_beside_a_pane(&self) -> bool {
        self.beside_a_pane
    }

    pub(crate) fn repository(&self) -> &Path {
        &self.repository
    }

    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    pub(crate) fn named_worktree(&self, name: &OsStr) -> Result<PathBuf, String> {
        self.git_directory
            .as_ref()
            .filter(|_| !name.is_empty())
            .map(|located| located.common_dir.join("worktrees").join(name))
            .ok_or_else(|| format!("{} has no git directory", shown(&self.work_tree)))
    }

    #[cfg(not(windows))]
    pub(crate) fn refuse_links_in_the_way_of(
        &self,
        _checkout: &Path,
        _target: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn refuse_links_in_the_way_of(
        &self,
        checkout: &Path,
        target: &str,
    ) -> Result<(), String> {
        if self.restricted {
            let (root, files) = crate::hardening::files_a_switch_may_change(checkout, target)?;
            tracked::refuse_what_leads_elsewhere(&root, &files)?;
        }
        Ok(())
    }
}

pub fn hold(repo: &Path, work_tree: &Path) -> Result<WorkTreeHold, String> {
    hold_for(repo, work_tree, PATIENCE)
}

pub(crate) fn hold_for(
    repo: &Path,
    work_tree: &Path,
    patience: Duration,
) -> Result<WorkTreeHold, String> {
    hold_folders(repo, Some(work_tree), Purpose::ToChangeIt(patience))
}

pub(crate) fn hold_for_a_new_worktree(
    repo: &Path,
    work_tree: &Path,
) -> Result<WorkTreeHold, String> {
    hold_folders(repo, Some(work_tree), Purpose::ToAddAWorktree)
}

pub(crate) fn hold_git_directory(repo: &Path) -> Result<WorkTreeHold, String> {
    hold_folders(repo, None, Purpose::ToChangeIt(Duration::ZERO))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    ToChangeIt(Duration),
    ToAddAWorktree,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Hidden {
    at: PathBuf,
    why: String,
}

impl Hidden {
    pub(crate) fn new(at: &Path, why: &std::io::Error) -> Self {
        Self {
            at: at.to_path_buf(),
            why: why.to_string(),
        }
    }

    pub(crate) fn if_a_pane_could_hide_it(self) -> Option<Self> {
        let is_apart = listed_folders().is_ok_and(|folders| {
            let parent = self.at.parent().unwrap_or(&self.at);
            let real = real_path_to(parent).join(self.at.file_name().unwrap_or_default());
            let places = [&self.at, &real].map(|at| place_of(at));
            !folders.iter().any(|folder| {
                let folder = place_of(folder);
                places.iter().any(|place| folder.holds(place))
            })
        });
        (!is_apart).then_some(self)
    }

    pub(crate) fn refusal(&self) -> String {
        format!(
            "a sandboxed pane can write in that folder, and Paneflow cannot check {} for links: {}. Give yourself access to it again, or remove it, then try again",
            shown(&self.at),
            self.why
        )
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Way {
    pub links: Vec<PathBuf>,
    pub real: PathBuf,
    pub hidden: Option<Hidden>,
    passed: Vec<PathBuf>,
    ends_on_a_planted_share: bool,
}

impl Way {
    pub(crate) fn to(path: &Path) -> Self {
        let named = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let Followed {
            links,
            mut passed,
            end,
            hidden,
        } = followed(&named);
        let ends_on_a_planted_share = links
            .last()
            .is_some_and(|link| crate::pointers::leads_to_a_planted_share(link, &end));
        passed.push(crate::repo::normalize_lexically(&end));
        let real = if ends_on_a_planted_share || hidden.is_some() {
            end
        } else {
            real_path_to(&end)
        };
        Self {
            links,
            real: crate::repo::strip_verbatim_prefix(real),
            hidden,
            passed,
            ends_on_a_planted_share,
        }
    }

    pub(crate) fn places(&self) -> Vec<FolderPlace> {
        let _refused = self.refused_if_it_ends_on_a_planted_share();
        self.links
            .iter()
            .chain(&self.passed)
            .chain((self.passed.last() != Some(&self.real)).then_some(&self.real))
            .map(|place| place_of(place))
            .collect()
    }

    fn refused_if_it_ends_on_a_planted_share(&self) -> Option<NoNetworkShares> {
        self.ends_on_a_planted_share
            .then(refused_on_this_thread)
            .flatten()
    }

    pub(crate) fn crosses(&self, folders: &[PathBuf]) -> bool {
        self.crossed(folders).is_some()
    }

    pub(crate) fn crossed<'a>(&self, folders: &'a [PathBuf]) -> Option<&'a PathBuf> {
        let places = self.places();
        folders.iter().find(|folder| {
            let folder = place_of(folder);
            places.iter().any(|place| folder.holds(place))
        })
    }

    fn is_spelled_where_it_is(&self) -> bool {
        self.links.is_empty() && self.passed == [self.real.as_path()]
    }

    pub(crate) fn leaves<'a>(&self, folders: &'a [PathBuf]) -> Option<(&Path, &'a Path)> {
        if folders.is_empty() || self.is_spelled_where_it_is() {
            return None;
        }
        let _refused = self.refused_if_it_ends_on_a_planted_share();
        let real = place_of(&self.real);
        folders.iter().find_map(|folder| {
            let place = place_of(folder);
            let holds = |link: &&PathBuf| place.holds(&place_of(link));
            let inside = self.links.iter().chain(&self.passed).find(holds)?;
            (!place.holds(&real)).then_some((inside.as_path(), folder.as_path()))
        })
    }
}

struct Followed {
    links: Vec<PathBuf>,
    passed: Vec<PathBuf>,
    end: PathBuf,
    hidden: Option<Hidden>,
}

#[derive(PartialEq, Eq)]
struct Found {
    repository: Way,
    work_tree: Option<Way>,
    located: Option<Located>,
}

impl Found {
    fn from(repo: &Path, work_tree: Option<&Path>) -> Self {
        Self {
            repository: Way::to(repo),
            work_tree: work_tree.map(Way::to),
            located: located_in(repo).ok().flatten(),
        }
    }

    fn ways(&self) -> impl Iterator<Item = &Way> {
        std::iter::once(&self.repository).chain(&self.work_tree)
    }

    fn new_worktree(&self) -> Vec<PathBuf> {
        self.work_tree
            .iter()
            .flat_map(|way| {
                let real = (!way.ends_on_a_planted_share).then_some(&way.real);
                way.links.iter().chain(real)
            })
            .cloned()
            .collect()
    }

    fn folders_to_claim(&self) -> Vec<PathBuf> {
        let apart = self
            .located
            .iter()
            .filter_map(Located::root_apart_from_its_git_directory)
            .map(Path::to_path_buf);
        self.repository
            .links
            .iter()
            .cloned()
            .chain(self.new_worktree())
            .chain(apart)
            .chain(self.located.iter().flat_map(git_directories_of))
            .collect()
    }
}

fn refuse_a_restricted_share(repo: &Path) -> Result<(), String> {
    let is_a_restricted_share = cfg!(windows)
        && is_on_a_share(repo)
        && listed_folders().is_ok_and(|folders| is_restricted(repo, &folders));
    if is_a_restricted_share {
        accepted_in(repo)?;
    }
    Ok(())
}

fn hold_folders(
    repo: &Path,
    work_tree: Option<&Path>,
    purpose: Purpose,
) -> Result<WorkTreeHold, String> {
    let named = work_tree.unwrap_or(repo);
    let Some(home) = state_home() else {
        return Ok(WorkTreeHold {
            _claim: None,
            restricted: false,
            beside_a_pane: false,
            repository: repo.to_path_buf(),
            work_tree: named.to_path_buf(),
            git_directory: None,
            _refused: None,
        });
    };
    refuse_a_restricted_share(repo)?;
    let deadline = Instant::now()
        + match purpose {
            Purpose::ToChangeIt(patience) => patience,
            Purpose::ToAddAWorktree => PATIENCE,
        };
    let (found, claimed, beside_a_pane) = loop {
        let found = Found::from(repo, work_tree);
        #[cfg(test)]
        crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheClaim);
        let left = deadline.saturating_duration_since(Instant::now());
        let whole = found.folders_to_claim();
        let claim = |folders: &[PathBuf], patience| {
            claim_folders_placed_by(place_of, &home, Claimant::GitAction, folders, patience)
        };
        let (claimed, beside_a_pane) = match purpose {
            Purpose::ToChangeIt(_) => (claim(&whole, left), false),
            Purpose::ToAddAWorktree => match claim(&whole, Duration::ZERO) {
                Err(ClaimError::Held(_)) => (claim(&found.new_worktree(), Duration::ZERO), true),
                claimed => (claimed, false),
            },
        };
        if Found::from(repo, work_tree) == found {
            break (found, claimed, beside_a_pane);
        }
        drop(claimed);
        if Instant::now() >= deadline {
            return Err(format!(
                "{SANDBOX_REACHES_IT}, and {} changed while Paneflow checked it",
                shown(named)
            ));
        }
        std::thread::sleep(RETRY_DELAY);
    };
    let (folders, known) = match listed_folders() {
        Ok(folders) => (folders, true),
        Err(_) => (Vec::new(), false),
    };
    if let Some(hidden) = found.ways().find_map(|way| way.hidden.as_ref()) {
        return Err(hidden.refusal());
    }
    if let Some((link, folder)) = found.ways().find_map(|way| way.leaves(&folders)) {
        return Err(leads_out(link, folder));
    }
    if beside_a_pane {
        if let Err(ClaimError::Held(folder)) = &claimed {
            return Err(reached_by_a_pane(
                named,
                &format!("a sandboxed pane is open in {}", shown(folder)),
            ));
        }
        if !known {
            return Err(format!(
                "a sandboxed pane is open in {}, and Paneflow cannot tell which folders such panes can write. Close that pane, then try again",
                shown(repo)
            ));
        }
        let new_worktree = found.work_tree.as_ref();
        if let Some(folder) = new_worktree.and_then(|way| way.crossed(&folders)) {
            return Err(reached_by_a_pane(
                named,
                &format!(
                    "sandboxed panes were opened in {}, and one is open in the repository",
                    shown(folder)
                ),
            ));
        }
    }
    let restricted = beside_a_pane
        || !known
        || is_restricted(repo, &folders)
        || found
            .ways()
            .any(|way| is_restricted(&way.real, &folders) || way.crossed(&folders).is_some());
    let claim = match claimed {
        Ok(claim) => Some(claim),
        Err(ClaimError::Io(error)) if !restricted => {
            log::warn!(
                "git: cannot keep sandboxed panes out of {}: {error}",
                named.display()
            );
            None
        }
        Err(error) => return Err(not_claimed(error)),
    };
    if !restricted {
        return Ok(WorkTreeHold {
            _claim: claim,
            restricted,
            beside_a_pane,
            repository: repo.to_path_buf(),
            work_tree: named.to_path_buf(),
            git_directory: found.located,
            _refused: None,
        });
    }
    let refused = crate::shares::refused_here()?;
    let accepted = accepted_in(&found.repository.real)?;
    if accepted != found.located {
        return Err(format!(
            "{SANDBOX_REACHES_IT}, and it changed while Paneflow checked it"
        ));
    }
    if let Some(located) = accepted.as_ref().filter(|_| !beside_a_pane) {
        refuse_links_in_the_directories_of(located)?;
    }
    let Found {
        repository,
        work_tree,
        ..
    } = found;
    Ok(WorkTreeHold {
        _claim: claim,
        restricted,
        beside_a_pane,
        work_tree: work_tree.map_or_else(|| repository.real.clone(), |way| way.real),
        repository: repository.real,
        git_directory: accepted,
        _refused: Some(refused),
    })
}

fn followed(path: &Path) -> Followed {
    crate::counters::record_a_path_followed();
    let mut links = Vec::new();
    let mut passed = Vec::new();
    let mut hidden = None;
    let mut way = without_substituted_drives(path.to_path_buf());
    while links.len() < MOST_LINKS {
        passed.extend(folders_left_before_a_link_in(&way));
        let found = {
            let _refused = refused_unless_on_a_share(&way);
            first_readable_link_in(&way)
        };
        let (link, target, below) = match found {
            Ok(Some(found)) => found,
            Ok(None) => break,
            Err(unseen) => {
                hidden = Some(unseen);
                break;
            }
        };
        let parent = link.parent().unwrap_or(&link);
        let target = parent.join(target);
        let name = link.file_name().unwrap_or_default();
        links.push(crate::repo::strip_verbatim_prefix(
            real_path_to(parent).join(name),
        ));
        passed.push(link.clone());
        let is_planted = links
            .last()
            .is_some_and(|link| crate::pointers::leads_to_a_planted_share(link, &target));
        way = target.join(below);
        if is_planted {
            break;
        }
        way = without_substituted_drives(way);
    }
    Followed {
        links,
        passed,
        end: way,
        hidden,
    }
}

#[cfg(windows)]
fn folders_left_before_a_link_in(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
fn folders_left_before_a_link_in(path: &Path) -> Vec<PathBuf> {
    let mut left = Vec::new();
    let mut at = PathBuf::new();
    for component in path.components() {
        if component == std::path::Component::ParentDir {
            left.push(at.clone());
            at.pop();
            continue;
        }
        at.push(component);
        if at.is_symlink() {
            break;
        }
    }
    left
}

#[cfg(not(windows))]
pub(crate) fn without_substituted_drives(path: PathBuf) -> PathBuf {
    path
}

#[cfg(not(windows))]
pub(crate) fn is_on_a_network_drive(_: &Path) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn is_on_a_network_drive(path: &Path) -> bool {
    let path = without_substituted_drives(path.to_path_buf());
    let starts_on_a_share =
        path.to_string_lossy().starts_with(r"\\") && drive_letter_of(&path).is_none();
    starts_on_a_share
        || device_behind_the_drive_of(&path).is_some_and(|device| {
            NETWORK_DEVICES
                .iter()
                .any(|network| device.starts_with(network))
        })
}

#[cfg(windows)]
pub(crate) fn without_substituted_drives(mut path: PathBuf) -> PathBuf {
    for _ in 0..MOST_LINKS {
        match behind_its_substituted_drive(&path) {
            Some(behind) => path = behind,
            None => break,
        }
    }
    path
}

#[cfg(windows)]
fn behind_its_substituted_drive(path: &Path) -> Option<PathBuf> {
    let target = device_behind_the_drive_of(path)?;
    let folder = target.strip_prefix(r"\??\")?;
    let folder = match folder.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}\"),
        None => format!(r"{folder}\"),
    };
    let mut components = path.components();
    components.next();
    let below = components.as_path();
    Some(PathBuf::from(folder).join(below.strip_prefix(r"\").unwrap_or(below)))
}

#[cfg(windows)]
fn drive_letter_of(path: &Path) -> Option<u8> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(windows)]
fn device_behind_the_drive_of(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

    const LONGEST_TARGET: u32 = 32 * 1024;
    let drive = [drive_letter_of(path)?.into(), b':'.into(), 0];
    let mut target = vec![0_u16; LONGEST_TARGET as usize];
    let length = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), LONGEST_TARGET) };
    let target = target[..length as usize].split(|unit| *unit == 0).next()?;
    String::from_utf16(target).ok()
}

#[cfg(windows)]
pub(crate) fn a_link_leads_to(path: &Path) -> Result<bool, Hidden> {
    let mut is_a_link = false;
    walk(path, |_, _| {
        is_a_link = true;
        ControlFlow::Break(())
    })?;
    Ok(is_a_link)
}

pub(crate) fn first_readable_link_in(
    path: &Path,
) -> Result<Option<(PathBuf, PathBuf, PathBuf)>, Hidden> {
    let mut first = None;
    let mut unreadable = None;
    walk(path, |link, below| match std::fs::read_link(link) {
        Ok(target) => {
            first = Some((link.to_path_buf(), target, below.to_path_buf()));
            ControlFlow::Break(())
        }
        Err(error) if is_absent(&error) => ControlFlow::Continue(()),
        Err(error) => {
            unreadable = Hidden::new(link, &error).if_a_pane_could_hide_it();
            if unreadable.is_some() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    })?;
    unreadable.map_or(Ok(first), Err)
}

fn walk(
    path: &Path,
    mut at_a_link: impl FnMut(&Path, &Path) -> ControlFlow<()>,
) -> Result<(), Hidden> {
    let mut components = path.components();
    let mut at = PathBuf::new();
    while let Some(component) = components.next() {
        if component == std::path::Component::ParentDir {
            at.pop();
            continue;
        }
        at.push(component);
        if matches!(component, std::path::Component::Prefix(_)) {
            continue;
        }
        match at.symlink_metadata() {
            Ok(found) if found.file_type().is_symlink() => {
                if at_a_link(&at, components.as_path()).is_break() {
                    return Ok(());
                }
            }
            Err(error) if !is_absent(&error) => {
                if let Some(hidden) = Hidden::new(&at, &error).if_a_pane_could_hide_it() {
                    return Err(hidden);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn claim_to_write_in(located: &Located) -> Result<FolderClaim, String> {
    let home = state_home().ok_or("the Paneflow home cannot be found")?;
    let folders: Vec<PathBuf> = git_directories_of(located).collect();
    let claim = claim_folders_placed_by(place_of, &home, Claimant::GitAction, &folders, PATIENCE)
        .map_err(not_claimed)?;
    refuse_links_in_the_directories_of(located)?;
    Ok(claim)
}

fn git_directories_of(located: &Located) -> impl Iterator<Item = PathBuf> {
    let apart = located.git_dir != located.common_dir;
    std::iter::once(located.common_dir.clone()).chain(apart.then(|| located.git_dir.clone()))
}

fn not_claimed(error: ClaimError) -> String {
    match error {
        ClaimError::Held(folder) => format!(
            "a sandboxed pane is open in {}, and it could make Git change files elsewhere. Close that pane, then try again",
            shown(&folder)
        ),
        ClaimError::LeftBehind(left) => format!("{SANDBOX_REACHES_IT}, and {left}"),
        ClaimError::Io(error) => format!(
            "{SANDBOX_REACHES_IT}, and Paneflow cannot tell whether one is open there: {error}"
        ),
    }
}

fn reached_by_a_pane(new_worktree: &Path, why: &str) -> String {
    format!(
        "{why}, so a pane could change the new worktree at {} while Git writes it. Choose another worktrees folder, or close that pane, then try again",
        shown(new_worktree)
    )
}

pub(crate) fn shown(path: &Path) -> String {
    crate::repo::strip_verbatim_prefix(path.to_path_buf())
        .display()
        .to_string()
}

pub(crate) fn readable(name: &str) -> String {
    name.replace(char::is_control, "\u{fffd}")
}

fn leads_out(link: &Path, folder: &Path) -> String {
    format!(
        "{SANDBOX_REACHES_IT}, and {} leads out of {}: Git would write or delete files there. Remove that link, then try again",
        shown(link),
        shown(folder)
    )
}

pub(crate) fn unreadable(path: &Path, error: &std::io::Error) -> String {
    format!(
        "{SANDBOX_REACHES_IT}, and Paneflow cannot check {} for links: {error}",
        shown(path)
    )
}

pub(crate) fn real_path_to(path: &Path) -> PathBuf {
    let _refused = refused_unless_on_a_share(path);
    path.ancestors()
        .find_map(|existing| {
            let real = std::fs::canonicalize(existing).ok()?;
            let missing = path.strip_prefix(existing).ok()?;
            Some(if missing.as_os_str().is_empty() {
                real
            } else {
                real.join(missing)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

pub(crate) fn is_a_plain_name(name: &str) -> bool {
    name.split('/').all(is_a_plain_component)
}

#[cfg(not(windows))]
fn is_a_plain_component(component: &str) -> bool {
    !matches!(component, "" | "." | "..")
}

#[cfg(windows)]
fn is_a_plain_component(component: &str) -> bool {
    !component.is_empty()
        && !component.ends_with(['.', ' '])
        && !component.contains(|c: char| {
            c.is_ascii_control() || r#"<>:"|?*\"#.contains(c) || c == '\u{fffd}'
        })
}

fn refuse_links_in_the_directories_of(located: &Located) -> Result<(), String> {
    for dir in git_directories_of(located) {
        for path in links_and_folders_in(&dir)? {
            if !ONLY_READ_BY_GIT.iter().any(|name| path.ends_with(name)) {
                refuse_any_link_in(&path)?;
            }
        }
    }
    Ok(())
}

fn refuse_any_link_in(path: &Path) -> Result<(), String> {
    if is_a_link(path)? {
        return Err(format!(
            "{SANDBOX_REACHES_IT}, and {} is a link that Git would write through. Remove that link, then try again",
            shown(path)
        ));
    }
    for inside in links_and_folders_in(path)? {
        refuse_any_link_in(&inside)?;
    }
    Ok(())
}

pub(crate) fn links_and_folders_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = || -> std::io::Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() || kind.is_symlink() {
                found.push(entry.path());
            }
        }
        Ok(found)
    };
    match listed() {
        Err(error) if is_not_a_folder(&error) => Ok(Vec::new()),
        Err(error) => Err(unreadable(dir, &error)),
        Ok(found) => Ok(found),
    }
}

fn is_not_a_folder(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn is_a_link(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(metadata.file_type().is_symlink()),
        Err(error) if is_not_a_folder(&error) => Ok(false),
        Err(error) => Err(unreadable(path, &error)),
    }
}

#[cfg(windows)]
pub(crate) mod tracked {
    use std::collections::BTreeSet;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK;

    use paneflow_home::is_spelled_inside;

    use super::{
        SANDBOX_REACHES_IT, is_a_link, is_a_plain_name, is_not_a_folder, leads_out,
        links_and_folders_in, shown, unreadable,
    };

    const SHORT_NAME_MARK: char = '~';

    pub(super) fn refuse_what_leads_elsewhere(root: &Path, files: &[String]) -> Result<(), String> {
        if let Some(name) = files.iter().find(|name| !is_a_plain_name(name)) {
            return Err(format!(
                "{SANDBOX_REACHES_IT}, and Windows would not keep the name of its file {name:?}"
            ));
        }
        let folders: BTreeSet<&Path> = files
            .iter()
            .flat_map(|file| Path::new(file).ancestors().skip(1))
            .collect();
        for folder in &folders {
            refuse_unless_it_is_where_it_says(root, &root.join(folder))?;
        }
        let names: BTreeSet<String> = files.iter().map(|file| folded(file)).collect();
        for folder in folders {
            for path in links_and_folders_in(&root.join(folder))? {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let file = folder.join(name.as_ref()).display().to_string();
                if names.contains(&folded(&file)) {
                    refuse_any_inside(root, &path)?;
                }
            }
        }
        for file in files
            .iter()
            .filter(|file| file.contains(SHORT_NAME_MARK) || !file.is_ascii())
        {
            refuse_any_inside(root, &root.join(file))?;
        }
        Ok(())
    }

    fn refuse_unless_it_is_where_it_says(root: &Path, folder: &Path) -> Result<(), String> {
        match std::fs::canonicalize(folder) {
            Ok(real) if is_spelled_inside(folder, &real) && is_spelled_inside(&real, folder) => {
                Ok(())
            }
            Ok(real) if is_spelled_inside(root, &real) => Err(format!(
                "{SANDBOX_REACHES_IT}, and {} leads to {}: Git would write or delete files there. Remove that link, then try again",
                shown(folder),
                shown(&real)
            )),
            Ok(_) => Err(leads_out(folder, root)),
            Err(error) if is_not_a_folder(&error) && !is_a_link(folder)? => Ok(()),
            Err(error) => Err(unreadable(folder, &error)),
        }
    }

    fn folded(name: &str) -> String {
        name.replace('\\', "/").to_uppercase().to_lowercase()
    }

    fn refuse_any_inside(root: &Path, path: &Path) -> Result<(), String> {
        if !is_a_link(path)? {
            for inside in links_and_folders_in(path)? {
                refuse_any_inside(root, &inside)?;
            }
        } else if is_a_junction(path).map_err(|error| unreadable(path, &error))? {
            return Err(leads_out(path, root));
        }
        Ok(())
    }

    pub(crate) fn is_a_junction(path: &Path) -> std::io::Result<bool> {
        Ok(reparse_tag(path)? != IO_REPARSE_TAG_SYMLINK)
    }

    fn reparse_tag(path: &Path) -> std::io::Result<u32> {
        let link = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let mut info = FILE_ATTRIBUTE_TAG_INFO {
            FileAttributes: 0,
            ReparseTag: 0,
        };
        let read = unsafe {
            GetFileInformationByHandleEx(
                link.as_raw_handle(),
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                u32::try_from(size_of::<FILE_ATTRIBUTE_TAG_INFO>()).unwrap_or_default(),
            )
        };
        if read == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(info.ReparseTag)
    }
}
