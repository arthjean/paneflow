use std::fmt;
use std::io;
#[cfg(windows)]
use std::path::Prefix;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};

#[cfg(unix)]
pub fn make_writable(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn make_writable(path: &Path) -> io::Result<()> {
    if !is_refused(path) {
        return Ok(());
    }
    let contents = std::fs::read(path).map_err(|error| explained(path, error))?;
    crate::write_atomically(path, &contents)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remedy {
    Command(String),
    Words(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRights {
    pub file: PathBuf,
    pub reason: String,
    pub remedy: Remedy,
}

impl fmt::Display for MissingRights {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}. To give it access, ", self.reason)?;
        match &self.remedy {
            Remedy::Command(command) => write!(
                f,
                "run this once in a terminal opened with Run as administrator: {command}"
            ),
            Remedy::Words(words) => write!(f, "{words}."),
        }
    }
}

#[cfg(unix)]
pub fn explained(_path: &Path, error: io::Error) -> io::Error {
    error
}

#[cfg(windows)]
pub fn explained(path: &Path, error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::PermissionDenied {
        return error;
    }
    if let Some(missing) = missing_rights(path) {
        return io::Error::new(error.kind(), missing.to_string());
    }
    if is_open_in_a_program(path) {
        return io::Error::new(
            error.kind(),
            format!(
                "a program has {} open. Close that program, then try again.",
                path.display()
            ),
        );
    }
    error
}

#[cfg(unix)]
pub fn missing_rights(_path: &Path) -> Option<MissingRights> {
    None
}

#[cfg(windows)]
pub fn missing_rights(path: &Path) -> Option<MissingRights> {
    let home = crate::paneflow_home().filter(|home| path.starts_with(home))?;
    missing_rights_in(&home, path)
}

#[cfg(windows)]
fn missing_rights_in(home: &Path, path: &Path) -> Option<MissingRights> {
    if !is_refused(path) || std::fs::metadata(path).is_ok_and(|file| file.permissions().readonly())
    {
        return None;
    }
    let shown = path.display();
    let (reason, closed, inheritance) = if std::fs::File::open(path).is_err() {
        (
            format!("Windows does not let this account open {shown}"),
            path,
            "",
        )
    } else if is_open_in_a_program(path) {
        (
            format!(
                "A program has {shown} open, and Windows does not let this account change it, as happens after Paneflow ran as administrator. Close that program and try again first"
            ),
            home,
            "(OI)(CI)",
        )
    } else {
        (
            format!(
                "Windows does not let this account change {shown}, as happens after Paneflow ran as administrator"
            ),
            home,
            "(OI)(CI)",
        )
    };
    let account = own_account_sid()?;
    let remedy = without_links(closed)
        .and_then(|closed| same_in_every_shell(&closed))
        .map_or_else(
            || {
                Remedy::Words(format!(
                    "open the properties of {}, then the Security tab, and let your account have Full control. Windows asks for an administrator",
                    closed.display()
                ))
            },
            |closed| {
                Remedy::Command(format!(
                    "icacls \"{closed}\" /grant \"*{account}:{inheritance}F\" /L"
                ))
            },
        );
    Some(MissingRights {
        file: path.to_path_buf(),
        reason,
        remedy,
    })
}

#[cfg(windows)]
fn own_account_sid() -> Option<String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut account = [0_u64; 32];
    let mut length = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            account.as_mut_ptr().cast(),
            size_of_val(&account) as u32,
            &mut length,
        )
    } == 0
    {
        return None;
    }
    let sid = unsafe { (*account.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    unsafe {
        let length = (0..).take_while(|at| *text.add(*at) != 0).count();
        let written = String::from_utf16(std::slice::from_raw_parts(text, length)).ok();
        LocalFree(text.cast());
        written
    }
}

#[cfg(windows)]
fn without_links(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        return std::fs::canonicalize(path).ok();
    }
    if std::fs::symlink_metadata(path).ok()?.is_symlink() {
        return None;
    }
    let folder = std::fs::canonicalize(path.parent()?).ok()?;
    Some(folder.join(path.file_name()?))
}

#[cfg(windows)]
fn drive_of(components: &mut std::path::Components) -> Option<String> {
    let Some(Component::Prefix(prefix)) = components.next() else {
        return None;
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return None;
    };
    Some(format!("{}:", char::from(drive)))
}

#[cfg(unix)]
fn drive_of(_components: &mut std::path::Components) -> Option<String> {
    Some(String::new())
}

pub fn same_in_every_shell(path: &Path) -> Option<String> {
    let mut components = path.components();
    let mut written = drive_of(&mut components)?;
    if components.next() != Some(Component::RootDir) {
        return None;
    }
    let folders_start = written.len();
    for component in components {
        let Component::Normal(name) = component else {
            return None;
        };
        let name = name.to_str()?;
        if name.ends_with([' ', '.']) || !name.chars().all(is_plain_in_every_shell) {
            return None;
        }
        written.push(MAIN_SEPARATOR);
        written.push_str(name);
    }
    (written.len() > folders_start).then_some(written)
}

fn is_plain_in_every_shell(letter: char) -> bool {
    letter.is_ascii_alphanumeric()
        || matches!(letter, ' ' | '.' | '_' | '-' | '~' | '(' | ')' | '\'')
        || (matches!(letter, '\u{c0}'..='\u{17f}') && letter.is_alphabetic())
}

#[cfg(windows)]
fn is_refused(path: &Path) -> bool {
    !path.is_dir()
        && std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
}

#[cfg(windows)]
fn is_open_in_a_program(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .is_err_and(|error| {
            error.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION.cast_signed())
        })
}

#[cfg(all(test, windows))]
#[path = "rights_tests.rs"]
mod tests;
