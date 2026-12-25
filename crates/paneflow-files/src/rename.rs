use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_home::held::Folder;
use serde::{Deserialize, Serialize};

use crate::local::shown;
use crate::names::check_name;
use crate::problem::{Problem, Reason};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum New {
    File,
    Folder,
}

pub(crate) fn while_it_is_held<T>(mut ask: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut pause = Duration::from_millis(10);
    loop {
        match ask() {
            Err(error)
                if cfg!(windows)
                    && matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
                    )
                    && pause < Duration::from_millis(500) =>
            {
                std::thread::sleep(pause);
                pause *= 2;
            }
            answer => return answer,
        }
    }
}

fn holding(path: &Path) -> Result<(Folder, &OsStr), Problem> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Problem::new(
            Reason::BadPath,
            format!("{} has no name", shown(path)),
        ));
    };
    if cfg!(windows) && name.to_string_lossy().contains(':') {
        return Err(Problem::new(
            Reason::BadName,
            format!("{} names a stream of a file", shown(path)),
        ));
    }
    Folder::led_to(folder)
        .map(|folder| (folder, name))
        .map_err(|error| Problem::of(&error, &shown(path)))
}

pub fn rename(path: &Path, name: &str) -> Result<PathBuf, Problem> {
    check_name(name)?;
    let (folder, before) = holding(path)?;
    let refused = |error: &io::Error| Problem::of(error, &shown(path));
    if folder
        .kind_of(before)
        .map_err(|error| refused(&error))?
        .is_none()
    {
        return Err(refused(&io::ErrorKind::NotFound.into()));
    }
    let to = path.with_file_name(name);
    if before == name {
        return Ok(to);
    }
    let name = OsStr::new(name);
    let moved = while_it_is_held(|| folder.move_to(before, &folder, name, false));
    match moved {
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && before.to_string_lossy().to_lowercase()
                    == name.to_string_lossy().to_lowercase()
                && folder.are_one(before, name).unwrap_or(false) =>
        {
            folder.move_to(before, &folder, name, true)
        }
        moved => moved,
    }
    .map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => taken(&to),
        _ => refused(&error),
    })?;
    Ok(to)
}

fn taken(path: &Path) -> Problem {
    Problem::new(Reason::Exists, format!("{} already exists", shown(path)))
}

pub fn create(path: &Path, new: New) -> Result<(), Problem> {
    let Some(name) = path.file_name() else {
        return Err(taken(path));
    };
    let Some(name) = name.to_str() else {
        return Err(Problem::new(
            Reason::BadName,
            format!("{} is not UTF-8", shown(path)),
        ));
    };
    check_name(name)?;
    let (folder, name) = holding(path)?;
    match new {
        New::Folder => folder.new_folder(name).map(drop),
        New::File => folder.new_file(name, b"").map(drop),
    }
    .map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => taken(path),
        _ => Problem::of(&error, &shown(path)),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::local::exact;

    #[test]
    fn a_name_that_is_taken_is_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let root = exact(folder.path()).unwrap();
        create(&root.join("a"), New::File).unwrap();
        create(&root.join("b"), New::Folder).unwrap();
        fs::write(root.join("a"), "kept").unwrap();
        fs::write(root.join("c"), "other").unwrap();
        for new in [New::File, New::Folder] {
            for name in ["a", "b"] {
                let refused = create(&root.join(name), new).unwrap_err();
                assert_eq!(refused.reason, Reason::Exists, "{refused}");
            }
        }
        for (from, to) in [("c", "a"), ("c", "b"), ("b", "a"), ("b", "c")] {
            let refused = rename(&root.join(from), to).unwrap_err();
            assert_eq!(refused.reason, Reason::Exists, "{from} to {to}: {refused}");
        }
        assert_eq!(fs::read(root.join("a")).unwrap(), b"kept");
        assert_eq!(fs::read(root.join("c")).unwrap(), b"other");
        assert!(root.join("b").is_dir());

        for name in ["../d", "", ".."] {
            assert_eq!(
                rename(&root.join("a"), name).unwrap_err().reason,
                Reason::BadName
            );
        }
        let gone = rename(&root.join("gone"), "d").unwrap_err();
        assert_eq!(gone.reason, Reason::NotFound);
        assert_eq!(rename(&root.join("a"), "a").unwrap(), root.join("a"));
        rename(&root.join("a"), "A").unwrap();
        rename(&root.join("b"), "été 日本").unwrap();
        let mut names: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["A", "c", "été 日本"]);
        assert_eq!(fs::read(root.join("A")).unwrap(), b"kept");
    }
}
