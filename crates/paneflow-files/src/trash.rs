#[cfg(target_os = "macos")]
#[path = "trash/macos.rs"]
mod system;
#[cfg(all(unix, not(target_os = "macos")))]
#[path = "trash/freedesktop.rs"]
mod system;
#[cfg(windows)]
#[path = "trash/windows.rs"]
mod system;

use std::fs;
use std::path::Path;

use crate::local::shown;
use crate::problem::{Problem, Reason};

pub trait Trash: Send + Sync {
    fn take(&self, path: &Path) -> Result<(), Problem>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTrash;

impl Trash for SystemTrash {
    fn take(&self, path: &Path) -> Result<(), Problem> {
        if path.file_name().is_none() {
            return Err(Problem::new(
                Reason::BadPath,
                format!("{} cannot go to the trash", shown(path)),
            ));
        }
        fs::symlink_metadata(path).map_err(|error| Problem::of(&error, &shown(path)))?;
        system::take(path)?;
        if fs::symlink_metadata(path).is_ok() {
            return Err(refused(path, "it is still there"));
        }
        Ok(())
    }
}

fn refused(path: &Path, why: &str) -> Problem {
    Problem::new(
        Reason::Unsupported,
        format!(
            "{} was not deleted, because it cannot go to the trash: {why}",
            shown(path)
        ),
    )
}
