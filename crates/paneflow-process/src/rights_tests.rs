use super::*;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    DISABLE_MAX_PRIVILEGE, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, GetCurrentThread, OpenThreadToken, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};

fn started_with(
    line: &str,
    token: Option<&OwnedHandle>,
    access: Option<&str>,
) -> (OwnedHandle, u32) {
    let descriptor = access.map(|access| Descriptor::read(access).unwrap());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ref().map_or(null_mut(), |held| held.0 .0),
        bInheritHandle: 0,
    };
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let mut line = wide(line);
    let ok = unsafe {
        match token {
            Some(token) => CreateProcessAsUserW(
                token.as_raw_handle(),
                null(),
                line.as_mut_ptr(),
                &attributes,
                null(),
                0,
                CREATE_NO_WINDOW,
                null(),
                null(),
                &startup,
                &mut started,
            ),
            None => CreateProcessW(
                null(),
                line.as_mut_ptr(),
                &attributes,
                null(),
                0,
                CREATE_NO_WINDOW,
                null(),
                null(),
                &startup,
                &mut started,
            ),
        }
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    drop(unsafe { OwnedHandle::from_raw_handle(started.hThread) });
    (
        unsafe { OwnedHandle::from_raw_handle(started.hProcess) },
        started.dwProcessId,
    )
}

#[test]
fn the_token_given_to_a_server_is_the_one_of_an_ordinary_sign_in() {
    let token = ordinary_token().unwrap();
    assert_eq!(kept_by(&token).unwrap(), None);
    assert_eq!(integrity(&token).unwrap(), ORDINARY_INTEGRITY);

    let own = own_token(TOKEN_QUERY).unwrap();
    let sid = |token: &OwnedHandle, class| {
        let held = information(token, class).unwrap();
        rendered(unsafe { *held.as_ptr().cast::<PSID>() }).unwrap()
    };
    let user = sid(&own, TokenUser);
    assert_eq!(sid(&token, TokenUser), user);
    assert_eq!(sid(&token, TokenOwner), user);

    let (process, pid) = started_with("ping.exe -n 30 127.0.0.1", Some(&token), None);
    assert_eq!(integrity_of_process(pid).unwrap(), ORDINARY_INTEGRITY);
    let its = token_of(process.as_raw_handle(), TOKEN_QUERY).unwrap();
    assert_eq!(kept_by(&its).unwrap(), None);
    unsafe { TerminateProcess(process.as_raw_handle(), 0) };
}

#[test]
fn a_program_started_with_that_token_reads_the_drives_and_writes_its_users_files() {
    let folder = std::env::temp_dir().join(format!("paneflow-rights-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let written = folder.join("written.txt");
    let line = format!("cmd.exe /d /c dir C:\\ > \"{}\"", written.display());
    let (process, _) = started_with(&line, Some(&ordinary_token().unwrap()), None);
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 60_000) },
        0
    );
    let listed = std::fs::read(&written).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(String::from_utf8_lossy(&listed).contains("Windows"));
}

#[test]
fn a_token_that_kept_a_privilege_is_told_apart() {
    let own = own_token(TOKEN_QUERY).unwrap();
    let ordinary = ordinary_token().unwrap();
    let count = |token: &OwnedHandle| {
        let held = information(token, TokenPrivileges).unwrap();
        unsafe { (*held.as_ptr().cast::<TOKEN_PRIVILEGES>()).PrivilegeCount as usize }
    };
    assert_eq!(
        count(&own) - count(&ordinary),
        extra_privileges(&own).unwrap().len()
    );
    assert!(count(&ordinary) <= PRIVILEGES_OF_AN_ORDINARY_SIGN_IN.len());
    let mut stripped: HANDLE = null_mut();
    let source = own_token(TOKEN_DUPLICATE | TOKEN_QUERY).unwrap();
    assert_ne!(
        unsafe {
            CreateRestrictedToken(
                source.as_raw_handle(),
                DISABLE_MAX_PRIVILEGE,
                0,
                null(),
                0,
                null(),
                0,
                null(),
                &mut stripped,
            )
        },
        0
    );
    let stripped = unsafe { OwnedHandle::from_raw_handle(stripped) };
    assert!(extra_privileges(&stripped).unwrap().is_empty());
    for (kept, said) in [
        (Kept::Elevation, "elevated"),
        (Kept::Integrity(0x3000), "0x3000"),
        (Kept::Administrators, "Administrators"),
        (Kept::Privileges(19), "19 privileges"),
    ] {
        assert!(kept.to_string().contains(said), "{kept}");
    }
}

#[test]
fn a_test_goes_on_in_a_second_program_that_has_ordinary_rights() {
    if std::env::var_os(ORDINARY_RUN).is_none() {
        run_again_with_ordinary_rights(a_test_goes_on_in_a_second_program_that_has_ordinary_rights)
            .unwrap();
        return;
    }
    assert!(!ran_with_ordinary_rights(|| ()).unwrap());
    assert_eq!(kept_by_this_process().unwrap(), None);
}

#[test]
#[ignore = "helper subprocess"]
fn fail_with_ordinary_rights() {
    assert!(std::env::var_os(ORDINARY_RUN).is_none());
}

#[test]
fn a_failure_in_the_second_program_is_told() {
    let told = run_again_with_ordinary_rights(fail_with_ordinary_rights).unwrap_err();
    assert!(told.to_string().contains("exit code 101"), "{told}");
}

#[test]
fn files_made_as_an_ordinary_program_belong_to_the_user() {
    let owner = |path: &std::path::Path| {
        let mut sid: PSID = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        succeeded(unsafe {
            GetNamedSecurityInfoW(
                wide(path.to_str().unwrap()).as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut sid,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        })
        .unwrap();
        let _descriptor = Allocated(descriptor);
        rendered(sid).unwrap()
    };
    let has_its_own_token = || {
        let mut token: HANDLE = null_mut();
        let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
        if opened != 0 {
            drop(unsafe { OwnedHandle::from_raw_handle(token) });
        }
        opened != 0
    };
    let own = information(&own_token(TOKEN_QUERY).unwrap(), TokenUser).unwrap();
    let user = rendered(unsafe { (*own.as_ptr().cast::<TOKEN_USER>()).User.Sid }).unwrap();
    let folder = std::env::temp_dir().join(format!("paneflow-rights-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();

    let reduced = folder.join("reduced");
    let rights = OrdinaryRights::take().unwrap();
    assert!(has_its_own_token());
    let written = std::fs::write(&reduced, b"");
    drop(rights);
    written.unwrap();
    assert!(!has_its_own_token());
    let made = folder.join("made");
    as_an_ordinary_program_first(|| std::fs::write(&made, b"")).unwrap();
    assert!(!has_its_own_token());
    let owners = [owner(&reduced), owner(&made)];
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(owners, [user.clone(), user]);
}

#[test]
fn a_process_closed_to_its_user_opens_to_be_identified_and_no_further() {
    if ran_with_ordinary_rights(a_process_closed_to_its_user_opens_to_be_identified_and_no_further)
        .unwrap()
    {
        return;
    }
    let (process, pid) = started_with("ping.exe -n 30 127.0.0.1", None, Some("D:P(A;;GA;;;SY)"));
    let opened = |access| {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            Err(io::Error::last_os_error().raw_os_error())
        } else {
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    };
    let identify = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let denied = Some(ERROR_ACCESS_DENIED as i32);
    assert_eq!(opened(identify).unwrap_err(), denied);
    let_this_user_identify(process.as_raw_handle()).unwrap();
    assert!(opened(identify).is_ok());
    let terminate = windows_sys::Win32::System::Threading::PROCESS_TERMINATE;
    assert_eq!(opened(terminate).unwrap_err(), denied);
    unsafe { TerminateProcess(process.as_raw_handle(), 0) };
}

#[test]
fn only_an_ordinary_program_is_told_that_rights_are_missing() {
    let denied = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32);
    let ordinary = integrity_of_this_process().unwrap() <= ORDINARY_INTEGRITY;
    assert_eq!(refused_for_lack_of_rights(&denied), ordinary);
    assert!(!refused_for_lack_of_rights(&io::Error::from_raw_os_error(
        2
    )));
}
