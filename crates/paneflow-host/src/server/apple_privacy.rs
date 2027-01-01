use paneflow_api::descriptor::Method;
use paneflow_api::methods::apple_privacy::{GrantFileAccess, ReadPrivacyStatus};
use paneflow_wire::{ApiError, ErrorCode};
use serde_json::Value;

const GRANT: &str = GrantFileAccess::SPEC.name;
const STATUS: &str = ReadPrivacyStatus::SPEC.name;

pub(super) fn handles(method: &str) -> bool {
    matches!(method, GRANT | STATUS)
}

pub(super) fn call(method: &str, params: Value) -> Result<Value, ApiError> {
    if method == STATUS && !cfg!(target_os = "macos") {
        return Ok(serde_json::json!(
            paneflow_api::methods::apple_privacy::PrivacyStatusOutput::default()
        ));
    }
    #[cfg(any(target_os = "linux", windows))]
    if method == GRANT {
        return grant_file_access(params);
    }
    let _ = params;
    Err(ApiError::new(
        ErrorCode::NotSupported,
        "Apple privacy controls are unavailable on this server.",
    ))
}

#[cfg(any(target_os = "linux", windows))]
fn grant_file_access(params: Value) -> Result<Value, ApiError> {
    use paneflow_api::methods::apple_privacy::{
        FileAccess, FileAccessResult, GrantFileAccessOutput, GrantFileAccessParams,
    };

    let asked: GrantFileAccessParams = serde_json::from_value(params)
        .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Expected a list of file paths."))?;
    if asked.files.len() > 256 {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "At most 256 paths are allowed.",
        ));
    }
    let files = asked
        .files
        .into_iter()
        .map(|file| {
            let path = file.path;
            let message = platform::check_read_access(&path)
                .err()
                .map(|error| error.to_string());
            let access = if message.is_some() {
                FileAccess::Denied
            } else {
                FileAccess::Readable
            };
            FileAccessResult {
                path,
                access,
                message,
            }
        })
        .collect();
    Ok(serde_json::json!(GrantFileAccessOutput { files }))
}

#[cfg(any(target_os = "linux", windows))]
fn invalid_path() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "Expected a plain absolute local path.",
    )
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::ffi::{CString, OsString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStringExt as _;
    use std::path::{Component, Path, PathBuf};

    const DISTANT_FILE_SYSTEMS: &[&[u8]] = &[
        b"afs",
        b"autofs",
        b"ceph",
        b"cifs",
        b"fuse.glusterfs",
        b"fuse.gvfsd-fuse",
        b"fuse.rclone",
        b"fuse.sshfs",
        b"nfs",
        b"nfs4",
        b"smb3",
        b"smbfs",
    ];

    pub(super) fn is_on_a_distant_mount(mounts: &[u8], path: &Path) -> bool {
        let mut shown: HashMap<PathBuf, &[u8]> = HashMap::new();
        for line in mounts.split(|byte| *byte == b'\n') {
            let mut fields = line.split(|byte| *byte == b' ');
            let Some(place) = fields.nth(4) else {
                continue;
            };
            if let Some(kind) = fields.skip_while(|field| *field != b"-").nth(1) {
                shown.insert(unescaped(place), kind);
            }
        }
        path.ancestors()
            .filter_map(|folder| shown.get(folder))
            .any(|kind| DISTANT_FILE_SYSTEMS.contains(kind))
    }

    fn unescaped(place: &[u8]) -> PathBuf {
        let mut plain = Vec::with_capacity(place.len());
        let mut rest = place;
        while let Some((first, after)) = rest.split_first() {
            let escaped = (*first == b'\\')
                .then(|| after.get(..3))
                .flatten()
                .and_then(|digits| std::str::from_utf8(digits).ok())
                .and_then(|digits| u8::from_str_radix(digits, 8).ok());
            plain.push(escaped.unwrap_or(*first));
            rest = if escaped.is_some() {
                &after[3..]
            } else {
                after
            };
        }
        PathBuf::from(OsString::from_vec(plain))
    }

    pub(super) fn check_read_access(text: &str) -> io::Result<()> {
        let path = Path::new(text);
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(super::invalid_path());
        }
        if is_on_a_distant_mount(&std::fs::read("/proc/self/mountinfo")?, path) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The path is on a network or on-demand mount.",
            ));
        }
        let path = CString::new(text).map_err(|_| super::invalid_path())?;
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (libc::O_PATH | libc::O_CLOEXEC).cast_unsigned().into();
        how.resolve = libc::RESOLVE_NO_SYMLINKS;
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                libc::AT_FDCWD,
                path.as_ptr(),
                &raw const how,
                size_of::<libc::open_how>(),
            )
        };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        let fd = std::os::fd::RawFd::try_from(fd).map_err(io::Error::other)?;
        let file = unsafe { File::from_raw_fd(fd) };
        let kind = file.metadata()?.file_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(super::invalid_path());
        }
        let outcome = unsafe {
            libc::syscall(
                libc::SYS_faccessat2,
                file.as_raw_fd(),
                c"".as_ptr(),
                libc::R_OK,
                libc::AT_EMPTY_PATH | libc::AT_EACCESS,
            )
        };
        if outcome == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::fs::MetadataExt as _;
    use std::path::{Component, Prefix};

    use paneflow_home::held::Folder;
    use paneflow_process::NoNetworkShares;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, QueryDosDeviceW,
    };

    const NONLOCAL_ATTRIBUTES: u32 = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_REPARSE_POINT;

    pub(super) fn check_read_access(text: &str) -> io::Result<()> {
        let path = crate::image_file::plain_windows_path(text.as_bytes())?;
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(super::invalid_path());
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return Err(super::invalid_path());
        };
        if components.next() != Some(Component::RootDir) {
            return Err(super::invalid_path());
        }
        let mut names = components
            .map(|part| match part {
                Component::Normal(name) => Ok(name),
                _ => Err(super::invalid_path()),
            })
            .collect::<io::Result<Vec<_>>>()?;
        let _without_shares = NoNetworkShares::on_this_thread()?;
        let root = local_disk_root(letter)?;
        let Some(leaf) = names.pop() else {
            return Ok(());
        };
        let parent = names
            .into_iter()
            .try_fold(root, |folder, name| folder.folder_on_same_mount(name))?;
        let metadata = parent.metadata_of(leaf)?.ok_or(io::ErrorKind::NotFound)?;
        if metadata.file_attributes() & NONLOCAL_ATTRIBUTES != 0 {
            return Err(super::invalid_path());
        }
        if metadata.is_dir() {
            parent.folder_on_same_mount(leaf)?;
        } else {
            parent.file(leaf)?;
        }
        Ok(())
    }

    fn local_disk_root(letter: u8) -> io::Result<Folder> {
        let drive = [u16::from(letter), u16::from(b':'), 0];
        let mut target = [0; 512];
        let length = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), 512) };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        let target = target.split(|unit| *unit == 0).next().unwrap_or_default();
        let name = String::from_utf16_lossy(target);
        let is_disk = name
            .strip_prefix(r"\Device\HarddiskVolume")
            .is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            });
        if !is_disk {
            return Err(super::invalid_path());
        }
        Folder::at(std::path::Path::new(&format!("{}:\\", char::from(letter))))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;

    use super::platform::is_on_a_distant_mount;

    const MOUNTS: &[u8] = b"1 0 0:1 / / rw shared:1 - btrfs /dev/a rw
2 1 0:2 / /tmp rw - tmpfs tmpfs rw
3 1 0:3 / /srv/team\\040files rw shared:2 master:1 - nfs4 host:/files rw
4 1 0:4 / /srv/asleep rw - autofs systemd-1 rw
5 1 0:5 / /srv/awake rw - autofs systemd-1 rw
6 5 0:6 / /srv/awake rw - ext4 /dev/b rw
";

    #[test]
    fn only_a_network_or_on_demand_mount_is_left_unread() {
        for (path, distant) in [
            ("/home/me/file", false),
            ("/tmp/file", false),
            ("/srv/team files/file", true),
            ("/srv/team files", true),
            ("/srv/team files beside/file", false),
            ("/srv/asleep/file", true),
            ("/srv/awake/file", false),
        ] {
            assert_eq!(
                is_on_a_distant_mount(MOUNTS, Path::new(path)),
                distant,
                "{path}"
            );
        }
    }
}
