use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

const SHORT_NAME_MARK: char = '~';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    volume: u64,
    file: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    Known(Identity),
    Missing,
    Hidden,
}

#[derive(Debug)]
struct Step {
    found: Found,
    name: OsString,
}

impl Step {
    fn may_be(&self, other: &Self) -> bool {
        let is_hidden = self.found == Found::Hidden || other.found == Found::Hidden;
        let is_shortened = |step: &Self| step.name.to_string_lossy().contains(SHORT_NAME_MARK);
        self.name == other.name
            || cfg!(windows) && is_hidden && (is_shortened(self) || is_shortened(other))
    }
}

#[derive(Debug)]
pub struct FolderPlace {
    steps_up: Vec<Step>,
}

impl FolderPlace {
    pub fn of(path: &Path) -> Self {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let steps_up = path
            .ancestors()
            .filter(|step| !step.as_os_str().is_empty())
            .map(|step| Step {
                found: found_at(step),
                name: comparable(step.file_name().map_or(step, Path::new)).into_os_string(),
            })
            .collect();
        Self { steps_up }
    }

    pub fn holds(&self, other: &Self) -> bool {
        self.steps_up.is_empty()
            || (0..other.steps_up.len()).any(|step| self.is_at(&other.steps_up[step..]))
    }

    fn is_at(&self, steps_up: &[Step]) -> bool {
        for (own, other) in self.steps_up.iter().zip(steps_up) {
            if let (Found::Known(own), Found::Known(other)) = (own.found, other.found) {
                return own == other;
            }
            if !own.may_be(other) {
                return false;
            }
        }
        self.steps_up.len() == steps_up.len()
    }
}

fn found_at(path: &Path) -> Found {
    match identity_of(path) {
        Ok(identity) => Found::Known(identity),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
            ) =>
        {
            Found::Missing
        }
        Err(_) => Found::Hidden,
    }
}

pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let stripped = path.to_str().and_then(|s| {
        s.strip_prefix(r"\\?\UNC\")
            .map(|rest| PathBuf::from(format!(r"\\{rest}")))
            .or_else(|| s.strip_prefix(r"\\?\").map(PathBuf::from))
    });
    stripped.unwrap_or(path)
}

pub fn folder_holds(folder: &Path, path: &Path) -> bool {
    FolderPlace::of(folder).holds(&FolderPlace::of(path))
}

pub fn folders_overlap(one: &Path, other: &Path) -> bool {
    let (one, other) = (FolderPlace::of(one), FolderPlace::of(other));
    one.holds(&other) || other.holds(&one)
}

pub fn is_the_same_folder(one: &Path, other: &Path) -> bool {
    let (one, other) = (FolderPlace::of(one), FolderPlace::of(other));
    one.holds(&other) && other.holds(&one)
}

pub fn is_spelled_inside(folder: &Path, path: &Path) -> bool {
    comparable(path).starts_with(comparable(folder))
}

#[cfg(not(windows))]
fn comparable(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(windows)]
fn comparable(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', r"\").to_lowercase();
    match text.strip_prefix(r"\\?\unc\") {
        Some(share) => format!(r"\\{share}").into(),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).into(),
    }
}

#[cfg(unix)]
fn identity_of(path: &Path) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt as _;
    let found = path.symlink_metadata()?;
    Ok(Identity {
        volume: found.dev(),
        file: found.ino().into(),
    })
}

#[cfg(windows)]
fn identity_of(path: &Path) -> io::Result<Identity> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandleEx,
    };
    let opened = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut found: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let read = unsafe {
        GetFileInformationByHandleEx(
            opened.as_raw_handle(),
            FileIdInfo,
            (&raw mut found).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Identity {
        volume: found.VolumeSerialNumber,
        file: u128::from_le_bytes(found.FileId.Identifier),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_holds_what_is_in_it_and_nothing_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder");
        let beside = root.path().join("folder-two");
        for made in [&folder, &beside] {
            std::fs::create_dir(made).unwrap();
        }
        let missing = root.path().join("missing");
        for held in [&folder, &missing] {
            assert!(folder_holds(held, held));
            assert!(folder_holds(held, &held.join("not/yet/there")));
            assert!(folder_holds(root.path(), held));
            assert!(!folder_holds(held, root.path()));
            assert!(!folder_holds(held, &beside));
            assert!(!is_the_same_folder(held, &held.join("inside")));
            assert!(folders_overlap(&held.join("inside"), held));
        }
        assert!(folders_overlap(Path::new(""), &folder));
    }

    #[test]
    fn a_folder_replaced_by_a_link_is_not_what_the_link_leads_to() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let folder = root.path().join("folder");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &folder).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .args([&folder, &outside])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!folder_holds(&folder, &outside));
        assert!(!is_the_same_folder(&folder, &outside));
        assert!(folder_holds(&folder, &folder.join("inside")));
    }

    #[test]
    fn a_folder_that_shows_or_hides_its_identity_between_two_looks_stays_the_same_place() {
        let known = |file| Found::Known(Identity { volume: 1, file });
        let place = |steps: &[(Found, &str)]| FolderPlace {
            steps_up: steps
                .iter()
                .map(|(found, name)| Step {
                    found: *found,
                    name: name.into(),
                })
                .collect(),
        };
        let parent = (known(1), "parent");
        let looks = [known(2), Found::Hidden, Found::Missing];
        for before in looks {
            for after in looks {
                let folder = place(&[(before, "pane"), parent]);
                let inside = place(&[(known(3), "inside"), (after, "pane"), parent]);
                assert!(folder.holds(&inside), "{before:?} then {after:?}");
                assert!(!inside.holds(&folder), "{before:?} then {after:?}");
                let beside = place(&[(known(4), "beside"), parent]);
                assert!(!folder.holds(&beside), "{before:?}");
                let elsewhere = place(&[(after, "pane"), (known(5), "elsewhere")]);
                assert_eq!(
                    folder.holds(&elsewhere),
                    before == known(2) && after == known(2)
                );
            }
        }
        let folder = place(&[(Found::Hidden, "the folder of a pane"), parent]);
        let shortened = place(&[(Found::Hidden, "thefol~1"), parent]);
        assert_eq!(folder.holds(&shortened), cfg!(windows));
    }

    #[cfg(windows)]
    fn short_name(folder: &Path) -> Option<String> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let long: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut short = [0_u16; 512];
        let length = unsafe { GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), 512) } as usize;
        (0 < length && length < short.len()).then(|| String::from_utf16_lossy(&short[..length]))
    }

    #[cfg(windows)]
    #[test]
    fn every_spelling_of_a_folder_names_the_same_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("a long folder name");
        let elsewhere = root.path().join("elsewhere");
        for made in [&folder, &elsewhere] {
            std::fs::create_dir(made).unwrap();
        }
        let text = folder.display().to_string();
        let share = format!(r"\\localhost\{}$\{}", &text[..1], &text[3..]);
        let mut spellings = vec![
            text.to_uppercase(),
            text.replace('\\', "/"),
            format!("{text}. ."),
            format!(r"{text}\inside\.."),
            format!(r"\\?\{text}"),
            folder.canonicalize().unwrap().display().to_string(),
        ];
        spellings.extend(short_name(&folder));
        spellings.extend(Path::new(&share).is_dir().then_some(share));
        for spelling in spellings {
            let spelled = Path::new(&spelling);
            assert!(is_the_same_folder(spelled, &folder), "{spelling}");
            for below in ["not yet there", "Not Yet There/x"] {
                assert!(folder_holds(&folder, &spelled.join(below)), "{spelling}");
                assert!(folder_holds(spelled, &folder.join(below)), "{spelling}");
            }
            assert!(!folder_holds(&elsewhere, spelled), "{spelling}");
            assert!(!folder_holds(spelled, &elsewhere), "{spelling}");
        }
    }
}
