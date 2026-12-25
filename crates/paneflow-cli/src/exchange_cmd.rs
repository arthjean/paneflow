use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use super::{CliError, EXIT_OK};

pub(super) fn run(one: &Path, other: &Path) -> Result<i32, CliError> {
    exchange(one, other).map_err(|error| {
        CliError::runtime(format!(
            "cannot exchange {} and {}: {error}",
            one.display(),
            other.display()
        ))
    })?;
    Ok(EXIT_OK)
}

fn exchange(one: &Path, other: &Path) -> io::Result<()> {
    let one = CString::new(one.as_os_str().as_bytes())?;
    let other = CString::new(other.as_os_str().as_bytes())?;
    let exchanged = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            one.as_ptr(),
            libc::AT_FDCWD,
            other.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if exchanged == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_folders_trade_places_and_a_missing_one_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let (old, new) = (root.path().join("old"), root.path().join("new"));
        for (folder, text) in [(&old, "old"), (&new, "new")] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("version"), text).unwrap();
        }
        exchange(&new, &old).unwrap();
        assert_eq!(std::fs::read_to_string(old.join("version")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(new.join("version")).unwrap(), "old");
        assert!(exchange(&root.path().join("missing"), &old).is_err());
        assert_eq!(std::fs::read_to_string(old.join("version")).unwrap(), "new");
    }
}
