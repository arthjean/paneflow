use std::collections::BinaryHeap;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::path::Path;

use crate::archive::Stamp;
use crate::local::shown;
use crate::problem::Problem;

const LISTED: usize = 256;
const BEFORE_THE_REST: char = '/';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListedKind {
    File,
    Folder,
    Link,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub name_is_exact: bool,
    pub kind: ListedKind,
    pub size: u64,
    pub modified: Option<Stamp>,
    pub target: Option<String>,
    pub leads_to_a_folder: bool,
    pub hidden: bool,
    pub read_only: bool,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Listed>,
    pub total: usize,
    pub next: Option<String>,
}

#[cfg(windows)]
fn is_hidden(told: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const HIDDEN: u32 = 2;
    told.file_attributes() & HIDDEN != 0
}

#[cfg(not(windows))]
const fn is_hidden(_: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn mode_of(told: &Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;

    Some(told.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
const fn mode_of(_: &Metadata) -> Option<u32> {
    None
}

fn listed(path: &Path, name: String, name_is_exact: bool) -> Option<Listed> {
    let told = fs::symlink_metadata(path).ok()?;
    let kind = if told.is_symlink() {
        ListedKind::Link
    } else if told.is_dir() {
        ListedKind::Folder
    } else if told.is_file() {
        ListedKind::File
    } else {
        ListedKind::Other
    };
    let is_link = kind == ListedKind::Link;
    Some(Listed {
        hidden: name.starts_with('.') || is_hidden(&told),
        name,
        name_is_exact,
        kind,
        size: if kind == ListedKind::File {
            told.len()
        } else {
            0
        },
        modified: told.modified().ok().map(Stamp::of),
        target: is_link
            .then(|| fs::read_link(path).ok())
            .flatten()
            .map(|target| shown(&target)),
        leads_to_a_folder: is_link && fs::metadata(path).is_ok_and(|target| target.is_dir()),
        read_only: told.permissions().readonly(),
        mode: mode_of(&told),
    })
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    text: String,
    exact: OsString,
}

impl Name {
    fn rest(&self) -> String {
        let bytes = self.exact.as_encoded_bytes().iter();
        bytes.map(|byte| format!("{byte:02x}")).collect()
    }

    fn cursor(&self) -> String {
        if self.text.contains(char::REPLACEMENT_CHARACTER) {
            format!("{}{BEFORE_THE_REST}{}", self.text, self.rest())
        } else {
            self.text.clone()
        }
    }

    fn comes_after(&self, cursor: &str) -> bool {
        let (text, rest) = cursor
            .split_once(BEFORE_THE_REST)
            .map_or((cursor, None), |(text, rest)| (text, Some(rest)));
        match self.text.as_str().cmp(text) {
            std::cmp::Ordering::Equal => rest.is_some_and(|rest| self.rest().as_str() > rest),
            order => order.is_gt(),
        }
    }
}

pub fn list(
    folder: &Path,
    after: Option<&str>,
    most: usize,
    most_text: usize,
) -> Result<Listing, Problem> {
    let refused = |error: &std::io::Error| Problem::of(error, &shown(folder));
    let most = most.min(most_text / LISTED).max(1);
    let mut first = BinaryHeap::new();
    let mut total = 0;
    for entry in fs::read_dir(folder).map_err(|error| refused(&error))? {
        let exact = entry.map_err(|error| refused(&error))?.file_name();
        total += 1;
        let name = Name {
            text: exact.to_string_lossy().into_owned(),
            exact,
        };
        if after.is_some_and(|after| !name.comes_after(after)) {
            continue;
        }
        if first.len() <= most {
            first.push(name);
        } else if let Some(mut last) = first.peek_mut()
            && name < *last
        {
            *last = name;
        }
    }
    let mut entries: Vec<Listed> = Vec::new();
    let mut size = 0;
    let mut before: Option<Name> = None;
    let mut next = None;
    for (at, name) in first.into_sorted_vec().into_iter().enumerate() {
        let is_exact = name.exact.to_str().is_some();
        let entry = listed(&folder.join(&name.exact), name.text.clone(), is_exact);
        let target = entry.as_ref().and_then(|entry| entry.target.as_ref());
        size += LISTED + name.text.len() + target.map_or(0, String::len);
        if at == most || (size > most_text && !entries.is_empty()) {
            next = before.map(|before| before.cursor());
            break;
        }
        entries.extend(entry);
        before = Some(name);
    }
    Ok(Listing {
        entries,
        total,
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_page(folder: &Path, total: usize) -> Vec<Listed> {
        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let page = list(folder, after.as_deref(), 10, 9999).unwrap();
            assert_eq!(page.total, total);
            assert!(page.entries.len() <= 10);
            seen.extend(page.entries);
            after = page.next;
            if after.is_none() {
                return seen;
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_look_the_same_do_not_make_a_page_longer() {
        use std::os::unix::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        for byte in 128..=255 {
            fs::write(folder.path().join(OsString::from_vec(vec![byte])), "").unwrap();
        }
        fs::write(folder.path().join("\u{fffd}"), "").unwrap();
        let seen = every_page(folder.path(), 129);
        assert_eq!(seen.len(), 129);
        assert!(seen.iter().all(|entry| entry.name == "\u{fffd}"));
        assert_eq!(seen.iter().filter(|entry| entry.name_is_exact).count(), 1);
    }

    #[test]
    fn a_folder_is_read_in_pages_that_miss_and_repeat_nothing() {
        let folder = tempfile::tempdir().unwrap();
        for index in 0..25 {
            fs::write(folder.path().join(format!("f{index:02}")), "abc").unwrap();
        }
        fs::create_dir(folder.path().join(".hidden")).unwrap();
        let seen = every_page(folder.path(), 26);
        let names: Vec<_> = seen.iter().map(|entry| entry.name.clone()).collect();
        let mut expected = vec![".hidden".to_string()];
        expected.extend((0..25).map(|index| format!("f{index:02}")));
        assert_eq!(names, expected);
        assert_eq!((seen[0].kind, seen[0].hidden), (ListedKind::Folder, true));
        assert_eq!((seen[1].kind, seen[1].size), (ListedKind::File, 3));
        assert!(!seen[1].hidden && !seen[1].read_only && seen[1].modified.is_some());
        let gone = list(&folder.path().join("gone"), None, 10, 9999).unwrap_err();
        assert_eq!(gone.reason, crate::Reason::NotFound);
        assert!(list(&folder.path().join("f01"), None, 10, 9999).is_err());
    }
}
