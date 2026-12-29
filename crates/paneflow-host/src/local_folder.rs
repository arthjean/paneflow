use std::path::{Path, PathBuf};

const MOST_LINKS: usize = 40;

struct Named {
    root: Option<PathBuf>,
    names: Vec<String>,
}

pub(crate) fn existing(text: &str) -> Option<PathBuf> {
    let Named { root, names } = platform::plain(text)?;
    let root = root?;
    if names.iter().any(|name| name == "..") {
        return None;
    }
    let folder: PathBuf = std::iter::once(root.clone())
        .chain(names.iter().map(PathBuf::from))
        .collect();
    (links_stay_here(root, names) && folder.is_dir()).then_some(folder)
}

fn links_stay_here(root: PathBuf, names: Vec<String>) -> bool {
    let mut at = root;
    let mut ahead: Vec<String> = names.into_iter().rev().collect();
    let mut links = 0;
    while let Some(name) = ahead.pop() {
        if name == ".." {
            at.pop();
            continue;
        }
        let next = at.join(&name);
        if !platform::is_local(&next) {
            return false;
        }
        let Ok(target) = std::fs::read_link(&next) else {
            at = next;
            continue;
        };
        links += 1;
        let Some(target) = target.to_str().and_then(platform::plain) else {
            return false;
        };
        if links > MOST_LINKS {
            return false;
        }
        if let Some(root) = target.root {
            at = root;
        }
        ahead.extend(target.names.into_iter().rev());
    }
    true
}

#[cfg(unix)]
mod platform {
    use super::{Named, Path, PathBuf};

    const ELSEWHERE: [&str; 6] = ["/dev", "/proc", "/sys", "/net", "/afs", "/Network"];

    pub(super) fn plain(text: &str) -> Option<Named> {
        if text.starts_with("//") {
            return None;
        }
        Some(Named {
            root: text.starts_with('/').then(|| PathBuf::from("/")),
            names: text
                .split('/')
                .filter(|name| !matches!(*name, "" | "."))
                .map(str::to_owned)
                .collect(),
        })
    }

    pub(super) fn is_local(path: &Path) -> bool {
        !ELSEWHERE.iter().any(|root| path.starts_with(root))
    }
}

#[cfg(windows)]
mod platform {
    use super::{Named, Path, PathBuf};
    use std::path::{Component, Prefix};

    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    const LOCAL_DRIVES: std::ops::RangeInclusive<u32> = 2..=3;
    const DISC_OR_MEMORY: std::ops::RangeInclusive<u32> = 5..=6;

    pub(super) fn plain(text: &str) -> Option<Named> {
        let (drive, rest) = match text.as_bytes() {
            [letter, b':', ..] if letter.is_ascii_alphabetic() => {
                (Some(char::from(*letter)), &text[2..])
            }
            _ => (None, text),
        };
        let is_separator = |letter| matches!(letter, '\\' | '/');
        let rooted = rest.starts_with(is_separator);
        if rest.chars().take(2).filter(|&c| is_separator(c)).count() == 2
            || (drive.is_some() && !rooted)
        {
            return None;
        }
        let root = if rooted {
            Some(local_root(drive.or_else(drive_of_the_account)?)?)
        } else {
            None
        };
        let names: Vec<String> = rest
            .split(is_separator)
            .filter(|name| !matches!(*name, "" | "."))
            .map(str::to_owned)
            .collect();
        names
            .iter()
            .all(|name| name == ".." || paneflow_files::windows_refuses(name).is_none())
            .then_some(Named { root, names })
    }

    pub(super) fn is_local(_path: &Path) -> bool {
        true
    }

    fn local_root(drive: char) -> Option<PathBuf> {
        let root = format!("{drive}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        (LOCAL_DRIVES.contains(&kind) || DISC_OR_MEMORY.contains(&kind)).then(|| root.into())
    }

    fn drive_of_the_account() -> Option<char> {
        let home = std::env::home_dir()?;
        match home.components().next()? {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) => Some(char::from(letter)),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(folder: &Path) -> String {
        folder.to_str().unwrap().to_owned()
    }

    #[test]
    fn a_folder_that_exists_here_is_found_and_a_file_or_a_missing_one_is_not() {
        let folder = tempfile::tempdir().unwrap();
        let folder = paneflow_launch::cwd::strip_verbatim_prefix(
            std::fs::canonicalize(folder.path()).unwrap(),
        );
        let file = folder.join("file");
        std::fs::write(&file, "").unwrap();
        assert_eq!(existing(&text(&folder)), Some(folder.clone()));
        assert_eq!(existing(&text(&file)), None);
        assert_eq!(existing(&text(&folder.join("missing"))), None);
        assert_eq!(existing(&format!("{}/../", text(&folder))), None);
        assert_eq!(existing("relative"), None);
        assert_eq!(existing(""), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_text_that_could_reach_a_share_or_a_device_is_refused_before_it_is_tried() {
        for text in [
            r"\\192.0.2.1\share",
            "//192.0.2.1/share",
            r"\/192.0.2.1\share",
            r"/\192.0.2.1/share",
            r"\\?\UNC\192.0.2.1\share",
            "//?/UNC/192.0.2.1/share",
            r"\\?\C:\Windows",
            r"\\.\C:\Windows",
            r"\\.\UNC\192.0.2.1\share",
            r"\\.\pipe",
            r"\??\C:\Windows",
            r"\??\UNC\192.0.2.1\share",
            r"C:\\192.0.2.1\share",
            r"C:Windows",
            r"C:\Windows\..\Windows",
            r"C:\Windows:stream",
            r"C:\NUL",
            r"C:\Windows\con.txt",
            r"C:\Windows\COM1 .d",
            "file://192.0.2.1/share",
        ] {
            let tried = platform::plain(text)
                .is_some_and(|named| named.root.is_some() && !named.names.contains(&"..".into()));
            assert!(!tried, "{text}");
            assert_eq!(existing(text), None, "{text}");
        }
        assert_eq!(existing(r"C:\Windows"), Some(r"C:\Windows".into()));
        assert_eq!(existing("C:/Windows"), Some(r"C:\Windows".into()));
        assert_eq!(existing("/Windows"), Some(r"C:\Windows".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_text_that_could_reach_a_share_or_a_device_is_refused_before_it_is_tried() {
        for text in [
            "//192.0.2.1/share",
            "/net/192.0.2.1/share",
            "/./net/192.0.2.1",
            "/tmp/../net/192.0.2.1",
            "/afs/example",
            "/dev",
            "/dev/fd",
            "/proc/self/cwd",
            "/sys",
        ] {
            assert_eq!(existing(text), None, "{text}");
        }
        assert_eq!(existing("/"), Some("/".into()));
    }

    #[test]
    fn a_link_is_followed_only_while_it_stays_on_this_computer() {
        let folder = tempfile::tempdir().unwrap();
        let folder = paneflow_launch::cwd::strip_verbatim_prefix(
            std::fs::canonicalize(folder.path()).unwrap(),
        );
        std::fs::create_dir_all(folder.join("real/inner")).unwrap();
        let link = |target: &str, name: &str| {
            let at = folder.join(name);
            #[cfg(unix)]
            return std::os::unix::fs::symlink(target, at).is_ok();
            #[cfg(windows)]
            return std::os::windows::fs::symlink_dir(target, at).is_ok();
        };
        let share = if cfg!(windows) {
            r"\\192.0.2.1\share"
        } else {
            "/net/192.0.2.1"
        };
        if !link(share, "share") {
            eprintln!("this account cannot make links");
            return;
        }
        assert!(link("share", "to_share"));
        assert!(link(&text(&folder.join("real")), "whole"));
        assert!(link("inner", "real/beside"));
        assert!(link("loop", "loop"));
        for name in ["share", "to_share", "loop"] {
            assert_eq!(existing(&text(&folder.join(name))), None, "{name}");
        }
        for name in ["whole", "real/beside"] {
            let at = folder.join(name);
            assert_eq!(
                existing(&text(&at)).as_deref(),
                Some(at.as_path()),
                "{name}"
            );
        }
        assert!(existing(&text(&folder.join("whole").join("beside"))).is_some());
    }
}
