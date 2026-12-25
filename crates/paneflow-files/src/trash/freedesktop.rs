use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use paneflow_home::held::Folder;

use super::refused;
use crate::problem::Problem;

const STICKY: u32 = 0o1000;
const TRIES: u32 = 10_000;

struct Bin {
    folder: PathBuf,
    names_from: PathBuf,
}

fn device(path: &Path) -> io::Result<u64> {
    fs::symlink_metadata(path).map(|told| told.dev())
}

fn home_bin() -> Option<PathBuf> {
    let set = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let data = set("XDG_DATA_HOME").or_else(|| Some(set("HOME")?.join(".local/share")))?;
    Some(data.join("Trash"))
}

fn own_folder(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        made => return made,
    }
    let told = fs::symlink_metadata(path)?;
    if told.is_dir() && told.uid() == unsafe { libc::geteuid() } {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is not a folder of this account", path.display()),
    ))
}

fn top_of(folder: &Path, on: u64) -> PathBuf {
    let mut top = folder;
    while let Some(above) = top.parent() {
        if device(above).ok() != Some(on) {
            break;
        }
        top = above;
    }
    top.to_path_buf()
}

fn bin_for(folder: &Path, on: u64, home: Option<PathBuf>) -> io::Result<Bin> {
    if let Some(home) = home {
        if let Some(data) = home.parent() {
            fs::create_dir_all(data)?;
        }
        own_folder(&home)?;
        if device(&home)? == on {
            return Ok(Bin {
                folder: home,
                names_from: PathBuf::from("/"),
            });
        }
    }
    let top = top_of(folder, on);
    let user = unsafe { libc::geteuid() };
    let shared = top.join(".Trash");
    let is_safe = fs::symlink_metadata(&shared)
        .is_ok_and(|told| told.is_dir() && told.permissions().mode() & STICKY != 0);
    let shared = shared.join(user.to_string());
    let bin = if is_safe && own_folder(&shared).is_ok() {
        shared
    } else {
        let alone = top.join(format!(".Trash-{user}"));
        own_folder(&alone)?;
        alone
    };
    Ok(Bin {
        folder: bin,
        names_from: top,
    })
}

fn encoded(path: &Path) -> String {
    let mut text = String::new();
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(byte) {
            text.push(char::from(*byte));
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

fn held(folder: &Path) -> io::Result<Folder> {
    let (Some(above), Some(name)) = (folder.parent(), folder.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    Folder::led_to(above)?.folder(name)
}

fn move_into(bin: &Bin, from: &Folder, name: &OsStr) -> io::Result<()> {
    let folder = held(&bin.folder)?;
    let inside = |name: &str| {
        own_folder(&bin.folder.join(name))?;
        folder.folder(OsStr::new(name))
    };
    let (files, notes) = (inside("files")?, inside("info")?);
    let path = from.path().join(name);
    let told_as = if bin.names_from == Path::new("/") {
        &path
    } else {
        path.strip_prefix(&bin.names_from).unwrap_or(&path)
    };
    let text = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        encoded(told_as),
        jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S")
    );
    for number in 1..=TRIES {
        let mut kept = name.to_owned();
        if number > 1 {
            kept.push(format!(".{number}"));
        }
        let mut told = kept.clone();
        told.push(".trashinfo");
        let note = match notes.new_private_file_holding(&told, text.as_bytes()) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            made => made?,
        };
        match from.move_to(name, &files, &kept, false) {
            Ok(()) => return Ok(()),
            Err(error) => {
                notes.discard(&note)?;
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn take_to(path: &Path, home: Option<PathBuf>) -> io::Result<()> {
    let folder = fs::canonicalize(path.parent().unwrap_or(Path::new("/")))?;
    let name = path.file_name().unwrap_or_default();
    let bin = bin_for(&folder, device(&folder.join(name))?, home)?;
    let from = Folder::to_write_in(&folder)?.ok_or(io::ErrorKind::NotFound)?;
    move_into(&bin, &from, name)
}

pub(super) fn take(path: &Path) -> Result<(), Problem> {
    take_to(path, home_bin()).map_err(|error| refused(path, &error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trashed_file_can_be_put_back_and_two_of_one_name_are_both_kept() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let bin = root.join("data/Trash");
        let file = root.join("a é%.txt");
        for content in ["one", "two"] {
            fs::write(&file, content).unwrap();
            take_to(&file, Some(bin.clone())).unwrap();
            assert!(!file.exists());
        }
        let kept = |name: &str| fs::read_to_string(bin.join(name)).unwrap();
        assert_eq!(kept("files/a é%.txt"), "one");
        assert_eq!(kept("files/a é%.txt.2"), "two");
        let note = kept("info/a é%.txt.2.trashinfo");
        let path = format!("Path={}/a%20%C3%A9%25.txt\n", encoded(&root));
        assert!(
            note.starts_with("[Trash Info]\n") && note.contains(&path),
            "{note}"
        );
    }

    #[test]
    fn a_link_goes_to_the_trash_and_what_it_leads_to_stays() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        fs::create_dir(root.join("kept")).unwrap();
        fs::write(root.join("kept/file"), "x").unwrap();
        std::os::unix::fs::symlink("kept", root.join("link")).unwrap();
        take_to(&root.join("link"), Some(root.join("Trash"))).unwrap();
        assert!(root.join("kept/file").exists());
        assert!(root.join("Trash/files/link").is_symlink());
    }

    #[test]
    fn a_trash_that_cannot_be_used_keeps_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(folder.path()).unwrap();
        let file = root.join("file");
        fs::write(&file, "x").unwrap();
        fs::write(root.join("Trash"), "not a folder").unwrap();
        take_to(&file, Some(root.join("Trash"))).unwrap_err();
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real/files"), "not a folder").unwrap();
        take_to(&file, Some(root.join("real"))).unwrap_err();
        assert_eq!(fs::read_to_string(&file).unwrap(), "x");
    }
}
