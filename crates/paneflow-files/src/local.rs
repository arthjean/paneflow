use std::path::{Path, PathBuf};

use paneflow_home::held::Folder;

use crate::problem::{Problem, Reason};

pub fn asks_for_a_folder(given: &str) -> bool {
    given.ends_with('/') || (cfg!(windows) && given.ends_with('\\'))
}

fn after_the_tilde(given: &str) -> Option<&str> {
    let rest = given.strip_prefix('~')?;
    if rest.is_empty() {
        return Some(rest);
    }
    let rest = rest
        .strip_prefix('/')
        .or_else(|| rest.strip_prefix('\\').filter(|_| cfg!(windows)))?;
    Some(rest.trim_start_matches(|letter| letter == '/' || (cfg!(windows) && letter == '\\')))
}

pub fn resolve(base: &Path, home: &Path, given: &str) -> Result<PathBuf, Problem> {
    if given.contains('\0') {
        return Err(Problem::new(Reason::BadPath, "a path cannot hold a NUL"));
    }
    let joined = match after_the_tilde(given) {
        Some("") => home.to_path_buf(),
        Some(rest) => home.join(rest),
        None if given.is_empty() => base.to_path_buf(),
        None => base.join(given),
    };
    exact(&joined)
}

#[cfg(not(windows))]
pub(crate) fn exact(path: &Path) -> Result<PathBuf, Problem> {
    if !path.is_absolute() {
        return Err(Problem::new(
            Reason::BadPath,
            format!("{} is not an absolute path", path.display()),
        ));
    }
    Ok(path.components().collect())
}

#[cfg(windows)]
pub(crate) fn exact(path: &Path) -> Result<PathBuf, Problem> {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};

    let refuse = |why: &str| {
        Err(Problem::new(
            Reason::BadPath,
            format!("{} {why}", path.display()),
        ))
    };
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return refuse("is not an absolute path");
    };
    let mut exact = OsString::from(r"\\?\");
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            if !path.is_absolute() {
                return refuse("is not an absolute path");
            }
            exact.push(format!("{}:", char::from(letter).to_ascii_uppercase()));
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            exact.push(r"UNC\");
            exact.push(server);
            exact.push(r"\");
            exact.push(share);
        }
        Prefix::Verbatim(volume) => exact.push(volume),
        Prefix::DeviceNS(_) => return refuse("is a device, not a file"),
    }
    let mut names = Vec::new();
    for component in components {
        match component {
            Component::Normal(name) => names.push(name),
            Component::ParentDir => {
                names.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
        }
    }
    if names.is_empty() {
        exact.push(r"\");
    }
    for name in names {
        exact.push(r"\");
        exact.push(name);
    }
    Ok(exact.into())
}

pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{share}");
        }
        if let Some(plain) = text.strip_prefix(r"\\?\")
            && plain.as_bytes().get(1) == Some(&b':')
        {
            return plain.to_string();
        }
    }
    text.into_owned()
}

pub(crate) fn opened(path: &Path) -> Result<Folder, Problem> {
    let real = folder_named(path)?;
    match Folder::to_write_in(&real) {
        Ok(Some(folder)) => Ok(folder),
        Ok(None) => Err(Problem::new(
            Reason::Changed,
            format!("{} changed while it was opened", shown(path)),
        )),
        Err(error) => Err(Problem::of(&error, &shown(path))),
    }
}

pub fn folder_named(path: &Path) -> Result<PathBuf, Problem> {
    let real = std::fs::canonicalize(path).map_err(|error| Problem::of(&error, &shown(path)))?;
    if real.is_dir() {
        return Ok(real);
    }
    Err(Problem::new(
        Reason::BadPath,
        format!("{} is not a folder", shown(path)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_windows_path_keeps_every_name_as_it_was_given() {
        let resolved = |given: &str| {
            resolve(Path::new(r"D:\work"), Path::new(r"C:\Users\me"), given)
                .map(|path| path.display().to_string())
        };
        for (given, expected) in [
            ("", r"\\?\D:\work"),
            ("a/b", r"\\?\D:\work\a\b"),
            (r"..\x", r"\\?\D:\x"),
            (r"..\..\..\x", r"\\?\D:\x"),
            ("~", r"\\?\C:\Users\me"),
            (r"~\docs", r"\\?\C:\Users\me\docs"),
            ("~//docs", r"\\?\C:\Users\me\docs"),
            ("~other", r"\\?\D:\work\~other"),
            ("c:/data/dot.", r"\\?\C:\data\dot."),
            (r"\data", r"\\?\D:\data"),
            ("C:/", r"\\?\C:\"),
            (r"\\server\share\a", r"\\?\UNC\server\share\a"),
            (r"\\?\C:\a", r"\\?\C:\a"),
        ] {
            assert_eq!(resolved(given).unwrap(), expected, "{given}");
        }
        for given in [r"\\.\PhysicalDrive0", "C:here", "a\0b"] {
            assert_eq!(resolved(given).unwrap_err().reason, Reason::BadPath);
        }
        assert_eq!(
            shown(Path::new(r"\\?\UNC\server\share\a")),
            r"\\server\share\a"
        );
        assert_eq!(shown(Path::new(r"\\?\C:\a")), r"C:\a");
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_path_starts_from_the_folder_or_the_home() {
        let resolved = |given: &str| resolve(Path::new("/work"), Path::new("/home/me"), given);
        for (given, expected) in [
            ("", "/work"),
            ("a/b/", "/work/a/b"),
            ("../x", "/work/../x"),
            ("~", "/home/me"),
            ("~//docs", "/home/me/docs"),
            ("~other", "/work/~other"),
            (r"~\docs", r"/work/~\docs"),
            ("/data", "/data"),
        ] {
            assert_eq!(resolved(given).unwrap(), Path::new(expected), "{given}");
        }
        assert!(resolve(Path::new("here"), Path::new("/"), "a").is_err());
    }
}
