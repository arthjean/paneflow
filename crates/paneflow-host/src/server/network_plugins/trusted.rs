use std::io;
use std::path::{Path, PathBuf};

pub(super) fn program(home: &Path, network: &str) -> io::Result<PathBuf> {
    #[cfg(unix)]
    let canonical = std::fs::canonicalize(home)?;
    #[cfg(unix)]
    let home = canonical.as_path();
    let folder = home.join("network-plugins");
    let name = format!("paneflow-net-{network}{}", std::env::consts::EXE_SUFFIX);
    let file = folder.join(&name);
    let describe = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("{name} in {}: {error}", folder.display()),
        )
    };
    let verify = |path: &Path, kind| {
        trusted(path, kind).map_err(|error| {
            describe(io::Error::new(
                error.kind(),
                format!("{}: {error}", path.display()),
            ))
        })
    };
    verify(home, Kind::Folder)?;
    for ancestor in home
        .ancestors()
        .skip(1)
        .filter(|path| !path.as_os_str().is_empty())
    {
        verify(ancestor, Kind::Ancestor)?;
    }
    verify(&folder, Kind::Folder)?;
    verify(&file, Kind::Program)?;
    Ok(file)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ancestor,
    Folder,
    Program,
    Bundled,
}

pub(super) fn bundled() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(unix)]
    let exe = exe.canonicalize()?;
    let folder = exe.parent().ok_or_else(refused)?;
    let name = format!("paneflow-net-tailscale{}", std::env::consts::EXE_SUFFIX);
    for location in [folder.join(&name), folder.join("bin").join(&name)] {
        if location
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            continue;
        }
        for parent in location
            .ancestors()
            .skip(1)
            .filter(|path| !path.as_os_str().is_empty())
        {
            trusted(parent, Kind::Ancestor)?;
        }
        trusted(&location, Kind::Bundled)?;
        return Ok(location);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("The packaged {name} executable is missing."),
    ))
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "another account can modify this path, or its owner could not be verified",
    )
}

#[cfg(unix)]
fn trusted(path: &Path, kind: Kind) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let stat = path.symlink_metadata()?;
    let user = unsafe { libc::geteuid() };
    let safe = match kind {
        Kind::Ancestor => {
            stat.is_dir()
                && (stat.uid() == user || stat.uid() == 0)
                && (stat.mode() & 0o022 == 0 || stat.mode() & 0o1000 != 0)
        }
        Kind::Folder => stat.is_dir() && stat.uid() == user && stat.mode() & 0o022 == 0,
        Kind::Program => stat.is_file() && stat.uid() == user && stat.mode() & 0o122 == 0o100,
        Kind::Bundled => {
            stat.is_file()
                && (stat.uid() == user || stat.uid() == 0)
                && stat.mode() & 0o122 == 0o100
        }
    };
    if !safe {
        return Err(refused());
    }
    Ok(())
}

#[cfg(windows)]
fn trusted(path: &Path, kind: Kind) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE,
        OWNER_SECURITY_INFORMATION, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    };

    fn sid_text(sid: PSID) -> Option<String> {
        let mut rendered = std::ptr::null_mut();
        if sid.is_null() || unsafe { ConvertSidToStringSidW(sid, &mut rendered) } == 0 {
            return None;
        }
        let length = (0..)
            .take_while(|&n| unsafe { *rendered.add(n) != 0 })
            .count();
        let text =
            unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(rendered, length)) };
        unsafe { LocalFree(rendered.cast()) };
        Some(text)
    }

    let metadata = path.symlink_metadata()?;
    if (if !matches!(kind, Kind::Program | Kind::Bundled) {
        !metadata.is_dir()
    } else {
        !metadata.is_file()
    }) || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(refused());
    }
    let own = crate::sandbox::current_user_sid().map_err(io::Error::other)?;
    const SYSTEM_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    let allowed = |sid: PSID| {
        sid_text(sid).is_some_and(|sid| {
            sid == own
                || matches!(sid.as_str(), "S-1-5-18" | "S-1-5-32-544")
                || (kind == Kind::Ancestor && sid == SYSTEM_INSTALLER)
        })
    };
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut owner = std::ptr::null_mut();
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    let result = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let replace = GENERIC_ALL | DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER;
    let changed = match kind {
        Kind::Ancestor => replace,
        _ => {
            replace
                | GENERIC_WRITE
                | FILE_ADD_FILE
                | FILE_ADD_SUBDIRECTORY
                | FILE_WRITE_ATTRIBUTES
                | FILE_WRITE_EA
        }
    };
    let safe = !acl.is_null()
        && allowed(owner)
        && (0..unsafe { (*acl).AceCount }).all(|index| {
            let mut entry = std::ptr::null_mut();
            if unsafe { GetAce(acl, u32::from(index), &mut entry) } == 0 {
                return false;
            }
            let header = unsafe { &*entry.cast::<ACE_HEADER>() };
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                return true;
            }
            match header.AceType {
                1 | 6 | 10 | 12 | 17 => true,
                0 => {
                    let entry = unsafe { &*entry.cast::<ACCESS_ALLOWED_ACE>() };
                    entry.Mask & changed == 0
                        || allowed((&raw const entry.SidStart).cast_mut().cast())
                }
                _ => false,
            }
        });
    unsafe { LocalFree(descriptor.cast()) };
    safe.then_some(()).ok_or_else(refused)
}
