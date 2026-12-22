use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    volume: u64,
    file: u128,
}

#[derive(Debug)]
struct Step {
    identity: Option<Identity>,
    name: OsString,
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
                identity: identity_of(step),
                name: comparable(step.file_name().map_or(step, Path::new)).into_os_string(),
            })
            .collect();
        Self { steps_up }
    }

    pub fn holds(&self, other: &Self) -> bool {
        self.steps_up.is_empty()
            || (0..other.steps_up.len()).any(|step| other.known_from(step).eq(self.known_from(0)))
    }

    fn known_from(&self, step: usize) -> impl Iterator<Item = Result<Identity, &OsString>> {
        let mut is_known = false;
        self.steps_up[step..].iter().map_while(move |step| {
            if is_known {
                return None;
            }
            is_known = step.identity.is_some();
            Some(step.identity.ok_or(&step.name))
        })
    }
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
fn identity_of(path: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt as _;
    let found = path.symlink_metadata().ok()?;
    Some(Identity {
        volume: found.dev(),
        file: found.ino().into(),
    })
}

#[cfg(windows)]
fn identity_of(path: &Path) -> Option<Identity> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandleEx,
    };
    let opened = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut found: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let read = unsafe {
        GetFileInformationByHandleEx(
            opened.as_raw_handle(),
            FileIdInfo,
            (&raw mut found).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    (read != 0).then(|| Identity {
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
