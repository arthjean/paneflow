#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub sid: Option<String>,
}

impl Account {
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn from_proc_status(status: &str) -> Self {
        let effective = |label: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(label))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        };
        Self {
            uid: effective("Uid:"),
            gid: effective("Gid:"),
            sid: None,
        }
    }
}

#[cfg(windows)]
pub fn own_account_name() -> Option<String> {
    crate::windows::own_account_name()
}

#[cfg(unix)]
pub fn own_account_name() -> Option<String> {
    let user = unsafe { libc::geteuid() };
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0; 16 * 1024];
    let mut found = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            user,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 || found.is_null() || entry.pw_name.is_null() {
        return Some(user.to_string());
    }
    let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) };
    Some(name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_status_names_the_effective_account_or_nothing() {
        let status = "Name:\tzsh\nUid:\t1000\t1001\t1000\t1000\nGid:\t100\t101\t100\t100\n";
        assert_eq!(
            Account::from_proc_status(status),
            Account {
                uid: Some(1001),
                gid: Some(101),
                sid: None,
            }
        );
        assert_eq!(
            Account::from_proc_status("Name:\tzsh\n"),
            Account::default()
        );
    }

    #[test]
    fn this_process_runs_as_a_named_account() {
        assert!(own_account_name().is_some_and(|name| !name.is_empty()));
    }
}
