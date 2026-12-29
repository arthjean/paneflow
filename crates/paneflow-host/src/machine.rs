use std::sync::OnceLock;

use sha2::{Digest as _, Sha256};

pub fn host_id() -> Option<&'static str> {
    static HOST_ID: OnceLock<Option<String>> = OnceLock::new();
    HOST_ID
        .get_or_init(|| Some(token(&machine()?, &account()?)))
        .as_deref()
}

fn token(machine: &str, account: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"paneflow host id\0");
    digest.update(machine.as_bytes());
    digest.update([0]);
    digest.update(account.as_bytes());
    digest
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn name() -> String {
    #[cfg(windows)]
    let named = std::env::var("COMPUTERNAME").ok();
    #[cfg(unix)]
    let named = {
        let mut buffer = [0_u8; 256];
        let read = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        (read == 0).then(|| {
            let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(0);
            String::from_utf8_lossy(&buffer[..end]).into_owned()
        })
    };
    named
        .map(|name| {
            name.chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "another machine".into())
}

#[cfg(windows)]
fn machine() -> Option<String> {
    use widestring::U16CString;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };

    let key = U16CString::from_str(r"SOFTWARE\Microsoft\Cryptography").ok()?;
    let value = U16CString::from_str("MachineGuid").ok()?;
    let mut buffer = [0_u16; 128];
    let mut bytes = u32::try_from(std::mem::size_of_val(&buffer)).ok()?;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if read != 0 {
        return None;
    }
    let end = buffer.iter().position(|unit| *unit == 0)?;
    let guid = String::from_utf16_lossy(&buffer[..end]);
    (!guid.is_empty()).then_some(guid)
}

#[cfg(windows)]
fn account() -> Option<String> {
    paneflow_process::rights::user_of_this_process().ok()
}

#[cfg(target_os = "macos")]
fn machine() -> Option<String> {
    let mut id = [0_u8; 16];
    let wait = libc::timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    let read = unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) };
    (read == 0).then(|| id.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn machine() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|path| {
            let id = std::fs::read_to_string(path).ok()?;
            let id = id.trim();
            (!id.is_empty() && id != "uninitialized").then(|| id.to_string())
        })
}

#[cfg(unix)]
fn account() -> Option<String> {
    Some(unsafe { libc::geteuid() }.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_names_one_machine_and_one_account_without_showing_either() {
        let first = token("machine-one", "account-one");
        assert_eq!(first, token("machine-one", "account-one"));
        assert_ne!(first, token("machine-two", "account-one"));
        assert_ne!(first, token("machine-one", "account-two"));
        assert!(!first.contains("one"));
        assert_eq!(host_id(), host_id());
    }
}
