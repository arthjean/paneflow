use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::ops::Bound;
use std::path::Path;
use std::rc::Rc;

use crate::leads::data::entries_of;
use crate::pointers::{is_absent, is_the_null_device, refused_unless_on_a_share};
use crate::worktree_content::path_from_bytes;

pub(crate) struct TrackedNames<'a> {
    root: &'a Path,
    paths: BTreeSet<Vec<u8>>,
    listed: HashMap<(Vec<u8>, Vec<u8>), Rc<Names>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileSpelled {
    Nowhere,
    AsItIs,
    OtherwiseOrInDoubt,
}

#[derive(Clone)]
struct Name {
    tracked: Vec<u8>,
    is_a_folder: bool,
    is_a_file: bool,
}

#[derive(Default)]
struct Names {
    by_text: HashMap<String, Vec<Name>>,
    by_identity: Vec<(Identity, Name)>,
    may_open_anything: bool,
}

struct Doubt;

impl<'a> TrackedNames<'a> {
    pub(crate) fn of(root: &'a Path, paths: BTreeSet<Vec<u8>>) -> Self {
        Self {
            root,
            paths,
            listed: HashMap::new(),
        }
    }

    pub(crate) fn has(&self, path: &[u8]) -> bool {
        self.paths.contains(path)
    }

    pub(crate) fn may_open(&mut self, folder: &[u8]) -> bool {
        let mut spelled = vec![Vec::new()];
        let mut above = Vec::new();
        for part in folder.split(|byte| *byte == b'/') {
            match self.names_of(part, &above, &spelled) {
                Err(Doubt) => return true,
                Ok(names) if names.iter().any(|(_, name)| name.is_a_file) => return true,
                Ok(names) => spelled = as_folders(names),
            }
            if spelled.is_empty() {
                return false;
            }
            above.extend_from_slice(part);
            above.push(b'/');
        }
        true
    }

    pub(crate) fn how_a_file_above_is_spelled(&mut self, file: &str, below: &[u8]) -> FileSpelled {
        let mut spelled = vec![Vec::new()];
        let mut above = Vec::new();
        let mut found = FileSpelled::Nowhere;
        let mut parts = below.split(|byte| *byte == b'/').peekable();
        while let Some(part) = parts.next() {
            let Ok(names) = self.names_of(file.as_bytes(), &above, &spelled) else {
                return FileSpelled::OtherwiseOrInDoubt;
            };
            for (folder, name) in names {
                if folder != above || name.tracked != file.as_bytes() {
                    return FileSpelled::OtherwiseOrInDoubt;
                }
                found = FileSpelled::AsItIs;
            }
            if parts.peek().is_none() {
                break;
            }
            let Ok(names) = self.names_of(part, &above, &spelled) else {
                return FileSpelled::OtherwiseOrInDoubt;
            };
            spelled = as_folders(names);
            if spelled.is_empty() {
                break;
            }
            above.extend_from_slice(part);
            above.push(b'/');
        }
        found
    }

    fn names_of(
        &mut self,
        entry: &[u8],
        above: &[u8],
        spelled: &[Vec<u8>],
    ) -> Result<Vec<(Vec<u8>, Name)>, Doubt> {
        let mut found = Vec::new();
        for folder in spelled {
            let names = self.names_in(folder, above);
            let names = names.that_may_open(entry, &self.root.join(path_from_bytes(above)))?;
            found.extend(names.into_iter().map(|name| (folder.clone(), name)));
        }
        Ok(found)
    }

    fn names_in(&mut self, spelled: &[u8], above: &[u8]) -> Rc<Names> {
        let key = (spelled.to_vec(), above.to_vec());
        if let Some(known) = self.listed.get(&key) {
            return Rc::clone(known);
        }
        let tracked = self.tracked_in(spelled);
        let names = Rc::new(Names::of(tracked, &self.root.join(path_from_bytes(above))));
        self.listed.insert(key, Rc::clone(&names));
        names
    }

    fn tracked_in(&self, folder: &[u8]) -> Vec<Name> {
        let mut found: HashMap<Vec<u8>, Name> = HashMap::new();
        let mut from = Bound::Included(folder.to_vec());
        while let Some(path) = self.paths.range((from, Bound::Unbounded)).next() {
            let Some(below) = path.strip_prefix(folder) else {
                break;
            };
            let end = below.iter().position(|byte| *byte == b'/');
            let tracked = &below[..end.unwrap_or(below.len())];
            let name = found.entry(tracked.to_vec()).or_insert_with(|| Name {
                tracked: tracked.to_vec(),
                is_a_folder: false,
                is_a_file: false,
            });
            if end.is_some() {
                name.is_a_folder = true;
                from = Bound::Included([folder, tracked, &[b'/' + 1]].concat());
            } else {
                name.is_a_file = true;
                from = Bound::Excluded(path.clone());
            }
        }
        found.into_values().collect()
    }
}

impl Names {
    fn of(tracked: Vec<Name>, folder: &Path) -> Self {
        let mut names = Self::default();
        let entries: HashSet<OsString> = entries_of(folder)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect();
        let _refused = refused_unless_on_a_share(folder);
        for name in tracked {
            let Some(text) = plain_text_of(&name.tracked) else {
                names.may_open_anything = true;
                break;
            };
            let path = path_from_bytes(&name.tracked);
            if !entries.contains(path.as_os_str()) {
                match identity_at(&folder.join(&path)) {
                    Ok(identity) => names.by_identity.push((identity, name.clone())),
                    Err(error) if is_absent(&error) => {}
                    Err(_) if is_the_null_device(&path) => {}
                    Err(_) => {
                        names.may_open_anything = true;
                        break;
                    }
                }
            }
            names.by_text.entry(text).or_default().push(name);
        }
        names
    }

    fn that_may_open(&self, entry: &[u8], folder: &Path) -> Result<Vec<Name>, Doubt> {
        let text = plain_text_of(entry).ok_or(Doubt)?;
        if self.may_open_anything {
            return Err(Doubt);
        }
        let mut found = self.by_text.get(&text).cloned().unwrap_or_default();
        if !self.by_identity.is_empty() {
            let _refused = refused_unless_on_a_share(folder);
            match identity_at(&folder.join(path_from_bytes(entry))) {
                Ok(entry) => {
                    let same = self.by_identity.iter().filter(|(known, _)| *known == entry);
                    found.extend(same.map(|(_, name)| name.clone()));
                }
                Err(error) if is_absent(&error) => {}
                Err(_) => return Err(Doubt),
            }
        }
        Ok(found)
    }
}

#[cfg(unix)]
type Identity = (u64, u64);

#[cfg(windows)]
type Identity = paneflow_home::FolderIdentity;

#[cfg(unix)]
fn identity_at(path: &Path) -> std::io::Result<Identity> {
    use std::os::unix::fs::MetadataExt as _;
    let found = path.symlink_metadata()?;
    Ok((found.dev(), found.ino()))
}

#[cfg(windows)]
fn identity_at(path: &Path) -> std::io::Result<Identity> {
    Identity::of(path)
}

fn as_folders(names: Vec<(Vec<u8>, Name)>) -> Vec<Vec<u8>> {
    let folders = names.into_iter().filter(|(_, name)| name.is_a_folder);
    let folders: BTreeSet<Vec<u8>> = folders
        .map(|(folder, name)| [folder.as_slice(), &name.tracked, b"/"].concat())
        .collect();
    folders.into_iter().collect()
}

fn plain_text_of(name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    let ending_as_windows_opens_it = name.trim_end_matches(['.', ' ']);
    let is_plain = !ending_as_windows_opens_it.is_empty() && !name.contains(['\\', ':']);
    is_plain.then(|| {
        ending_as_windows_opens_it
            .chars()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
            .collect()
    })
}

#[cfg(test)]
#[path = "tracked_names_tests.rs"]
mod tests;
