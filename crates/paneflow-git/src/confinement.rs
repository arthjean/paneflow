use std::fmt;
use std::fs::Metadata;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use paneflow_home::StagedWrite;

use crate::hardening::listed_folders;
use crate::work_tree::{Way, shown};

#[cfg(unix)]
use unix::{Folder, Temporary};
#[cfg(windows)]
use windows::{Folder, Temporary};

#[derive(Debug)]
pub enum Refusal {
    LeadsOut(String),
    Io(io::Error),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeadsOut(reason) => formatter.write_str(reason),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

enum Stage {
    ByPath(StagedWrite),
    InItsFolder(Temporary),
}

pub struct Staged(Stage);

impl Staged {
    pub fn metadata(&self) -> io::Result<Metadata> {
        match &self.0 {
            Stage::ByPath(staged) => staged.metadata(),
            Stage::InItsFolder(temporary) => temporary.metadata(),
        }
    }

    pub fn commit(&mut self) -> io::Result<()> {
        match &mut self.0 {
            Stage::ByPath(staged) => staged.commit(),
            Stage::InItsFolder(temporary) => temporary.replace(),
        }
    }
}

pub fn refuse_a_way_out(path: &Path) -> Result<(), String> {
    real_path_in_a_restricted_folder(path).map(drop)
}

pub fn stage_write(path: &Path, contents: &[u8]) -> Result<Staged, Refusal> {
    let Some(real) = real_path_in_a_restricted_folder(path).map_err(Refusal::LeadsOut)? else {
        let staged = paneflow_home::stage_write(path, contents)?;
        return Ok(Staged(Stage::ByPath(staged)));
    };
    let (Some(folder), Some(name)) = (real.parent(), real.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    };
    let is_a_link = path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    if is_a_link && real.symlink_metadata().is_err() {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFolderIsOpened);
    let folder = opened_where_it_says(folder)?;
    #[cfg(test)]
    crate::hardening::act_as_a_live_pane(crate::hardening::Moment::BeforeTheFileIsWritten);
    let existing = folder.metadata_of(name)?;
    if let Some(existing) = &existing {
        if !existing.is_file() {
            return Err(paneflow_home::not_regular_file(&real).into());
        }
        if cfg!(windows) && existing.permissions().readonly() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
    }
    let temporary = folder.temporary_for(name)?;
    paneflow_home::fill_temporary(temporary.file(), contents, existing.as_ref())?;
    temporary
        .file()
        .set_modified(std::time::SystemTime::now())?;
    Ok(Staged(Stage::InItsFolder(temporary)))
}

fn opened_where_it_says(folder: &Path) -> Result<Folder, Refusal> {
    Folder::opened_where_it_says(folder)?.ok_or_else(|| {
        Refusal::LeadsOut(format!(
            "A sandboxed pane can write in {}, and that folder changed while Paneflow checked it. Try again.",
            shown(folder)
        ))
    })
}

fn read_file(path: &Path) -> Result<Vec<u8>, Refusal> {
    let Some(real) = real_path_in_a_restricted_folder(path).map_err(Refusal::LeadsOut)? else {
        return Ok(std::fs::read(path)?);
    };
    let (Some(folder), Some(name)) = (real.parent(), real.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    };
    let mut file = opened_where_it_says(folder)?.file_to_read(name)?;
    if !file.metadata()?.is_file() {
        return Err(paneflow_home::not_regular_file(&real).into());
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    Ok(contents)
}

pub fn write_file(path: &Path, contents: &[u8]) -> Result<(), Refusal> {
    refuse_a_way_out(path).map_err(Refusal::LeadsOut)?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(stage_write(path, contents)?.commit()?)
}

pub fn copy_file(from: &Path, to: &Path) -> Result<(), Refusal> {
    if real_path_in_a_restricted_folder(to)
        .map_err(Refusal::LeadsOut)?
        .is_some()
    {
        return write_file(to, &read_file(from)?);
    }
    std::fs::copy(from, to)?;
    Ok(())
}

pub fn delete_canceled_clone(destination: &Path) -> Result<(), String> {
    let deleted = match real_path_in_a_restricted_folder(destination)? {
        Some(real) => crate::deletion::delete_folder(&real, None),
        None => std::fs::remove_dir_all(destination),
    };
    match deleted {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn real_path_in_a_restricted_folder(path: &Path) -> Result<Option<PathBuf>, String> {
    let folders = listed_folders();
    if folders.as_ref().is_ok_and(Vec::is_empty) {
        return Ok(None);
    }
    let way = Way::to(path);
    let folders = match folders {
        Ok(folders) => folders,
        Err(error) => {
            return match way.links.first() {
                Some(link) => Err(format!(
                    "{error}. Until then, Paneflow does not follow the link {}.",
                    shown(link)
                )),
                None => Ok(Some(way.real)),
            };
        }
    };
    if let Some((link, folder)) = way.leaves(&folders) {
        return Err(format!(
            "A sandboxed pane can write in {}, and {} leads out of it, to {}. Paneflow does not follow that link. Remove it, or trust the folder in Settings, Worktrees, then try again.",
            shown(folder),
            shown(link),
            shown(&way.real)
        ));
    }
    Ok(way.crosses(&folders).then_some(way.real))
}

#[cfg(not(windows))]
pub(crate) fn links_that_lead_out(
    _checkout: &Path,
    _git_dir: &Path,
) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[cfg(windows)]
pub(crate) use junctions::links_that_lead_out;

#[cfg(windows)]
mod junctions {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::hardening::ignored_among;
    use crate::work_tree::{links_and_folders_in, shown, tracked::is_a_junction, unreadable};

    const PATIENCE: Duration = Duration::from_secs(120);

    struct Junction {
        at: PathBuf,
        leads_back_to: Vec<PathBuf>,
    }

    pub(crate) fn links_that_lead_out(
        checkout: &Path,
        git_dir: &Path,
    ) -> Result<Vec<String>, String> {
        let real =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| unreadable(path, &error));
        let root = real(checkout)?;
        let deadline = Instant::now() + PATIENCE;
        let mut ways_out = Vec::new();
        let mut found = junctions_below(checkout, &[], deadline)?;
        while !found.is_empty() {
            let names = found
                .iter()
                .map(|junction| name_in(checkout, &junction.at))
                .collect::<Result<Vec<String>, String>>()?;
            let ignored = ignored_among(checkout, git_dir, &names)?;
            let mut deeper = Vec::new();
            for (junction, name) in found.into_iter().zip(names) {
                if ignored.contains(&name) {
                    continue;
                }
                let target = std::fs::canonicalize(&junction.at).ok();
                let parent = real(junction.at.parent().unwrap_or(checkout))?;
                let mut passed = junction.leads_back_to;
                passed.push(parent);
                let followed = target.filter(|target| {
                    paneflow_home::folder_holds(&root, target)
                        && !passed
                            .iter()
                            .any(|folder| paneflow_home::folder_holds(target, folder))
                });
                if followed.is_some() {
                    deeper.extend(junctions_below(&junction.at, &passed, deadline)?);
                } else {
                    ways_out.push(name);
                }
            }
            found = deeper;
        }
        ways_out.sort();
        Ok(ways_out)
    }

    fn junctions_below(
        folder: &Path,
        passed: &[PathBuf],
        deadline: Instant,
    ) -> Result<Vec<Junction>, String> {
        let mut found = Vec::new();
        let mut left = vec![folder.to_path_buf()];
        while let Some(folder) = left.pop() {
            if Instant::now() >= deadline {
                return Err(format!(
                    "{} holds too many folders to check for links",
                    shown(&folder)
                ));
            }
            for at in links_and_folders_in(&folder)? {
                let is_a_link = at
                    .symlink_metadata()
                    .map_err(|error| unreadable(&at, &error))?
                    .file_type()
                    .is_symlink();
                if !is_a_link {
                    left.push(at);
                } else if is_a_junction(&at).map_err(|error| unreadable(&at, &error))? {
                    found.push(Junction {
                        at,
                        leads_back_to: passed.to_vec(),
                    });
                }
            }
        }
        Ok(found)
    }

    fn name_in(checkout: &Path, path: &Path) -> Result<String, String> {
        path.strip_prefix(checkout)
            .ok()
            .and_then(Path::to_str)
            .map(|name| name.replace('\\', "/"))
            .ok_or_else(|| format!("Git cannot name the link {}", shown(path)))
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, Metadata};
    use std::io;
    use std::path::Path;

    use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_OPEN};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        SYNCHRONIZE,
    };

    use crate::deletion::handles::{self, Opened};

    pub(super) struct Folder(Opened);

    pub(super) struct Temporary {
        folder: Folder,
        opened: Opened,
        name: OsString,
        in_place: bool,
    }

    impl Folder {
        pub(super) fn opened_where_it_says(folder: &Path) -> io::Result<Option<Self>> {
            let access = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
            Ok(handles::opened_where_it_says(folder, access)?.map(Self))
        }

        pub(super) fn file_to_read(&self, name: &OsStr) -> io::Result<File> {
            Ok(handles::open_in(&self.0, name, FILE_GENERIC_READ, FILE_OPEN)?.handle)
        }

        pub(super) fn metadata_of(&self, name: &OsStr) -> io::Result<Option<Metadata>> {
            let access = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
            match handles::open_in(&self.0, name, access, FILE_OPEN) {
                Ok(opened) => opened.handle.metadata().map(Some),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub(super) fn temporary_for(self, name: &OsStr) -> io::Result<Temporary> {
            let access = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE;
            loop {
                let temporary = OsString::from(paneflow_home::temporary_name_for(name));
                match handles::open_in(&self.0, &temporary, access, FILE_CREATE) {
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    opened => {
                        return Ok(Temporary {
                            opened: opened?,
                            folder: self,
                            name: name.to_os_string(),
                            in_place: false,
                        });
                    }
                }
            }
        }
    }

    impl Temporary {
        pub(super) fn file(&self) -> &File {
            &self.opened.handle
        }

        pub(super) fn metadata(&self) -> io::Result<Metadata> {
            self.file().metadata()
        }

        pub(super) fn replace(&mut self) -> io::Result<()> {
            if !self.in_place {
                handles::rename_in(&self.folder.0, &self.opened, &self.name)?;
                self.in_place = true;
            }
            Ok(())
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            if !self.in_place {
                let _ = handles::delete(&self.opened);
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::ffi::{CString, OsStr};
    use std::fs::{File, Metadata, OpenOptions};
    use std::io;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};

    #[cfg(target_os = "macos")]
    const ONLY_ITS_PLACE: libc::c_int = 0;

    #[cfg(not(target_os = "macos"))]
    const ONLY_ITS_PLACE: libc::c_int = libc::O_PATH;

    pub(super) struct Folder(File);

    pub(super) struct Temporary {
        folder: Folder,
        file: File,
        temporary: CString,
        name: CString,
        in_place: bool,
    }

    impl Folder {
        pub(super) fn opened_where_it_says(folder: &Path) -> io::Result<Option<Self>> {
            let opened = OpenOptions::new()
                .read(true)
                .custom_flags(ONLY_ITS_PLACE | libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(folder);
            let is_a_link_now = opened.as_ref().is_err_and(|error| {
                matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
            });
            if is_a_link_now {
                return Ok(None);
            }
            let opened = opened?;
            Ok((location_of(&opened)? == folder).then_some(Self(opened)))
        }

        pub(super) fn file_to_read(&self, name: &OsStr) -> io::Result<File> {
            self.open(&c_name(name)?, libc::O_RDONLY | libc::O_NONBLOCK)
        }

        pub(super) fn metadata_of(&self, name: &OsStr) -> io::Result<Option<Metadata>> {
            match self.file_to_read(name) {
                Ok(file) => file.metadata().map(Some),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub(super) fn temporary_for(self, name: &OsStr) -> io::Result<Temporary> {
            loop {
                let temporary = c_name(OsStr::new(&paneflow_home::temporary_name_for(name)))?;
                let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
                match self.open(&temporary, flags) {
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    file => {
                        return Ok(Temporary {
                            file: file?,
                            folder: self,
                            temporary,
                            name: c_name(name)?,
                            in_place: false,
                        });
                    }
                }
            }
        }

        fn open(&self, name: &CString, flags: libc::c_int) -> io::Result<File> {
            const OWNER_ONLY: libc::c_uint = 0o600;
            let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            let opened =
                unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, OWNER_ONLY) };
            if opened < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(unsafe { File::from_raw_fd(opened) })
        }
    }

    impl Temporary {
        pub(super) fn file(&self) -> &File {
            &self.file
        }

        pub(super) fn metadata(&self) -> io::Result<Metadata> {
            self.file.metadata()
        }

        pub(super) fn replace(&mut self) -> io::Result<()> {
            if self.in_place {
                return Ok(());
            }
            let folder = self.folder.0.as_raw_fd();
            let (from, to) = (self.temporary.as_ptr(), self.name.as_ptr());
            if unsafe { libc::renameat(folder, from, folder, to) } != 0 {
                return Err(io::Error::last_os_error());
            }
            self.in_place = true;
            Ok(())
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            if !self.in_place {
                let folder = self.folder.0.as_raw_fd();
                unsafe { libc::unlinkat(folder, self.temporary.as_ptr(), 0) };
            }
        }
    }

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidFilename.into())
    }

    #[cfg(not(target_os = "macos"))]
    fn location_of(folder: &File) -> io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd()))
    }

    #[cfg(target_os = "macos")]
    fn location_of(folder: &File) -> io::Result<PathBuf> {
        let mut path = vec![0_u8; libc::PATH_MAX as usize];
        let read = unsafe { libc::fcntl(folder.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) };
        if read < 0 {
            return Err(io::Error::last_os_error());
        }
        let length = path
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(path.len());
        Ok(OsStr::from_bytes(&path[..length]).into())
    }
}

#[cfg(test)]
#[path = "confinement_tests.rs"]
mod tests;
