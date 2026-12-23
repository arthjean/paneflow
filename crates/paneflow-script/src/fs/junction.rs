use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

fn length(bytes: usize) -> io::Result<u16> {
    u16::try_from(bytes).map_err(|_| io::Error::other("the target path is too long for a junction"))
}

fn reparse_data(target: &Path) -> io::Result<Vec<u8>> {
    let shown: Vec<u16> = target.as_os_str().encode_wide().collect();
    let local = shown.get(1) == Some(&u16::from(b':'));
    if !local {
        return Err(io::Error::other(
            "a junction needs a target on a local drive",
        ));
    }
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(shown.iter().copied())
        .collect();
    let substitute_bytes = length(substitute.len() * 2)?;
    let shown_bytes = length(shown.len() * 2)?;
    let names_bytes = length((substitute.len() + shown.len() + 2) * 2)?;
    let mut data = Vec::new();
    data.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    data.extend_from_slice(&length(usize::from(names_bytes) + 8)?.to_le_bytes());
    for field in [0, 0, substitute_bytes, substitute_bytes + 2, shown_bytes] {
        data.extend_from_slice(&field.to_le_bytes());
    }
    for unit in substitute
        .iter()
        .chain(&[0])
        .chain(shown.iter())
        .chain(&[0])
    {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(data)
}

fn point(link: &Path, data: &[u8]) -> io::Result<()> {
    let folder = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)?;
    let size = u32::try_from(data.len()).map_err(io::Error::other)?;
    let mut returned = 0;
    let done = unsafe {
        DeviceIoControl(
            folder.as_raw_handle() as HANDLE,
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            size,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn create(target: &Path, link: &Path) -> io::Result<()> {
    let data = reparse_data(target)?;
    fs::create_dir(link)?;
    point(link, &data).inspect_err(|_| {
        let _ = fs::remove_dir(link);
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[test]
    fn a_junction_leads_to_its_target_and_goes_away_alone() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target é");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside.txt"), "inside").unwrap();
        let link = root.path().join("link");
        super::create(&target, &link).unwrap();
        assert_eq!(
            std::fs::read_to_string(link.join("inside.txt")).unwrap(),
            "inside"
        );
        assert!(super::super::remove(&link).unwrap());
        assert!(target.join("inside.txt").exists());
    }
}
