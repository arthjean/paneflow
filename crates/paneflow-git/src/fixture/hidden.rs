use std::io::Result;
use std::path::{Path, PathBuf};

#[cfg(windows)]
const EVERYTHING: &str = "D:(A;OICI;FA;;;WD)";

pub struct Hidden {
    #[cfg(windows)]
    place: PathBuf,
    folder: PathBuf,
}

impl Hidden {
    pub fn at(place: &Path) -> Self {
        let hidden = Self {
            folder: place.parent().unwrap().to_path_buf(),
            #[cfg(windows)]
            place: place.to_path_buf(),
        };
        let temporary = std::env::temp_dir().canonicalize().unwrap();
        assert!(hidden.folder.canonicalize().unwrap().starts_with(temporary));
        hidden.hide().unwrap();
        let error = place.symlink_metadata().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        hidden
    }

    #[cfg(unix)]
    fn hide(&self) -> Result<()> {
        std::fs::set_permissions(
            &self.folder,
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )
    }

    #[cfg(unix)]
    fn show(&self) -> Result<()> {
        std::fs::set_permissions(
            &self.folder,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
    }

    #[cfg(windows)]
    fn hide(&self) -> Result<()> {
        give(&self.folder, "D:(D;;0x1;;;WD)(A;OICI;FA;;;WD)")?;
        give(&self.place, "D:(D;;0x80;;;WD)(A;OICI;FA;;;WD)")
    }

    #[cfg(windows)]
    fn show(&self) -> Result<()> {
        give(&self.folder, EVERYTHING)?;
        give(&self.place, EVERYTHING)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = self.show();
    }
}

#[cfg(windows)]
fn give(path: &Path, rights: &str) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, WRITE_DAC,
    };

    let opened = std::fs::OpenOptions::new()
        .access_mode(WRITE_DAC)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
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
