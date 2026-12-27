use std::io::Result;
#[cfg(windows)]
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

pub fn real_path_even_if_missing(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|existing| {
            let real = std::fs::canonicalize(existing).ok()?;
            let missing = path.strip_prefix(existing).ok()?;
            Some(real.components().chain(missing.components()).collect())
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(unix)]
pub fn link_directory(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(unix)]
pub fn unlink_directory(link: &Path) -> Result<()> {
    std::fs::remove_file(link)
}

#[cfg(windows)]
pub fn unlink_directory(link: &Path) -> Result<()> {
    std::fs::remove_dir(link)
}

#[cfg(windows)]
pub fn link_directory(target: &Path, link: &Path) -> Result<()> {
    std::fs::create_dir(link)?;
    turn_into_a_link(link, target).inspect_err(|_| {
        let _ = std::fs::remove_dir(link);
    })
}

#[cfg(windows)]
pub fn turn_into_a_link(folder: &Path, target: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let on_a_drive = matches!(
        target.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
    );
    if !on_a_drive {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!("{} is not on a local drive", target.display()),
        ));
    }
    let shown: Vec<u16> = target.as_os_str().encode_wide().collect();
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(shown.iter().copied())
        .collect();
    let too_long = |_| {
        Error::new(
            ErrorKind::InvalidInput,
            "the path of its folder is too long",
        )
    };
    let bytes = |units: usize| u16::try_from(units * 2).map_err(too_long);
    let names = [
        0,
        bytes(substitute.len())?,
        bytes(substitute.len() + 1)?,
        bytes(shown.len())?,
    ];
    let path = [substitute.as_slice(), &[0], shown.as_slice(), &[0]].concat();
    let length = bytes(names.len() + path.len())?;
    let mut point = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    for unit in [length, 0].into_iter().chain(names).chain(path) {
        point.extend(unit.to_le_bytes());
    }
    let size = u32::try_from(point.len()).map_err(too_long)?;

    let folder = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)?;
    let mut returned = 0;
    let linked = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            point.as_ptr().cast(),
            size,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if linked == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}
