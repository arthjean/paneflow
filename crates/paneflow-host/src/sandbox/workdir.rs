use std::path::{Component, Path, PathBuf};

use super::SandboxPlan;

const WHAT_TO_DO: &str = "Open the pane in a project folder instead";

struct Place {
    path: PathBuf,
    name: &'static str,
    refused_whole: bool,
    refused_inside: bool,
    worktrees_inside: Option<PathBuf>,
}

const NAMES_OF_A_WORKTREE: usize = 2;

pub(super) fn worktree_holding(home: &Path, folder: &Path) -> Option<PathBuf> {
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let worktrees = paneflow_home::worktrees_dir_in(&home);
    let below = folder.strip_prefix(&worktrees).ok()?;
    let names: PathBuf = below.components().take(NAMES_OF_A_WORKTREE).collect();
    (names.components().count() == NAMES_OF_A_WORKTREE).then(|| worktrees.join(names))
}

impl Place {
    #[cfg(windows)]
    fn whole(path: PathBuf, name: &'static str) -> Self {
        Self {
            path,
            name,
            refused_whole: true,
            refused_inside: false,
            worktrees_inside: None,
        }
    }

    #[cfg(windows)]
    fn with_everything_inside(path: PathBuf, name: &'static str) -> Self {
        Self {
            refused_inside: true,
            ..Self::whole(path, name)
        }
    }

    fn state_home(home: &Path) -> Self {
        Self {
            path: home.to_path_buf(),
            name: "Paneflow's own folder",
            refused_whole: cfg!(windows),
            refused_inside: true,
            worktrees_inside: Some(paneflow_home::worktrees_dir_in(home)),
        }
    }

    fn refusal(&self, folder: &Spelling) -> Option<String> {
        let place = Spelling::resolved(&self.path);
        if folder == &place {
            return self.refused_whole.then(|| format!("it is {}", self.name));
        }
        if place.is_below(folder) {
            return self
                .refused_whole
                .then(|| format!("it holds {} ({})", self.name, self.path.display()));
        }
        if !self.refused_inside || !folder.is_below(&place) {
            return None;
        }
        let in_a_worktree = self.worktrees_inside.as_deref().is_some_and(|worktrees| {
            let worktrees = Spelling::resolved(worktrees);
            folder.is_below(&worktrees) && folder.0.len() >= worktrees.0.len() + NAMES_OF_A_WORKTREE
        });
        (!in_a_worktree).then(|| format!("it is inside {} ({})", self.name, self.path.display()))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Spelling(Vec<String>);

impl Spelling {
    fn resolved(path: &Path) -> Self {
        Self::of(&std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
    }

    fn of(resolved: &Path) -> Self {
        Self(
            resolved
                .components()
                .map(|component| {
                    let text = match component {
                        #[cfg(windows)]
                        Component::Prefix(prefix) => return volume_name(prefix),
                        Component::RootDir => return String::from("/"),
                        other => other.as_os_str().to_string_lossy(),
                    };
                    if cfg!(any(windows, target_os = "macos")) {
                        text.to_lowercase()
                    } else {
                        text.into_owned()
                    }
                })
                .collect(),
        )
    }

    fn is_below(&self, other: &Self) -> bool {
        self.0.len() > other.0.len() && self.0.starts_with(&other.0)
    }
}

#[cfg(windows)]
fn volume_name(prefix: std::path::PrefixComponent<'_>) -> String {
    use std::path::Prefix;
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            char::from(letter.to_ascii_lowercase()).to_string()
        }
        _ => prefix.as_os_str().to_string_lossy().to_lowercase(),
    }
}

fn refusal(resolved: &Path, places: &[Place]) -> Option<String> {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        match resolved.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) => {
                    return Some("it is on a network share".into());
                }
                _ => return Some("it is not on a local drive".into()),
            },
            _ => return Some("it is not on a local drive".into()),
        }
        if resolved.parent().is_none() {
            return Some("it is a whole drive".into());
        }
    }
    let folder = Spelling::of(resolved);
    places.iter().find_map(|place| place.refusal(&folder))
}

pub(super) fn without_verbatim_prefix(resolved: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = resolved.components().next()
            && let Prefix::VerbatimDisk(letter) = prefix.kind()
        {
            let mut plain = PathBuf::from(format!("{}:\\", char::from(letter)));
            plain.extend(resolved.components().skip(2));
            return plain;
        }
    }
    resolved.to_path_buf()
}

fn is_in(resolved: &Path, folder: &Path) -> bool {
    if resolved.starts_with(folder) {
        return true;
    }
    let (inside, kept) = (Spelling::of(resolved), Spelling::of(folder));
    (inside == kept || inside.is_below(&kept))
        && std::fs::canonicalize(folder)
            .is_ok_and(|now| resolved.starts_with(without_verbatim_prefix(&now)))
}

fn leaves_its_folder(asked: &Path, resolved: &Path, stays_in: &[PathBuf]) -> Option<String> {
    const OPEN_IT_YOURSELF: &str = "open a new pane yourself in the Paneflow window";
    let resolved = without_verbatim_prefix(resolved);
    let folder = stays_in
        .iter()
        .find(|folder| folder.as_os_str().is_empty() || !is_in(&resolved, folder))?;
    Some(if folder.as_os_str().is_empty() {
        format!(
            "a sandboxed pane cannot open in {}: Paneflow does not know the folder of the pane that asked for it. To work there, {OPEN_IT_YOURSELF}",
            asked.display()
        )
    } else {
        format!(
            "a sandboxed pane cannot open in {}: it leads to {}, outside {}, the folder this pane has to stay in. Choose that folder or one inside it. To work elsewhere, {OPEN_IT_YOURSELF}",
            asked.display(),
            resolved.display(),
            folder.display()
        )
    })
}

pub(super) fn admit(plan: &SandboxPlan) -> Result<Workdir, String> {
    let workdir = resolve(plan)?;
    match leaves_its_folder(&plan.cwd, workdir.path(), &plan.stays_in) {
        Some(why) => Err(why),
        None => Ok(workdir),
    }
}

fn refused(asked: &Path, why: &str) -> String {
    let consequence = if cfg!(windows) {
        "everything in the folder of a sandboxed pane is open to its programs"
    } else {
        "a sandbox keeps Paneflow's files out of reach"
    };
    format!(
        "a sandboxed pane cannot open in {}: {why}, and {consequence}. {WHAT_TO_DO}",
        asked.display()
    )
}

fn unopened(asked: &Path, error: &std::io::Error) -> String {
    format!(
        "a sandboxed pane cannot open in {}: it cannot be opened ({error}). {WHAT_TO_DO}, or bring this folder back",
        asked.display()
    )
}

#[cfg(windows)]
use pinned::resolve;
#[cfg(windows)]
pub(super) use pinned::{Workdir, find_again, reopen, volume_of};

#[cfg(unix)]
pub(super) struct Workdir(PathBuf);

#[cfg(unix)]
impl Workdir {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(unix)]
fn resolve(plan: &SandboxPlan) -> Result<Workdir, String> {
    let resolved = std::fs::canonicalize(&plan.cwd).map_err(|error| unopened(&plan.cwd, &error))?;
    match refusal(&resolved, &[Place::state_home(&plan.home)]) {
        Some(why) => Err(refused(&plan.cwd, &why)),
        None => Ok(Workdir(resolved)),
    }
}

#[cfg(windows)]
mod pinned {
    use std::fs::{File, OpenOptions};
    use std::io::{Error, Result as IoResult};
    use std::os::windows::ffi::OsStringExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFinalPathNameByHandleW,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_Profile, FOLDERID_ProgramData,
        FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_RoamingAppData, FOLDERID_Windows,
        SHGetKnownFolderPath,
    };
    use windows_sys::core::GUID;

    use super::super::objects::{FileId, Volume, identity_of, is_gone, open_folder};
    use super::{Place, SandboxPlan, refusal, refused, unopened};

    pub(in crate::sandbox) struct Workdir {
        path: PathBuf,
        identity: Vec<u8>,
        sid: String,
        _kept_from_moving: File,
    }

    impl Workdir {
        pub(in crate::sandbox) fn path(&self) -> &Path {
            &self.path
        }

        pub(in crate::sandbox) fn identity(&self) -> &[u8] {
            &self.identity
        }

        pub(in crate::sandbox) fn sid(&self) -> &str {
            &self.sid
        }
    }

    pub(super) fn resolve(plan: &SandboxPlan) -> Result<Workdir, String> {
        admit_outside(&plan.cwd, &places(&plan.home)?)
    }

    pub(super) fn admit_outside(asked: &Path, places: &[Place]) -> Result<Workdir, String> {
        let folder =
            open_without_letting_it_move(asked).map_err(|error| unopened(asked, &error))?;
        let path = final_path(&folder).map_err(|error| unopened(asked, &error))?;
        if let Some(why) = refusal(&path, places) {
            return Err(refused(asked, &why));
        }
        let identity = file_identity(&folder)
            .unwrap_or_else(|_| path.as_os_str().as_encoded_bytes().to_ascii_lowercase());
        Ok(Workdir {
            sid: paneflow_home::folder_sandbox_sid(&identity),
            identity,
            path,
            _kept_from_moving: folder,
        })
    }

    pub(in crate::sandbox) fn reopen(folder: &Path) -> Result<Workdir, String> {
        admit_outside(folder, &[])
    }

    fn ids_of(identity: &[u8]) -> Option<(u64, FileId)> {
        let (volume, id) = identity.split_at_checked(std::mem::size_of::<u64>())?;
        Some((
            u64::from_le_bytes(volume.try_into().ok()?),
            FileId::from_le_bytes(id.try_into().ok()?),
        ))
    }

    pub(in crate::sandbox) fn volume_of(folder: &Path, identity: &[u8]) -> Option<Volume> {
        let (volume, _) = ids_of(identity)?;
        folder.ancestors().find_map(|folder| {
            let folder = open_folder(folder, FILE_READ_ATTRIBUTES).ok()?;
            let (found, _) = identity_of(&folder).ok()?;
            (found == volume).then_some(Volume(folder))
        })
    }

    pub(in crate::sandbox) fn find_again(
        volume: &Volume,
        identity: &[u8],
    ) -> IoResult<Option<Workdir>> {
        let Some((_, id)) = ids_of(identity) else {
            return Ok(None);
        };
        let found = match volume.open(id, FILE_READ_ATTRIBUTES) {
            Err(error) if is_gone(&error) => return Ok(None),
            found => found?,
        };
        let path = final_path(&found)?;
        drop(found);
        reopen(&path).map(Some).map_err(Error::other)
    }

    fn open_without_letting_it_move(folder: &Path) -> IoResult<File> {
        let opened = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(folder)?;
        if opened.metadata()?.is_dir() {
            Ok(opened)
        } else {
            Err(std::io::ErrorKind::NotADirectory.into())
        }
    }

    fn final_path(folder: &File) -> IoResult<PathBuf> {
        let mut text = vec![0_u16; 512];
        loop {
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    folder.as_raw_handle(),
                    text.as_mut_ptr(),
                    text.len() as u32,
                    0,
                )
            } as usize;
            if length == 0 {
                return Err(Error::last_os_error());
            }
            if length < text.len() {
                text.truncate(length);
                return Ok(std::ffi::OsString::from_wide(&text).into());
            }
            text.resize(length + 1, 0);
        }
    }

    fn file_identity(folder: &File) -> IoResult<Vec<u8>> {
        let (volume, id) = identity_of(folder)?;
        Ok([volume.to_le_bytes().as_slice(), &id.to_le_bytes()].concat())
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        let mut text: *mut u16 = std::ptr::null_mut();
        let found = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut text) };
        let path = (found == 0 && !text.is_null()).then(|| {
            let length = (0..)
                .take_while(|&offset| unsafe { *text.add(offset) } != 0)
                .count();
            std::ffi::OsString::from_wide(unsafe { std::slice::from_raw_parts(text, length) })
                .into()
        });
        unsafe { CoTaskMemFree(text.cast()) };
        path
    }

    fn named_home(variable: &str) -> Option<PathBuf> {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    fn places(state_home: &Path) -> Result<Vec<Place>, String> {
        let mut places: Vec<Place> = [
            known_folder(&FOLDERID_Profile),
            named_home("USERPROFILE"),
            named_home("HOME"),
        ]
        .into_iter()
        .flatten()
        .map(|home| Place::whole(home, "your home folder"))
        .collect();
        if places.is_empty() {
            return Err("a sandboxed pane cannot open: Windows does not say where your home folder is, so Paneflow cannot keep the sandbox out of it".into());
        }
        places.push(Place::state_home(state_home));
        places.push(Place::whole(
            std::env::temp_dir(),
            "the shared temporary folder",
        ));
        places.extend(
            [
                &FOLDERID_RoamingAppData,
                &FOLDERID_LocalAppData,
                &FOLDERID_LocalAppDataLow,
            ]
            .into_iter()
            .filter_map(known_folder)
            .map(|path| Place::whole(path, "the settings folder of your apps")),
        );
        places.extend(
            [
                &FOLDERID_Windows,
                &FOLDERID_ProgramFiles,
                &FOLDERID_ProgramFilesX86,
                &FOLDERID_ProgramData,
            ]
            .into_iter()
            .filter_map(known_folder)
            .map(|path| Place::with_everything_inside(path, "a Windows system folder")),
        );
        Ok(places)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paneflows_own_folder_is_refused_except_for_the_worktrees_in_it() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("state");
        let project = home.join("worktrees").join("app");
        let worktree = project.join("w");
        let scripts = home.join("lua");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&scripts).unwrap();
        let admitted = |cwd: &Path| admit(&SandboxPlan::new(&home, "s-1", cwd, [])).err();
        for refused in [scripts.clone(), home.join("worktrees"), project] {
            let reason = admitted(&refused).unwrap();
            assert!(
                reason.contains("it is inside Paneflow's own folder"),
                "{reason}"
            );
        }
        assert_eq!(admitted(&worktree), None);
        assert_eq!(admitted(root.path()).is_some(), cfg!(windows));
        assert_eq!(admitted(&home).is_some(), cfg!(windows));
        #[cfg(unix)]
        {
            let link = worktree.join("link");
            std::os::unix::fs::symlink(&scripts, &link).unwrap();
            assert!(admitted(&link).is_some());
        }
    }

    #[test]
    fn a_pane_kept_in_a_folder_opens_only_there_and_nowhere_when_the_folder_is_unknown() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("state");
        let folder = root.path().join("app");
        let inside = folder.join("src");
        let beside = root.path().join("app-two");
        for made in [&home, &inside, &beside] {
            std::fs::create_dir_all(made).unwrap();
        }
        let real = |folder: &Path| without_verbatim_prefix(&folder.canonicalize().unwrap());
        let reason = |cwd: &Path, stays_in: &[PathBuf]| {
            let plan = SandboxPlan {
                stays_in: stays_in.to_vec(),
                ..SandboxPlan::new(&home, "s-1", cwd, [])
            };
            admit(&plan).err()
        };
        let kept = real(&folder);
        assert_eq!(reason(&folder, std::slice::from_ref(&kept)), None);
        assert_eq!(reason(&inside, std::slice::from_ref(&kept)), None);
        let refused = reason(&beside, std::slice::from_ref(&kept)).unwrap();
        assert!(
            refused.contains("the folder this pane has to stay in"),
            "{refused}"
        );
        assert!(reason(&folder, &[kept, real(&inside)]).is_some());
        let unknown = reason(&folder, &[PathBuf::new()]).unwrap();
        assert!(unknown.contains("does not know the folder"), "{unknown}");
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_a_share_and_a_system_folder_are_refused_and_a_project_is_not() {
        let places = [
            Place::whole(r"C:\Users\someone".into(), "your home folder"),
            Place::with_everything_inside(r"C:\Windows".into(), "a Windows system folder"),
        ];
        let judged = |path: &str| refusal(Path::new(path), &places);
        for (path, why) in [
            (r"\\?\D:\", "it is a whole drive"),
            (r"\\?\UNC\nas\work\app", "it is on a network share"),
            (r"\\?\Volume{0}\app", "it is not on a local drive"),
            (r"\\?\C:\Users\someone", "it is your home folder"),
            (r"\\?\C:\USERS\Someone", "it is your home folder"),
            (r"\\?\C:\Users", "it holds your home folder"),
            (
                r"\\?\C:\Windows\Temp\x",
                "it is inside a Windows system folder",
            ),
        ] {
            let reason = judged(path).unwrap_or_else(|| panic!("{path} is refused"));
            assert!(reason.starts_with(why), "{path}: {reason}");
        }
        for project in [
            r"\\?\C:\Users\someone\app",
            r"\\?\C:\Users\someone-else",
            r"\\?\D:\app",
        ] {
            assert_eq!(judged(project), None, "{project}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_keeps_its_sid_when_it_moves_and_the_next_one_there_gets_another() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("app");
        let moved = root.path().join("moved");
        std::fs::create_dir(&first).unwrap();
        let sid = |folder: &Path| {
            pinned::admit_outside(folder, &[])
                .unwrap()
                .sid()
                .to_string()
        };
        let before = sid(&first);
        assert_eq!(sid(&first), before);
        std::fs::rename(&first, &moved).unwrap();
        std::fs::create_dir(&first).unwrap();
        assert_eq!(sid(&moved), before);
        assert_ne!(sid(&first), before);
    }

    #[cfg(windows)]
    #[test]
    fn an_admitted_folder_cannot_be_swapped_while_its_rights_are_written() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let folder = parent.join("app");
        std::fs::create_dir_all(&folder).unwrap();
        let admitted = pinned::admit_outside(&folder, &[]).unwrap();
        assert!(std::fs::rename(&folder, root.path().join("swapped")).is_err());
        assert!(std::fs::rename(&parent, root.path().join("swapped")).is_err());
        drop(admitted);
        std::fs::rename(&folder, root.path().join("swapped")).unwrap();
    }
}
