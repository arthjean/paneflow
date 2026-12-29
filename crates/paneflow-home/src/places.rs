use std::fmt;
use std::fs::File;
use std::io::{self};
use std::num::ParseIntError;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderIdentity {
    file: u128,
    created: Option<u128>,
}

impl FolderIdentity {
    pub fn of(path: &Path) -> io::Result<Self> {
        Self::of_opened(&open_what_is_at(path)?)
    }

    pub(crate) fn of_opened(folder: &File) -> io::Result<Self> {
        let created = folder.metadata()?.created().ok();
        Ok(Self {
            file: file_id_of(folder)?,
            created: created
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map(|since| since.as_nanos()),
        })
    }
}

impl fmt::Display for FolderIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:x}", self.file)?;
        match self.created {
            Some(created) => write!(f, "-{created:x}"),
            None => Ok(()),
        }
    }
}

impl FromStr for FolderIdentity {
    type Err = ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (file, created) = match text.split_once('-') {
            Some((file, created)) => (file, Some(created)),
            None => (text, None),
        };
        Ok(Self {
            file: u128::from_str_radix(file, 16)?,
            created: created
                .map(|created| u128::from_str_radix(created, 16))
                .transpose()?,
        })
    }
}

pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let stripped = path.to_str().and_then(|s| {
        s.strip_prefix(r"\\?\UNC\")
            .map(|rest| PathBuf::from(format!(r"\\{rest}")))
            .or_else(|| s.strip_prefix(r"\\?\").map(PathBuf::from))
    });
    stripped.unwrap_or(path)
}

#[cfg(windows)]
pub(crate) fn are_the_same_name(one: &Path, other: &Path) -> bool {
    comparable(one) == comparable(other)
}

#[cfg(windows)]
fn comparable(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', r"\").to_lowercase();
    match text.strip_prefix(r"\\?\unc\") {
        Some(share) => format!(r"\\{share}").into(),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).into(),
    }
}

#[cfg(unix)]
fn file_id_of(opened: &File) -> io::Result<u128> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(opened.metadata()?.ino().into())
}

#[cfg(unix)]
fn open_what_is_at(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

#[cfg(windows)]
fn open_what_is_at(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(windows)]
pub(crate) fn file_id_of(opened: &File) -> io::Result<u128> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut found: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let read = unsafe {
        GetFileInformationByHandleEx(
            opened.as_raw_handle(),
            FileIdInfo,
            (&raw mut found).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u128::from_le_bytes(found.FileId.Identifier))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_keeps_its_identity_when_it_changes_and_another_in_its_place_has_its_own() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let known = FolderIdentity::of(&folder).unwrap();
        std::fs::write(folder.join("file"), "").unwrap();
        assert_eq!(FolderIdentity::of(&folder).unwrap(), known);
        assert_eq!(known.to_string().parse(), Ok(known));

        let aside = root.path().join("aside");
        std::fs::rename(&folder, &aside).unwrap();
        assert_eq!(FolderIdentity::of(&aside).unwrap(), known);
        std::fs::create_dir(&folder).unwrap();
        assert_ne!(FolderIdentity::of(&folder).unwrap(), known);
        std::fs::remove_dir(&folder).unwrap();
        let target = strip_verbatim_prefix(aside.canonicalize().unwrap());
        crate::links::link_directory(&target, &folder).unwrap();
        assert_ne!(FolderIdentity::of(&folder).ok(), Some(known));
    }
}
