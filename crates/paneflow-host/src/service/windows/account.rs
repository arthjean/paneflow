use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::ERROR_LOGON_TYPE_NOT_GRANTED;
use windows_sys::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows_sys::Win32::Security::Credentials::{
    CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST, CREDUI_FLAGS_GENERIC_CREDENTIALS,
    CREDUI_FLAGS_KEEP_USERNAME, CREDUI_INFOW, CREDUI_MAX_USERNAME_LENGTH,
    CredUIPromptForCredentialsW,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LOGON32_LOGON_SERVICE, LOGON32_PROVIDER_DEFAULT, LogonUserW,
    LookupAccountNameW, SidTypeUser, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
use windows_sys::core::w;
use zeroize::Zeroizing;

use super::scm::{failure, wide};
use super::{Result, ServiceError};

pub(super) fn sid() -> Result<String> {
    paneflow_process::rights::user_of_this_process().map_err(failure)
}

pub(super) fn user() -> Result<String> {
    let mut name = [0; CREDUI_MAX_USERNAME_LENGTH as usize + 1];
    let mut len = name.len() as u32;
    if unsafe { GetUserNameExW(NameSamCompatible, name.as_mut_ptr(), &mut len) } == 0 {
        return Err(failure(io::Error::last_os_error()));
    }
    Ok(String::from_utf16_lossy(&name[..len as usize]))
}

pub(super) fn is_current(name: &str) -> Result<bool> {
    let current = sid()?;
    if name == current {
        return Ok(true);
    }
    let qualified;
    let name = if let Some(local) = name.strip_prefix(r".\") {
        let mut computer = [0u16; 256];
        let mut len = computer.len() as u32;
        if unsafe { GetComputerNameExW(ComputerNameNetBIOS, computer.as_mut_ptr(), &mut len) } == 0
        {
            return Err(failure(io::Error::last_os_error()));
        }
        let computer = String::from_utf16_lossy(&computer[..len as usize]);
        qualified = format!(r"{computer}\{local}");
        &qualified
    } else {
        name
    };
    let mut buffer = [0u64; 16];
    let mut domain = [0u16; 256];
    let mut kind = 0;
    let mut bytes = size_of_val(&buffer) as u32;
    let mut length = domain.len() as u32;
    let found = unsafe {
        LookupAccountNameW(
            null(),
            wide(name).as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
            domain.as_mut_ptr(),
            &mut length,
            &mut kind,
        )
    };
    Ok(found != 0
        && kind == SidTypeUser
        && super::protected::render(buffer.as_mut_ptr().cast())? == current)
}

fn check_account(sid: &str, user: &str) -> Result<()> {
    if !sid.starts_with("S-1-5-21-") || !user.contains('\\') || user.ends_with('$') {
        return Err(ServiceError::Refused("Windows cannot use this account to sign in as a service. Install the server at login instead. Nothing was changed".into()));
    }
    Ok(())
}

fn password(account: &str) -> Result<Zeroizing<Vec<u16>>> {
    let mut user = wide(account);
    user.resize(CREDUI_MAX_USERNAME_LENGTH as usize + 1, 0);
    let mut password = Zeroizing::new(vec![0u16; 257]);
    let request = CREDUI_INFOW {
        cbSize: size_of::<CREDUI_INFOW>() as u32,
        hwndParent: null_mut(),
        pszMessageText: w!(
            "Enter your Windows password, not your PIN. Windows will store it for the service."
        ),
        pszCaptionText: w!("Install Paneflow Server"),
        hbmBanner: null_mut(),
    };
    let code = unsafe {
        CredUIPromptForCredentialsW(
            &request,
            w!("Paneflow Server"),
            null(),
            0,
            user.as_mut_ptr(),
            user.len() as u32,
            password.as_mut_ptr(),
            password.len() as u32,
            &mut 0,
            CREDUI_FLAGS_GENERIC_CREDENTIALS
                | CREDUI_FLAGS_ALWAYS_SHOW_UI
                | CREDUI_FLAGS_DO_NOT_PERSIST
                | CREDUI_FLAGS_KEEP_USERNAME,
        )
    };
    if code != 0 {
        return Err(failure(io::Error::from_raw_os_error(code as i32)));
    }
    if password[0] == 0 || !user.starts_with(&wide(account)) {
        return Err(ServiceError::Refused(
            "The service requires the current account and a nonempty password. Nothing was changed"
                .into(),
        ));
    }
    Ok(password)
}

fn logon(account: &str, password: &[u16]) -> io::Result<OwnedHandle> {
    let (domain, name) = account
        .split_once('\\')
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut token = null_mut();
    if unsafe {
        LogonUserW(
            wide(name).as_ptr(),
            wide(domain).as_ptr(),
            password.as_ptr(),
            LOGON32_LOGON_SERVICE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

pub(super) fn authorize(account: &str, create: impl FnOnce(&[u16]) -> Result<()>) -> Result<()> {
    let current = sid()?;
    check_account(&current, account)?;
    let password = password(account)?;
    let token = logon(account, &password).map_err(|error| {
        if error.raw_os_error() == Some(ERROR_LOGON_TYPE_NOT_GRANTED as i32) {
            ServiceError::Refused("Windows denied service logon. In Local Security Policy, open Local Policies > User Rights Assignment and check both Log on as a service and Deny log on as a service for your account. Or install at login instead. Nothing was changed".into())
        } else {
            failure(error)
        }
    })?;
    let mut data = [0u64; 32];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            &mut 0,
        )
    } == 0
    {
        return Err(failure(io::Error::last_os_error()));
    }
    let user = unsafe { (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    if super::protected::render(user)? != current {
        return Err(ServiceError::Refused(
            "Windows authenticated another account. Nothing was changed".into(),
        ));
    }
    create(&password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_manager_abbreviates_the_local_computer_as_a_dot() {
        let account = user().unwrap();
        assert!(is_current(&account).unwrap());
        if let Some((domain, name)) = account.split_once('\\')
            && std::env::var("COMPUTERNAME").is_ok_and(|pc| pc.eq_ignore_ascii_case(domain))
        {
            assert!(is_current(&format!(r".\{name}")).unwrap());
        }
        assert!(!is_current("S-1-5-32-544").unwrap());
    }

    #[test]
    fn cloud_and_system_accounts_are_rejected_before_credentials_or_policy_changes() {
        for sid in ["S-1-12-1-1", "S-1-5-18", "S-1-5-19", "S-1-5-20"] {
            assert!(check_account(sid, r"PC\Alice").is_err());
        }
        assert!(check_account("S-1-5-21-123-456-789-1001", r"PC\Alice").is_ok());
    }
}
