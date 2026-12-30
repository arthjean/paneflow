use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use widestring::U16CStr;
use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE,
    OWNER_SECURITY_INFORMATION, PSID,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_WRITE_DATA,
    WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::UI::Shell::{CSIDL_PROGRAM_FILES, SHGetFolderPathW};

use super::scm::{failure, wide};
use super::{Result, ServiceError};

pub(super) fn render(sid: PSID) -> Result<String> {
    let mut buffer = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut buffer) } == 0 {
        return Err(failure(io::Error::last_os_error()));
    }
    let text = unsafe { U16CStr::from_ptr_str(buffer) }.to_string_lossy();
    unsafe { LocalFree(buffer.cast()) };
    Ok(text)
}

fn trusted(sid: &str) -> bool {
    const SYSTEM: &str = "S-1-5-18";
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    matches!(sid, SYSTEM | ADMINISTRATORS | TRUSTED_INSTALLER)
}

fn protected(owner: PSID, acl: *const ACL) -> Result<bool> {
    if acl.is_null() || owner.is_null() || !trusted(&render(owner)?) {
        return Ok(false);
    }
    let writes = GENERIC_WRITE
        | GENERIC_ALL
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_DELETE_CHILD;
    for index in 0..unsafe { (*acl).AceCount } {
        let mut entry = null_mut();
        if unsafe { GetAce(acl, index.into(), &mut entry) } == 0 {
            return Err(failure(io::Error::last_os_error()));
        }
        let header = unsafe { &*entry.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
            || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
        {
            continue;
        }
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            return Ok(false);
        }
        let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
        if unsafe { (*ace).Mask } & writes != 0
            && !trusted(&render(unsafe { (&raw mut (*ace).SidStart).cast() })?)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn locked(path: &Path) -> Result<bool> {
    let metadata = path.symlink_metadata().map_err(failure)?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(false);
    }
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide(&path.to_string_lossy()).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(failure(io::Error::from_raw_os_error(code as i32)));
    }
    let result = protected(owner, acl);
    unsafe { LocalFree(descriptor) };
    result
}

pub(super) fn require_trusted_program(program: &Path) -> Result<()> {
    let mut buffer = [0; 260];
    let status = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_PROGRAM_FILES as i32,
            null_mut(),
            0,
            buffer.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(ServiceError::Refused(
            "Windows could not locate Program Files. Nothing was changed".into(),
        ));
    }
    let folder = PathBuf::from(unsafe { U16CStr::from_ptr_str(buffer.as_ptr()) }.to_os_string());
    let refused = || {
        ServiceError::Refused("A Windows service must use a protected Paneflow installation in Program Files. Install Paneflow with the MSI first. Nothing was changed".into())
    };
    if !program.starts_with(&folder)
        || program
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(refused());
    }
    for path in program
        .ancestors()
        .take_while(|path| path.starts_with(&folder))
    {
        if !locked(path)? {
            return Err(refused());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_system_administrators_and_the_installer_may_replace_the_dispatcher() {
        assert!(trusted("S-1-5-18"));
        assert!(trusted("S-1-5-32-544"));
        assert!(!trusted("S-1-5-32-545"));
        assert!(!trusted("S-1-5-21-99-9-9-1001"));
    }
}
