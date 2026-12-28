use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::{HOME_ENV, StateHome, state_home_of_the_environment, state_home_of_this_process};

const EXAMPLE: &str = if cfg!(windows) {
    r"C:\Users\you\paneflow-home"
} else if cfg!(target_os = "macos") {
    "/Users/you/paneflow-home"
} else {
    "/home/you/paneflow-home"
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedHome {
    value: OsString,
    reason: String,
}

impl RefusedHome {
    fn new(value: impl Into<OsString>, reason: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            reason: reason.into(),
        }
    }

    pub(crate) fn not_absolute(value: OsString) -> Self {
        Self::new(value, "which is not a full path")
    }
}

impl std::fmt::Display for RefusedHome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{HOME_ENV} is \"{}\", {}. Set it to the full path of a folder, such as {EXAMPLE}, or unset it to use the default folder.",
            Path::new(&self.value).display(),
            self.reason
        )
    }
}

impl std::error::Error for RefusedHome {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoStateHome {
    Refused(RefusedHome),
    NoUserHome,
}

impl std::fmt::Display for NoStateHome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refused) => refused.fmt(formatter),
            Self::NoUserHome => write!(
                formatter,
                "cannot resolve the Paneflow state home; set {HOME_ENV}"
            ),
        }
    }
}

impl std::error::Error for NoStateHome {}

impl From<NoStateHome> for String {
    fn from(error: NoStateHome) -> Self {
        error.to_string()
    }
}

pub fn state_home() -> Result<PathBuf, NoStateHome> {
    state_home_of_this_process().map(|home| home.path)
}

pub fn refused_home() -> Option<RefusedHome> {
    match state_home_of_the_environment() {
        Ok(home) => refused_folder(&home),
        Err(NoStateHome::Refused(refused)) => Some(refused),
        Err(NoStateHome::NoUserHome) => None,
    }
}

pub fn refused_after(home: &Path, failure: impl std::fmt::Display) -> Option<RefusedHome> {
    let home = state_home_of_the_environment()
        .ok()
        .filter(|asked| asked.path == home)?;
    refused_folder(&home).or_else(|| {
        let unmade = home.requested
            && std::fs::metadata(&home.path)
                .is_err_and(|error| error.kind() != ErrorKind::PermissionDenied);
        unmade.then(|| {
            RefusedHome::new(
                &home.path,
                format!("but no folder can be made there: {failure}"),
            )
        })
    })
}

fn refused_folder(home: &StateHome) -> Option<RefusedHome> {
    if !home.requested {
        return None;
    }
    for folder in home.path.ancestors() {
        match std::fs::metadata(folder) {
            Ok(found) if found.is_dir() => return None,
            Ok(_) => {
                return Some(RefusedHome::new(
                    &home.path,
                    if folder == home.path {
                        "which is a file".to_string()
                    } else {
                        format!("but {} is a file", folder.display())
                    },
                ));
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return None,
        }
    }
    Some(RefusedHome::new(&home.path, out_of_reach(&home.path)))
}

fn out_of_reach(home: &Path) -> &'static str {
    let Some(Component::Prefix(prefix)) = home.components().next() else {
        return "which cannot be reached";
    };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => {
            "which is on a network share that cannot be reached"
        }
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {
            "which is on a drive that is missing or not connected"
        }
        _ => "which cannot be reached",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked_for(path: &Path) -> StateHome {
        StateHome {
            path: path.to_path_buf(),
            requested: true,
        }
    }

    #[test]
    fn a_home_that_is_a_folder_or_can_become_one_is_accepted() {
        let folder = tempfile::tempdir().expect("tempdir");
        for home in [
            folder.path().to_path_buf(),
            folder.path().join("new"),
            folder.path().join("new").join("deeper"),
        ] {
            assert_eq!(refused_folder(&asked_for(&home)), None);
            assert!(!folder.path().join("new").exists(), "the check wrote");
        }
    }

    #[test]
    fn a_home_that_is_a_file_or_lies_under_one_is_refused_with_its_value() {
        let folder = tempfile::tempdir().expect("tempdir");
        let file = folder.path().join("notes.txt");
        std::fs::write(&file, "mine").expect("file");
        for home in [file.clone(), file.join("home")] {
            let refused = refused_folder(&asked_for(&home)).expect("refused");
            let said = refused.to_string();
            assert!(
                said.contains(&format!("{HOME_ENV} is \"{}\"", home.display())),
                "{said}"
            );
            assert!(said.contains("is a file"), "{said}");
            assert!(said.contains(EXAMPLE), "{said}");
        }
        assert_eq!(std::fs::read_to_string(&file).expect("kept"), "mine");
        assert_eq!(
            refused_folder(&StateHome {
                path: file,
                requested: false,
            }),
            None,
            "the default home keeps its own errors"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_home_on_a_missing_drive_is_refused() {
        let missing = ('D'..='Z')
            .map(|letter| PathBuf::from(format!(r"{letter}:\")))
            .find(|root| {
                std::fs::metadata(root).is_err_and(|error| error.kind() == ErrorKind::NotFound)
            })
            .expect("a free drive letter");
        let refused = refused_folder(&asked_for(&missing.join("home"))).expect("refused");
        assert!(
            refused
                .to_string()
                .contains("which is on a drive that is missing or not connected"),
            "{refused}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_home_on_a_network_share_out_of_reach_is_refused_as_a_share() {
        for home in [
            r"\\localhost\paneflow-no-such-share\home",
            r"\\?\UNC\localhost\paneflow-no-such-share\home",
        ] {
            let refused = refused_folder(&asked_for(Path::new(home))).expect("refused");
            let said = refused.to_string();
            assert!(said.contains(home), "{said}");
            assert!(
                said.contains("which is on a network share that cannot be reached"),
                "{said}"
            );
        }
    }
}
