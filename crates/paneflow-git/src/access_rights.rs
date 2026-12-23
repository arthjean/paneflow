use std::io::Result;
use std::path::{Path, PathBuf};

#[cfg(windows)]
const EVERYTHING: &str = "D:(A;OICI;FA;;;WD)";

pub(crate) struct Hidden {
    link: PathBuf,
    folder: PathBuf,
}

impl Hidden {
    pub(crate) fn link(link: &Path) -> Self {
        let hidden = Self {
            folder: link.parent().unwrap().to_path_buf(),
            link: link.to_path_buf(),
        };
        let temporary = std::env::temp_dir().canonicalize().unwrap();
        assert!(hidden.folder.canonicalize().unwrap().starts_with(temporary));
        hidden.hide().unwrap();
        let error = link.symlink_metadata().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        hidden
    }

    fn hide(&self) -> Result<()> {
        hide(&self.link, &self.folder)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = show(&self.link, &self.folder);
    }
}

#[cfg(unix)]
pub(crate) fn hide(_link: &Path, folder: &Path) -> Result<()> {
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o000))
}

#[cfg(unix)]
pub(crate) fn show(_link: &Path, folder: &Path) -> Result<()> {
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o755))
}

#[cfg(windows)]
pub(crate) fn hide(link: &Path, folder: &Path) -> Result<()> {
    give(folder, "D:(D;;0x1;;;WD)(A;OICI;FA;;;WD)")?;
    give(link, "D:(D;;0x80;;;WD)(A;OICI;FA;;;WD)")
}

#[cfg(windows)]
pub(crate) fn show(link: &Path, folder: &Path) -> Result<()> {
    give(folder, EVERYTHING)?;
    give(link, EVERYTHING)
}

#[cfg(windows)]
pub(crate) struct Unreadable {
    link: std::fs::File,
}

#[cfg(windows)]
impl Unreadable {
    pub(crate) fn link(link: &Path) -> Self {
        let temporary = std::env::temp_dir().canonicalize().unwrap();
        let folder = link.parent().unwrap().canonicalize().unwrap();
        assert!(folder.starts_with(temporary));
        let unreadable = Self {
            link: opened(link).unwrap(),
        };
        give_to(&unreadable.link, "D:(D;;0x100080;;;WD)(A;OICI;FA;;;WD)").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        let error = std::fs::read_link(link).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        unreadable
    }
}

#[cfg(windows)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        let _ = give_to(&self.link, EVERYTHING);
    }
}

#[cfg(windows)]
pub(crate) fn give(path: &Path, rights: &str) -> Result<()> {
    give_to(&opened(path)?, rights)
}

#[cfg(windows)]
fn opened(path: &Path) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, WRITE_DAC,
    };

    std::fs::OpenOptions::new()
        .access_mode(WRITE_DAC)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(windows)]
fn give_to(opened: &std::fs::File, rights: &str) -> Result<()> {
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

    let rights: Vec<u16> = rights.encode_utf16().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    unsafe {
        let read = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        );
        if read == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let given = SetKernelObjectSecurity(
            opened.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor,
        );
        let error = std::io::Error::last_os_error();
        LocalFree(descriptor);
        if given == 0 { Err(error) } else { Ok(()) }
    }
}

#[cfg(windows)]
pub(crate) fn rights_of(path: &Path) -> Result<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt as _;

    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, GetFileSecurityW};

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut rights = vec![0_u8; 4096];
    let mut length = 0;
    let read = unsafe {
        GetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION,
            rights.as_mut_ptr().cast(),
            4096,
            &raw mut length,
        )
    };
    if read == 0 {
        return Err(std::io::Error::last_os_error());
    }
    rights.truncate(length as usize);
    Ok(rights)
}
