use std::ffi::OsStr;
use std::io;
use std::sync::Arc;

use paneflow_home::held::Folder;

const HELD_AT_ONCE: usize = 64;
const MOST_TEXT_HELD: usize = 12 * 1024;

struct Step {
    name: String,
    folder: Folder,
}

pub(crate) struct Reach {
    root: Arc<Folder>,
    held: Vec<Step>,
    deepest: Option<(String, Folder)>,
}

pub(crate) fn below(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        [path, "/", name].concat()
    }
}

pub(crate) fn split(path: &str) -> (&str, &OsStr) {
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    (above, OsStr::new(name))
}

impl Step {
    fn text(&self) -> usize {
        self.name.len() + self.folder.path().as_os_str().len()
    }
}

impl Reach {
    pub(crate) const fn new(root: Arc<Folder>) -> Self {
        Self {
            root,
            held: Vec::new(),
            deepest: None,
        }
    }

    pub(crate) fn let_go(&mut self) {
        self.deepest = None;
        self.held.clear();
    }

    pub(crate) fn at(&mut self, path: &str) -> io::Result<&Folder> {
        if path.is_empty() {
            self.let_go();
            return Ok(&self.root);
        }
        let is_there = self.deepest.as_ref().is_some_and(|(at, _)| at == path);
        if !is_there {
            self.deepest = None;
            self.go_to(path)?;
        }
        Ok(match (&self.deepest, self.held.last()) {
            (Some((_, folder)), _) => folder,
            (None, Some(step)) => &step.folder,
            (None, None) => &self.root,
        })
    }

    fn go_to(&mut self, path: &str) -> io::Result<()> {
        let shared = path
            .split('/')
            .zip(&self.held)
            .take_while(|(name, step)| *name == step.name)
            .count();
        self.held.truncate(shared);
        let mut names = path.split('/').skip(shared);
        let mut text: usize = self.held.iter().map(Step::text).sum();
        while self.held.len() < HELD_AT_ONCE
            && text < MOST_TEXT_HELD
            && let Some(name) = names.next()
        {
            let above = self.held.last().map_or(&*self.root, |step| &step.folder);
            let folder = above.movable_folder(OsStr::new(name))?;
            let step = Step {
                name: name.to_string(),
                folder,
            };
            text += step.text();
            self.held.push(step);
        }
        let mut deepest = None;
        for name in names {
            let above = deepest
                .as_ref()
                .or_else(|| self.held.last().map(|step| &step.folder))
                .unwrap_or(&self.root);
            deepest = Some(above.movable_folder(OsStr::new(name))?);
        }
        self.deepest = deepest.map(|folder| (path.to_string(), folder));
        Ok(())
    }

    pub(crate) fn above<'a>(&mut self, path: &'a str) -> io::Result<(&Folder, &'a OsStr)> {
        let (above, name) = split(path);
        Ok((self.at(above)?, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_deeper_than_the_folders_held_at_once_is_reached_in_any_order() {
        let folder = tempfile::tempdir().unwrap();
        let root = crate::local::opened(folder.path()).unwrap();
        let mut reach = Reach::new(Arc::new(root));
        let deep = |depth: usize| vec!["d"; depth].join("/");
        for depth in 0..200 {
            let above = reach.at(&deep(depth)).unwrap();
            above.new_folder(OsStr::new("d")).unwrap();
            assert!(reach.held.len() <= HELD_AT_ONCE);
        }
        for depth in [200, 3, 64, 65, 199, 0, 128] {
            let told = reach.at(&deep(depth)).unwrap().final_path().unwrap();
            let names = told.iter().rev().take_while(|name| *name == "d").count();
            assert_eq!(names, depth);
        }
        assert!(reach.at(&deep(201)).is_err());
    }
}
