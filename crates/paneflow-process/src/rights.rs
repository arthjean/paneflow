use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{LocalFree, HANDLE, LUID};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE,
    SDDL_REVISION_1, SE_KERNEL_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, CreateWellKnownSid, GetLengthSid, GetSecurityDescriptorDacl,
    GetSidSubAuthority, GetSidSubAuthorityCount, ImpersonateLoggedOnUser, IsTokenRestricted,
    IsWellKnownSid, LookupPrivilegeValueW, RevertToSelf, SetTokenInformation, TokenDefaultDacl,
    TokenElevation, TokenGroups, TokenIntegrityLevel, TokenOwner, TokenPrivileges, TokenUser,
    WinBuiltinAdministratorsSid, WinMediumLabelSid, ACL, DACL_SECURITY_INFORMATION, LUA_TOKEN,
    LUID_AND_ATTRIBUTES, PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_OWNER,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

use crate::without_shares::{
    information, token_of, SE_GROUP_INTEGRITY, SE_GROUP_USE_FOR_DENY_ONLY,
};

pub const ORDINARY_INTEGRITY: u32 = 0x2000;

const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

const PRIVILEGES_OF_AN_ORDINARY_SIGN_IN: [&str; 5] = [
    "SeChangeNotifyPrivilege",
    "SeShutdownPrivilege",
    "SeUndockPrivilege",
    "SeIncreaseWorkingSetPrivilege",
    "SeTimeZonePrivilege",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    Elevation,
    Integrity(u32),
    Administrators,
    Privileges(usize),
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Elevation => f.write_str("its token is elevated"),
            Self::Integrity(level) => {
                write!(f, "its token has integrity level {level:#x}, above medium")
            }
            Self::Administrators => {
                f.write_str("its token lets the Administrators group grant access")
            }
            Self::Privileges(count) => write!(
                f,
                "its token has {count} privileges that an ordinary sign-in does not give"
            ),
        }
    }
}

pub fn integrity_of_this_process() -> io::Result<u32> {
    integrity(&own_token(TOKEN_QUERY)?)
}

pub fn user_of_this_process() -> io::Result<String> {
    let user = information(&own_token(TOKEN_QUERY)?, TokenUser)?;
    rendered(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

pub fn integrity_of_process(pid: u32) -> io::Result<u32> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    integrity(&token_of(process.as_raw_handle(), TOKEN_QUERY)?)
}

pub fn kept_by_this_process() -> io::Result<Option<Kept>> {
    kept_by(&own_token(TOKEN_QUERY)?)
}

pub fn ordinary_token() -> io::Result<OwnedHandle> {
    let own =
        own_token(TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT)?;
    let removed = extra_privileges(&own)?;
    let mut token: HANDLE = null_mut();
    if unsafe {
        CreateRestrictedToken(
            own.as_raw_handle(),
            LUA_TOKEN,
            0,
            null(),
            removed.len() as u32,
            if removed.is_empty() {
                null()
            } else {
                removed.as_ptr()
            },
            0,
            null(),
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };

    let mut medium = well_known(WinMediumLabelSid)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: medium.as_mut_ptr().cast(),
            Attributes: SE_GROUP_INTEGRITY,
        },
    };
    let label_size = size_of_val(&label) as u32 + unsafe { GetLengthSid(label.Label.Sid) };
    set(&token, TokenIntegrityLevel, &label, label_size)?;

    let user = information(&own, TokenUser)?;
    let user = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let owner = TOKEN_OWNER { Owner: user };
    set(&token, TokenOwner, &owner, size_of_val(&owner) as u32)?;

    let mut access = format!("D:(A;;GA;;;{})(A;;GA;;;SY)", rendered(user)?);
    let groups = information(&own, TokenGroups)?;
    for group in groups_of(&groups) {
        if group.Attributes & SE_GROUP_LOGON_ID != 0 {
            access.push_str(&format!("(A;;GRGX;;;{})", rendered(group.Sid)?));
        }
    }
    let descriptor = Descriptor::read(&access)?;
    let default = TOKEN_DEFAULT_DACL {
        DefaultDacl: descriptor.access_list()?,
    };
    set(
        &token,
        TokenDefaultDacl,
        &default,
        size_of_val(&default) as u32,
    )?;

    match kept_by(&token)? {
        None => Ok(token),
        Some(kept) => Err(io::Error::other(kept.to_string())),
    }
}

pub fn as_an_ordinary_program_first<T, E>(mut work: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    if !matches!(kept_by_this_process(), Ok(None)) {
        match OrdinaryRights::take() {
            Ok(rights) => {
                let done = work();
                drop(rights);
                if done.is_ok() {
                    return done;
                }
            }
            Err(error) => log::warn!(
                "the files made now may stay closed to this account without administrator rights: {error}"
            ),
        }
    }
    work()
}

#[cfg(any(test, feature = "test-support"))]
pub fn only_as_an_ordinary_program<T>(work: impl FnOnce() -> T) -> io::Result<T> {
    let _rights = match kept_by_this_process()? {
        Some(_) => Some(OrdinaryRights::take()?),
        None => None,
    };
    Ok(work())
}

struct OrdinaryRights(std::marker::PhantomData<*const ()>);

impl OrdinaryRights {
    fn take() -> io::Result<Self> {
        let token = ordinary_token()?;
        if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(std::marker::PhantomData))
    }
}

impl Drop for OrdinaryRights {
    fn drop(&mut self) {
        if unsafe { RevertToSelf() } == 0 {
            log::warn!(
                "this thread stays without administrator rights: {}",
                io::Error::last_os_error()
            );
        }
    }
}

pub fn refused_for_lack_of_rights(error: &io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED as i32)
        && own_token(TOKEN_QUERY).is_ok_and(|own| {
            let restricted = unsafe { IsTokenRestricted(own.as_raw_handle()) } != 0;
            !restricted && integrity(&own).is_ok_and(|level| level <= ORDINARY_INTEGRITY)
        })
}

pub fn let_ordinary_programs_identify_this_process() {
    static LET: OnceLock<()> = OnceLock::new();
    LET.get_or_init(|| {
        if integrity_of_this_process().is_ok_and(|level| level <= ORDINARY_INTEGRITY) {
            return;
        }
        if let Err(error) = let_this_user_identify(unsafe { GetCurrentProcess() }) {
            log::warn!(
                "a server without administrator rights may refuse this program, because it cannot identify it: {error}"
            );
        }
    });
}

fn let_this_user_identify(process: HANDLE) -> io::Result<()> {
    let own = own_token(TOKEN_QUERY)?;
    let user = information(&own, TokenUser)?;
    let user = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut current: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    succeeded(unsafe {
        GetSecurityInfo(
            process,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut current,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _descriptor = Allocated(descriptor);
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user.cast(),
        },
    };
    let mut updated: *mut ACL = null_mut();
    succeeded(unsafe { SetEntriesInAclW(1, &entry, current, &mut updated) })?;
    let _updated = Allocated(updated.cast());
    succeeded(unsafe {
        SetSecurityInfo(
            process,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            updated,
            null(),
        )
    })
}

fn succeeded(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

struct Allocated(*mut core::ffi::c_void);

impl Drop for Allocated {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

struct Descriptor(Allocated);

impl Descriptor {
    fn read(text: &str) -> io::Result<Self> {
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(text).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Allocated(descriptor)))
    }

    fn access_list(&self) -> io::Result<*mut ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut list: *mut ACL = null_mut();
        if unsafe { GetSecurityDescriptorDacl(self.0 .0, &mut present, &mut list, &mut defaulted) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || list.is_null() {
            return Err(io::Error::other("the default access list is missing"));
        }
        Ok(list)
    }
}

#[cfg(any(test, feature = "test-support"))]
const ORDINARY_RUN: &str = "PANEFLOW_TEST_RUNS_WITH_ORDINARY_RIGHTS";

#[cfg(any(test, feature = "test-support"))]
pub fn ran_with_ordinary_rights<R>(test: impl FnOnce() -> R) -> io::Result<bool> {
    let proof = std::env::var_os(ORDINARY_RUN);
    match (kept_by_this_process()?, proof) {
        (None, None) => Ok(false),
        (None, Some(proof)) => std::fs::write(proof, "").map(|()| false),
        (Some(kept), Some(_)) => Err(io::Error::other(kept.to_string())),
        (Some(_), None) => run_again_with_ordinary_rights(test).map(|()| true),
    }
}

#[cfg(any(test, feature = "test-support"))]
fn run_again_with_ordinary_rights<R>(test: impl FnOnce() -> R) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, GetExitCodeProcess, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
        INFINITE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    let path = std::any::type_name_of_val(&test);
    let name = path.split_once("::").map_or(path, |(_, name)| name);
    let proof = std::env::temp_dir().join(format!("ordinary-rights-{}", std::process::id()));
    let mut line = wide(&format!(
        "\"{}\" --exact \"{name}\" --nocapture --include-ignored",
        std::env::current_exe()?.display()
    ));
    let mut environment: Vec<u16> = std::env::vars_os()
        .chain([(ORDINARY_RUN.into(), proof.clone().into())])
        .flat_map(|(key, value)| {
            let mut entry: Vec<u16> = key.encode_wide().collect();
            entry.push(u16::from(b'='));
            entry.extend(value.encode_wide().chain([0]));
            entry
        })
        .collect();
    environment.push(0);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: io::stdin().as_raw_handle(),
        hStdOutput: io::stdout().as_raw_handle(),
        hStdError: io::stderr().as_raw_handle(),
        ..unsafe { std::mem::zeroed() }
    };
    let token = ordinary_token()?;
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            null(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            null(),
            &startup,
            &mut started,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    drop(unsafe { OwnedHandle::from_raw_handle(started.hThread) });
    let process = unsafe { OwnedHandle::from_raw_handle(started.hProcess) };
    let mut code = u32::MAX;
    let ended = unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE) == 0
            && GetExitCodeProcess(process.as_raw_handle(), &mut code) != 0
    };
    let ran = std::fs::remove_file(&proof).is_ok();
    if ended && ran && code == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{name} with ordinary rights: exit code {code}, started: {ran}"
    )))
}

fn own_token(access: u32) -> io::Result<OwnedHandle> {
    token_of(unsafe { GetCurrentProcess() }, access)
}

fn set<T>(
    token: &OwnedHandle,
    class: TOKEN_INFORMATION_CLASS,
    value: &T,
    size: u32,
) -> io::Result<()> {
    if unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            class,
            (&raw const *value).cast(),
            size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn kept_by(token: &OwnedHandle) -> io::Result<Option<Kept>> {
    let elevation = information(token, TokenElevation)?;
    if unsafe { (*elevation.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated } != 0 {
        return Ok(Some(Kept::Elevation));
    }
    let level = integrity(token)?;
    if level > ORDINARY_INTEGRITY {
        return Ok(Some(Kept::Integrity(level)));
    }
    let groups = information(token, TokenGroups)?;
    if groups_of(&groups).iter().any(|group| {
        group.Attributes & SE_GROUP_USE_FOR_DENY_ONLY == 0
            && unsafe { IsWellKnownSid(group.Sid, WinBuiltinAdministratorsSid) } != 0
    }) {
        return Ok(Some(Kept::Administrators));
    }
    let extra = extra_privileges(token)?.len();
    Ok((extra > 0).then_some(Kept::Privileges(extra)))
}

fn integrity(token: &OwnedHandle) -> io::Result<u32> {
    let label = information(token, TokenIntegrityLevel)?;
    let sid = unsafe { (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    if count == 0 {
        return Err(io::Error::other("the integrity level has no relative ID"));
    }
    Ok(unsafe { *GetSidSubAuthority(sid, u32::from(count) - 1) })
}

fn groups_of(groups: &[u64]) -> &[SID_AND_ATTRIBUTES] {
    unsafe {
        let groups = groups.as_ptr().cast::<TOKEN_GROUPS>();
        std::slice::from_raw_parts(
            (&raw const (*groups).Groups).cast(),
            (*groups).GroupCount as usize,
        )
    }
}

fn extra_privileges(token: &OwnedHandle) -> io::Result<Vec<LUID_AND_ATTRIBUTES>> {
    let mut ordinary = Vec::new();
    for name in PRIVILEGES_OF_AN_ORDINARY_SIGN_IN {
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        if unsafe { LookupPrivilegeValueW(null(), wide(name).as_ptr(), &mut luid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        ordinary.push((luid.LowPart, luid.HighPart));
    }
    let held = information(token, TokenPrivileges)?;
    let held = unsafe {
        let held = held.as_ptr().cast::<TOKEN_PRIVILEGES>();
        std::slice::from_raw_parts(
            (&raw const (*held).Privileges).cast::<LUID_AND_ATTRIBUTES>(),
            (*held).PrivilegeCount as usize,
        )
    };
    Ok(held
        .iter()
        .filter(|privilege| !ordinary.contains(&(privilege.Luid.LowPart, privilege.Luid.HighPart)))
        .copied()
        .collect())
}

fn well_known(kind: i32) -> io::Result<Vec<u32>> {
    let mut sid = vec![0_u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u32>())];
    let mut size = SECURITY_MAX_SID_SIZE;
    if unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(sid)
}

fn rendered(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _text = Allocated(text.cast());
    let length = (0..)
        .take_while(|&at| unsafe { *text.add(at) } != 0)
        .count();
    Ok(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(text, length)
    }))
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

#[cfg(test)]
#[path = "rights_tests.rs"]
mod tests;
