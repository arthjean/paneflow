use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use paneflow_process::rights::{ORDINARY_INTEGRITY, integrity_of_this_process};
use windows_sys::Win32::Foundation::{BOOL, CloseHandle, GENERIC_ALL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAce, CreateRestrictedToken,
    DISABLE_MAX_PRIVILEGE, GetLengthSid, GetTokenInformation, InitializeAcl, PSID,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenIntegrityLevel,
    TokenLogonSid, TokenUser, WRITE_RESTRICTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_READ_ATTRIBUTES, GetVolumeInformationByHandleW, READ_CONTROL,
};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
    QueryInformationJobObject,
};
use windows_sys::Win32::System::SystemServices::{FILE_PERSISTENT_ACLS, SE_GROUP_INTEGRITY};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

use super::objects::{
    Entry, FileId, Refusal, Rights, Sandbox, Volume, entries_in, identity_of, open_folder,
};
use super::workdir::{Workdir, without_verbatim_prefix};
use super::{ExecArgs, SandboxPlan, Wrapped};

const JOB_WAIT: Duration = Duration::from_secs(5);

const LOCAL_SYSTEM_SID: &str = "S-1-5-18";

const INTEGRITY_SID_PREFIX: &str = "S-1-16-";

pub(crate) const PANE_INTEGRITY: u32 = 0x1800;

const EVERYONE_SID: &str = "S-1-1-0";

const PANE_TEMP_DIR_NAME: &str = "tmp";

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

struct LocalSid(PSID);

impl LocalSid {
    fn parse(sid: &str) -> Result<Self, String> {
        let text = wide(std::ffi::OsStr::new(sid));
        let mut parsed: PSID = std::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut parsed) } == 0 {
            return Err(format!(
                "cannot build the sandbox SID {sid}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(parsed))
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn sid_bytes(sid: PSID) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) }.to_vec()
}

fn keeps_access_lists(dir: &Path, folder: &std::fs::File) -> Result<bool, String> {
    let mut flags = 0_u32;
    let read = unsafe {
        GetVolumeInformationByHandleW(
            folder.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    if read == 0 {
        return Err(last_error(&format!(
            "cannot read the drive of {}",
            dir.display()
        )));
    }
    Ok(flags & FILE_PERSISTENT_ACLS != 0)
}

pub(super) fn sandbox_of(sid: &str) -> Result<Sandbox, String> {
    sandbox_at(sid, lowered_integrity()?)
}

fn sandbox_at(sid: &str, integrity: Option<u32>) -> Result<Sandbox, String> {
    let own = open_own_token(TOKEN_QUERY)?;
    Ok(Sandbox {
        sid: sid_bytes(LocalSid::parse(sid)?.0),
        everyone: sid_bytes(LocalSid::parse(EVERYONE_SID)?.0),
        user: sid_bytes(TokenInformation::user(own.0)?.user_sid()),
        level: sid_bytes(integrity_sid(PANE_INTEGRITY)?.0),
        integrity,
        default_access: TokenInformation::read(own.0, TokenDefaultDacl, "the default access")?
            .default_access(),
    })
}

pub(super) struct Folder {
    pub(super) volume: Volume,
    pub(super) id: FileId,
    pub(super) rights: Rights,
}

pub(super) fn rights_above(dir: &Path) -> Option<Rights> {
    let folder = open_folder(dir.parent()?, READ_CONTROL).ok()?;
    Rights::of(&folder).ok()
}

pub(super) fn folder_with_rights(dir: &Path) -> Result<Option<Folder>, String> {
    let failed = |error| format!("cannot read the permissions of {}: {error}", dir.display());
    let folder = open_folder(dir, FILE_READ_ATTRIBUTES).map_err(failed)?;
    if !keeps_access_lists(dir, &folder)? {
        return Ok(None);
    }
    let (_, id) = identity_of(&folder).map_err(failed)?;
    let rights = open_folder(dir, READ_CONTROL)
        .and_then(|folder| Rights::of(&folder))
        .map_err(failed)?;
    Ok(Some(Folder {
        volume: Volume(folder),
        id,
        rights,
    }))
}

pub(super) fn warn_without_a_filter(dir: &Path, refusal: Refusal) {
    if refusal == Refusal::EntryAlone {
        log::warn!(
            "paneflow-host: the drive of {} supports no access filter: other sandboxed panes can delete in its folders whose permissions are replaced while a pane is open",
            dir.display()
        );
    }
}

pub(super) fn refused_marks(dir: &Path, error: &std::io::Error) -> String {
    format!(
        "cannot change the rights of the sandbox on {}: {error}",
        dir.display()
    )
}

fn grant_sandbox_access(dir: &Path, sid: &str) -> Result<bool, String> {
    grant_access(dir, &sandbox_of(sid)?)
}

pub(super) fn grant_access(dir: &Path, sandbox: &Sandbox) -> Result<bool, String> {
    let Some(folder) = folder_with_rights(dir)? else {
        return Ok(false);
    };
    if sandbox.is_complete_on(&folder.rights, Refusal::FilterAndEntry) {
        return Ok(false);
    }
    let opened = sandbox
        .open_tree(&folder, rights_above(dir).as_ref())
        .map_err(|error| refused_marks(dir, &error))?;
    warn_without_a_filter(dir, opened.refusal);
    Ok(true)
}

#[cfg(test)]
fn grant_access_at(dir: &Path, sid: &str, integrity: Option<u32>) -> Result<bool, String> {
    grant_access(dir, &sandbox_at(sid, integrity)?)
}

fn prepare_session_data(plan: &SandboxPlan) -> Result<PathBuf, String> {
    let folder = plan.session_data()?;
    let temp = plan.session_data_dir.join(PANE_TEMP_DIR_NAME);
    let failed = |error| format!("cannot prepare {} for the sandbox: {error}", temp.display());
    let keeps_it_a_folder = folder
        .new_file(
            OsStr::new(&paneflow_home::temporary_name_for(OsStr::new("grant"))),
            b"",
        )
        .map_err(failed)?;
    let granted = match folder.movable_folder(OsStr::new(PANE_TEMP_DIR_NAME)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            folder.new_folder(OsStr::new(PANE_TEMP_DIR_NAME))
        }
        opened => opened,
    }
    .map_err(failed)
    .and_then(|_temp| grant_sandbox_access(&plan.session_data_dir, &plan.pane_sid));
    let _ = folder.discard(&keeps_it_a_folder);
    granted.map(|_| temp)
}

pub(super) fn wrap(
    plan: &SandboxPlan,
    workdir: &Workdir,
    shell: &str,
    args: &[String],
) -> Result<Wrapped, String> {
    let helper = plan.helper.clone()?;
    if integrity_of_this_process().is_ok_and(|own| own > ORDINARY_INTEGRITY) {
        log::warn!(
            "paneflow-host: the sandboxed pane {} can delete files outside its folder, because this server keeps administrator rights",
            plan.session
        );
    }
    restricted_token(&plan.pane_sid, workdir.sid())?;
    let temp = prepare_session_data(plan)?;
    let exec = ExecArgs {
        scope_pathname_unix: false,
        unix_allow: Vec::new(),
        session: Some(plan.session.clone()),
        folder_sid: Some(workdir.sid().to_string()),
        command: std::iter::once(OsString::from(shell))
            .chain(args.iter().map(OsString::from))
            .collect(),
    };
    Ok(Wrapped {
        program: helper.display().to_string(),
        args: exec.to_args(),
        env: ["TEMP", "TMP"]
            .into_iter()
            .map(|key| (key.to_string(), temp.display().to_string()))
            .collect(),
        folder: without_verbatim_prefix(workdir.path()),
        folder_sid: Some(workdir.sid().to_string()),
    })
}

fn quote_argument(argument: &std::ffi::OsStr, line: &mut Vec<u16>) {
    let units: Vec<u16> = argument.encode_wide().collect();
    let plain = !units.is_empty()
        && !units
            .iter()
            .any(|unit| matches!(*unit, 0x20 | 0x09 | 0x0a | 0x0b | 0x22));
    if plain {
        line.extend(units);
        return;
    }
    line.push(u16::from(b'"'));
    let mut backslashes = 0_usize;
    for unit in units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
            continue;
        }
        let repeat = if unit == u16::from(b'"') {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        line.extend(std::iter::repeat_n(u16::from(b'\\'), repeat));
        backslashes = 0;
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
    line.push(u16::from(b'"'));
}

pub fn command_line(command: &[OsString]) -> Vec<u16> {
    let mut line = Vec::new();
    for (index, argument) in command.iter().enumerate() {
        if index > 0 {
            line.push(u16::from(b' '));
        }
        quote_argument(argument, &mut line);
    }
    line.push(0);
    line
}

unsafe extern "system" fn leave_console_events_to_the_shell(_event: u32) -> BOOL {
    1
}

fn is_alone_in_its_innermost_job() -> Result<bool, String> {
    let mut contained: BOOL = 0;
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut contained) } == 0 {
        return Err(last_error("cannot read the pane job"));
    }
    if contained == 0 {
        return Ok(false);
    }
    let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicAccountingInformation,
            (&raw mut accounting).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(last_error("cannot read the pane job"));
    }
    Ok(accounting.TotalProcesses == 1)
}

fn wait_until_contained() -> Result<(), String> {
    let started = Instant::now();
    loop {
        if is_alone_in_its_innermost_job()? {
            return Ok(());
        }
        if started.elapsed() >= JOB_WAIT {
            return Err("the pane job never contained the sandbox helper".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct TokenInformation(Vec<u64>);

impl TokenInformation {
    fn read(token: HANDLE, class: TOKEN_INFORMATION_CLASS, what: &str) -> Result<Self, String> {
        let mut needed = 0_u32;
        unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(last_error(&format!(
                "cannot read {what} of the process token"
            )));
        }
        let mut buffer = vec![0_u64; (needed as usize).div_ceil(8)];
        if unsafe {
            GetTokenInformation(
                token,
                class,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        } == 0
        {
            return Err(last_error(&format!(
                "cannot read {what} of the process token"
            )));
        }
        Ok(Self(buffer))
    }

    fn user(token: HANDLE) -> Result<Self, String> {
        Self::read(token, TokenUser, "the user")
    }

    fn logon(token: HANDLE) -> Result<Self, String> {
        let logon = Self::read(token, TokenLogonSid, "the logon session")?;
        if unsafe { (*logon.0.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount } == 0 {
            return Err("the process token belongs to no logon session".into());
        }
        Ok(logon)
    }

    fn user_sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn default_access(&self) -> Vec<Entry> {
        let list = unsafe { (*self.0.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
        if list.is_null() {
            Vec::new()
        } else {
            entries_in(list)
        }
    }

    fn first_group_sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_GROUPS>()).Groups[0].Sid }
    }
}

fn open_own_token(access: u32) -> Result<OwnedHandle, String> {
    let mut own: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut own) } == 0 {
        return Err(last_error("cannot open the process token"));
    }
    Ok(OwnedHandle(own))
}

pub fn current_user_sid() -> Result<String, String> {
    let own = open_own_token(TOKEN_QUERY)?;
    let user = TokenInformation::user(own.0)?;
    let mut text: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.user_sid(), &mut text) } == 0 {
        return Err(last_error("cannot render the user SID"));
    }
    let length = (0..)
        .take_while(|&offset| unsafe { *text.add(offset) } != 0)
        .count();
    let rendered = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    Ok(rendered)
}

fn pane_default_dacl(user: PSID, pane: PSID) -> Result<Vec<u64>, String> {
    let system = LocalSid::parse(LOCAL_SYSTEM_SID)?;
    let sids = [user, system.0, pane];
    let size = std::mem::size_of::<ACL>()
        + sids
            .iter()
            .map(|sid| {
                std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>()
                    + unsafe { GetLengthSid(*sid) } as usize
            })
            .sum::<usize>();
    let mut acl = vec![0_u64; size.div_ceil(8)];
    let pointer = acl.as_mut_ptr().cast::<ACL>();
    if unsafe { InitializeAcl(pointer, (acl.len() * 8) as u32, ACL_REVISION) } == 0 {
        return Err(last_error(
            "cannot build the default access list of the sandbox",
        ));
    }
    for sid in sids {
        if unsafe { AddAccessAllowedAce(pointer, ACL_REVISION, GENERIC_ALL, sid) } == 0 {
            return Err(last_error(
                "cannot build the default access list of the sandbox",
            ));
        }
    }
    Ok(acl)
}

fn integrity_sid(integrity: u32) -> Result<LocalSid, String> {
    LocalSid::parse(&format!("{INTEGRITY_SID_PREFIX}{integrity}"))
}

fn lowered_integrity() -> Result<Option<u32>, String> {
    let own = integrity_of_this_process()
        .map_err(|error| format!("cannot read the integrity level of this process: {error}"))?;
    Ok((PANE_INTEGRITY..=ORDINARY_INTEGRITY)
        .contains(&own)
        .then_some(PANE_INTEGRITY))
}

fn lower_integrity(token: &OwnedHandle, integrity: u32) -> Result<(), String> {
    let level = integrity_sid(integrity)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: level.0,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    let size = std::mem::size_of_val(&label) as u32 + unsafe { GetLengthSid(level.0) };
    if unsafe {
        SetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size,
        )
    } == 0
    {
        return Err(last_error("cannot lower the integrity of the sandbox"));
    }
    Ok(())
}

fn restricted_token(pane_sid: &str, folder_sid: &str) -> Result<OwnedHandle, String> {
    let own = open_own_token(
        TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
    )?;
    let pane = LocalSid::parse(pane_sid)?;
    let folder = LocalSid::parse(folder_sid)?;
    let user = TokenInformation::user(own.0)?;
    let logon = TokenInformation::logon(own.0)?;
    let everyone = LocalSid::parse(EVERYONE_SID)?;
    let restricting =
        [pane.0, folder.0, logon.first_group_sid(), everyone.0].map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        });
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe {
        CreateRestrictedToken(
            own.0,
            DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &mut token,
        )
    } == 0
    {
        return Err(last_error("cannot create the write-restricted token"));
    }
    let token = OwnedHandle(token);
    let mut dacl = pane_default_dacl(user.user_sid(), pane.0)?;
    let default = TOKEN_DEFAULT_DACL {
        DefaultDacl: dacl.as_mut_ptr().cast(),
    };
    if unsafe {
        SetTokenInformation(
            token.0,
            TokenDefaultDacl,
            (&raw const default).cast(),
            std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    } == 0
    {
        return Err(last_error(
            "cannot set the default access list of the sandbox",
        ));
    }
    if let Some(integrity) = lowered_integrity()? {
        lower_integrity(&token, integrity)?;
    }
    Ok(token)
}

fn run(args: &ExecArgs) -> Result<u32, String> {
    let session = args
        .session
        .as_deref()
        .ok_or("the sandbox helper needs --session")?;
    let folder_sid = args
        .folder_sid
        .as_deref()
        .ok_or("the sandbox helper needs --folder-sid")?;
    wait_until_contained()?;
    let token = restricted_token(&paneflow_home::pane_sandbox_sid(session), folder_sid)?;
    if unsafe { SetConsoleCtrlHandler(Some(leave_console_events_to_the_shell), 1) } == 0 {
        return Err(last_error("cannot leave console events to the shell"));
    }
    let mut line = command_line(&args.command);
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        CreateProcessAsUserW(
            token.0,
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    } == 0
    {
        return Err(last_error(&format!(
            "cannot start {} with the restricted token",
            Path::new(&args.command[0]).display()
        )));
    }
    let child = OwnedHandle(process.hProcess);
    drop(OwnedHandle(process.hThread));
    unsafe { WaitForSingleObject(child.0, INFINITE) };
    let mut code = 0_u32;
    if unsafe { GetExitCodeProcess(child.0, &mut code) } == 0 {
        return Err(last_error("cannot read the shell's exit code"));
    }
    Ok(code)
}

pub fn exec(args: ExecArgs) -> i32 {
    match run(&args) {
        Ok(code) => code as i32,
        Err(error) => {
            eprintln!("paneflow sandbox: {error}; the pane does not start without it");
            126
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::WRITE_OWNER;

    #[test]
    fn a_directory_that_already_grants_the_sandbox_is_left_as_it_is() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let folder = &paneflow_home::folder_sandbox_sid(b"folder");
        assert_eq!(grant_sandbox_access(root.path(), folder), Ok(true));
        assert_eq!(grant_sandbox_access(root.path(), folder), Ok(false));
        assert_eq!(
            grant_sandbox_access(&nested, folder),
            Ok(false),
            "a directory inheriting the grant needs no rewrite of its tree"
        );
    }

    #[test]
    fn a_folder_its_user_may_only_modify_opens_to_the_sandbox_whatever_it_holds() {
        if paneflow_process::rights::ran_with_ordinary_rights(
            a_folder_its_user_may_only_modify_opens_to_the_sandbox_whatever_it_holds,
        )
        .unwrap()
        {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("app");
        let (inside, closed) = (folder.join("inside"), folder.join("closed"));
        let user = current_user_sid().unwrap();
        std::fs::create_dir_all(&closed).unwrap();
        for limited in [&closed, &folder] {
            super::super::objects::describe(limited, &format!("D:PAI(A;OICI;0x1301bf;;;{user})"));
        }
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(closed.join("file"), "").unwrap();
        for limited in [&folder, &inside, &closed] {
            assert!(
                open_folder(limited, WRITE_OWNER).is_err(),
                "{user} may do more than modify {}: {:?}",
                limited.display(),
                super::super::objects::rights_at(limited)
            );
        }
        let sid = &paneflow_home::folder_sandbox_sid(b"folder");
        let lowered = Some(PANE_INTEGRITY);
        assert_eq!(grant_access_at(&folder, sid, lowered), Ok(true));
        for open in [&folder, &inside] {
            assert_eq!(grant_access_at(open, sid, lowered), Ok(false));
        }
        assert!(std::fs::read(closed.join("file")).is_ok());
        for folder in [&closed, &folder] {
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn a_folder_an_earlier_version_opened_is_lowered_and_closed_to_other_sandboxes() {
        let root = tempfile::tempdir().unwrap();
        let sid = &paneflow_home::folder_sandbox_sid(b"folder");
        assert_eq!(grant_access_at(root.path(), sid, None), Ok(true));
        assert_eq!(grant_access_at(root.path(), sid, None), Ok(false));
        let lowered = Some(PANE_INTEGRITY);
        assert_eq!(grant_access_at(root.path(), sid, lowered), Ok(true));
        assert_eq!(grant_access_at(root.path(), sid, lowered), Ok(false));
    }

    #[test]
    fn a_grant_never_crosses_a_link_left_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = paneflow_home::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let (granted, outside) = (real.join("granted"), real.join("outside"));
        std::fs::create_dir_all(outside.join("inside")).unwrap();
        std::fs::create_dir(&granted).unwrap();
        paneflow_home::links::link_directory(&outside, &granted.join("link")).unwrap();
        let pane = &paneflow_home::pane_sandbox_sid("pane");

        assert_eq!(grant_sandbox_access(&granted, pane), Ok(true));

        for untouched in [outside.join("inside"), outside] {
            assert_eq!(
                grant_sandbox_access(&untouched, pane),
                Ok(true),
                "{} was already open to the pane",
                untouched.display()
            );
        }
    }

    #[test]
    fn a_token_with_an_invalid_pane_sid_is_refused_with_the_os_error() {
        let refused = restricted_token("S-1-not-a-sid", "S-1-9-1347-2-1")
            .err()
            .unwrap();
        assert!(refused.contains("S-1-not-a-sid"), "{refused}");
        assert!(
            refused.contains(&std::io::Error::from_raw_os_error(1337).to_string()),
            "{refused}"
        );
    }

    fn rendered(parts: &[&str]) -> String {
        let parts: Vec<OsString> = parts.iter().map(OsString::from).collect();
        let line = command_line(&parts);
        String::from_utf16(&line[..line.len() - 1]).unwrap()
    }

    #[test]
    fn a_command_line_quotes_only_what_needs_it() {
        assert_eq!(rendered(&["pwsh.exe", "-NoLogo"]), "pwsh.exe -NoLogo");
        assert_eq!(
            rendered(&[r"C:\Program Files\x.exe", ""]),
            r#""C:\Program Files\x.exe" """#
        );
        assert_eq!(rendered(&[r#"a"b"#]), r#""a\"b""#);
        assert_eq!(rendered(&[r"a b\"]), r#""a b\\""#);
    }
}
