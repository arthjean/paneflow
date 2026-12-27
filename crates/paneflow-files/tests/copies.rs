use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_files::{
    Budget, Destination, Entry, Kind, Plan, Problem, Reason, Received, Refusal, Report, Share,
    Staged, Totals, Writer, resolve,
};

pub fn base(folder: &tempfile::TempDir) -> PathBuf {
    resolve(folder.path(), folder.path(), "").unwrap()
}

pub fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

pub fn share() -> Share {
    Arc::new(Budget::default()).share().unwrap()
}

pub fn receive(to: &Path, tar: impl Read, totals: Totals) -> Result<Received, Refusal> {
    let destination = Destination::find(to, false, totals.roots).unwrap();
    Staged::beside(destination, None, Arc::new(share()))
        .unwrap()
        .receive(tar, totals, 0)
}

fn copy(from: &[PathBuf], to: &Path, replace: bool) -> Report {
    let plan = Plan::new(from, true, share(), &|| true).unwrap();
    let mut tar = Vec::new();
    plan.pack(&mut tar).unwrap();
    receive(to, &tar[..], plan.totals())
        .unwrap()
        .place(replace)
        .unwrap()
}

pub fn link(target: &str, at: &Path, to_folder: bool) -> bool {
    #[cfg(unix)]
    {
        let _ = to_folder;
        std::os::unix::fs::symlink(target, at).unwrap();
        true
    }
    #[cfg(windows)]
    {
        let made = if to_folder {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        };
        match made {
            Err(error) if error.raw_os_error() == Some(1314) => {
                eprintln!("this account creates no symbolic link: links are not checked");
                false
            }
            made => {
                made.unwrap();
                true
            }
        }
    }
}

type Seen = Vec<(String, String, Option<std::time::SystemTime>, u32)>;

fn seen(root: &Path) -> Seen {
    fn walk(folder: &Path, above: &str, found: &mut Seen) {
        for name in names(folder) {
            let path = folder.join(&name);
            let told = fs::symlink_metadata(&path).unwrap();
            let relative = format!("{above}/{name}");
            let what = if told.is_symlink() {
                format!("link to {}", fs::read_link(&path).unwrap().display())
            } else if told.is_dir() {
                "folder".to_string()
            } else {
                format!("file {:?}", fs::read(&path).unwrap())
            };
            #[cfg(unix)]
            let mode = std::os::unix::fs::PermissionsExt::mode(&told.permissions());
            #[cfg(not(unix))]
            let mode = u32::from(told.permissions().readonly());
            let modified = (!told.is_symlink()).then(|| told.modified().unwrap());
            found.push((relative.clone(), what, modified, mode));
            if told.is_dir() {
                walk(&path, &relative, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, "", &mut found);
    found
}

#[test]
fn a_tree_arrives_with_the_same_names_contents_rights_and_links() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let tree = root.join("from/arbre 日本語 é");
    fs::create_dir_all(tree.join("empty")).unwrap();
    fs::create_dir_all(tree.join("a/b")).unwrap();
    fs::write(tree.join("a/b/🦀 file"), vec![7; 700_001]).unwrap();
    fs::write(tree.join("zero"), "").unwrap();
    fs::write(tree.join("run"), "#!/bin/sh\n").unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 500);
    File::options()
        .write(true)
        .open(tree.join("run"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    #[cfg(unix)]
    for (name, mode) in [
        ("run", 0o751),
        ("zero", 0o400),
        ("a", 0o550),
        ("empty", 0o711),
    ] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tree.join(name), fs::Permissions::from_mode(mode)).unwrap();
    }
    let links = link("a", &tree.join("to a folder"), true)
        && link("zero", &tree.join("to a file"), false)
        && link("nowhere", &tree.join("dangling"), false);
    fs::create_dir(root.join("to")).unwrap();

    let report = copy(&[tree], &root.join("to"), false);
    assert_eq!(report.failures, []);
    assert_eq!(report.placed, if links { 10 } else { 7 });
    assert_eq!(seen(&root.join("to")), seen(&root.join("from")));
    if links {
        let copied = root.join("to/arbre 日本語 é/to a folder/b");
        assert_eq!(names(&copied), ["🦀 file"]);
    }
    #[cfg(unix)]
    for root in ["from", "to"] {
        use std::os::unix::fs::PermissionsExt;
        let locked = folder.path().join(root).join("arbre 日本語 é/a");
        fs::set_permissions(locked, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn a_path_past_260_characters_is_copied() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let mut deep = root.join("from");
    for _ in 0..6 {
        deep.push("d".repeat(80));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("leaf"), "deep").unwrap();
    fs::create_dir(root.join("to")).unwrap();
    let report = copy(&[root.join("from")], &root.join("to"), false);
    assert_eq!((report.placed, report.failed), (8, 0));
    let leaf = root
        .join("to")
        .join(deep.strip_prefix(&root).unwrap())
        .join("leaf");
    assert!(leaf.as_os_str().len() > 500);
    assert_eq!(fs::read(leaf).unwrap(), b"deep");
}

#[test]
fn a_file_that_fails_is_told_and_the_others_arrive() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let from = root.join("from");
    fs::create_dir_all(from.join("gone folder/inside")).unwrap();
    for name in ["a", "b", "c", "d"] {
        fs::write(from.join(name), name.repeat(1000)).unwrap();
    }
    let plan = Plan::new(std::slice::from_ref(&from), true, share(), &|| true).unwrap();
    fs::remove_file(from.join("b")).unwrap();
    fs::write(from.join("c"), "shorter").unwrap();
    fs::remove_dir_all(from.join("gone folder")).unwrap();
    let mut tar = Vec::new();
    assert_eq!(plan.pack(&mut tar).unwrap(), 3);
    fs::create_dir(root.join("to")).unwrap();
    let report = receive(&root.join("to"), &tar[..], plan.totals())
        .unwrap()
        .place(false)
        .unwrap();
    let failures: Vec<_> = report
        .failures
        .iter()
        .map(|failure| (failure.path.as_str(), failure.problem.reason))
        .collect();
    assert_eq!(
        failures,
        [
            ("from/b", Reason::NotFound),
            ("from/c", Reason::Changed),
            ("from/gone folder", Reason::NotFound),
        ]
    );
    assert_eq!(report.placed, 3);
    assert_eq!(names(&root.join("to/from")), ["a", "d"]);
}

#[test]
fn a_file_told_as_failed_after_its_content_is_not_placed() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let file = |path: &str| Entry {
        path: path.into(),
        kind: Kind::File { size: 4 },
        mode: 0o444,
        modified: None,
    };
    let mut writer = Writer::new(Vec::new());
    for path in ["whole", "torn"] {
        writer.entry(&file(path)).unwrap();
        writer.data(b"half").unwrap();
        writer.end_of_data(4).unwrap();
    }
    writer
        .entry(&Entry {
            kind: Kind::Failed(Problem::new(Reason::Changed, "it changed")),
            ..file("torn")
        })
        .unwrap();
    let tar = writer.finish().unwrap();
    let totals = Totals {
        roots: 2,
        entries: 2,
        size: 8,
    };
    let report = receive(&root, &tar[..], totals)
        .unwrap()
        .place(false)
        .unwrap();
    assert_eq!((report.placed, report.failed), (1, 1));
    assert_eq!(names(&root), ["whole"]);
}

#[test]
fn only_the_failures_the_archive_tells_leave_the_rest_of_a_folder_to_keep() {
    let longer_than_any_name = "n".repeat(1025);
    for (refused, kept) in [("x", true), (longer_than_any_name.as_str(), false)] {
        let folder = tempfile::tempdir().unwrap();
        let root = base(&folder);
        let entry = |path: &str, kind| Entry {
            path: path.into(),
            kind,
            mode: 0o644,
            modified: None,
        };
        let failed = || Kind::Failed(Problem::new(Reason::Changed, "it changed"));
        let mut writer = Writer::new(Vec::new());
        for told in [
            entry("top", Kind::Folder),
            entry("top/whole", Kind::File { size: 0 }),
            entry(&format!("top/{refused}"), Kind::File { size: 0 }),
            entry("top/x", failed()),
        ] {
            writer.entry(&told).unwrap();
        }
        let tar = writer.finish().unwrap();
        let totals = Totals {
            roots: 1,
            entries: 3,
            size: 0,
        };
        let received = || {
            Staged::beside(
                Destination::find(&root, false, 1).unwrap(),
                None,
                Arc::new(share()),
            )
            .unwrap()
            .with_an_inventory()
            .receive(&tar[..], totals, 0)
            .unwrap()
        };
        assert!(received().retain_only_folder().is_err());
        let left = received().retain_folder_without_what_was_told_failed();
        assert_eq!(left.is_ok(), kept);
        if let Ok(left) = left {
            assert_eq!(names(&left.path), ["whole"]);
            let named: Vec<_> = left.inventory.named.iter().map(|one| &*one.path).collect();
            assert_eq!(named, ["top", "top/whole"]);
            assert_eq!(left.inventory.entries, 2);
        }
    }
}

struct Watched<'a> {
    tar: &'a [u8],
    folder: &'a Path,
}

impl Read for Watched<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        for name in names(self.folder) {
            assert!(
                name == "kept" || name.starts_with(".paneflow-copy-"),
                "{name} has its final name before the end of the copy"
            );
        }
        if self.tar.is_empty() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let count = buffer.len().min(4096).min(self.tar.len());
        let (now, later) = self.tar.split_at(count);
        self.tar = later;
        (&mut *buffer).write_all(now)?;
        Ok(count)
    }
}

#[test]
fn a_copy_cut_at_any_point_leaves_nothing_behind() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let from = root.join("from");
    fs::create_dir_all(from.join("sub")).unwrap();
    fs::write(from.join("big"), vec![1; 60_000]).unwrap();
    fs::write(from.join("sub/small"), "x").unwrap();
    let to = root.join("to");
    fs::create_dir(&to).unwrap();
    fs::write(to.join("kept"), "kept").unwrap();
    let plan = Plan::new(&[from], true, share(), &|| true).unwrap();
    let mut tar = Vec::new();
    plan.pack(&mut tar).unwrap();
    for cut in (0..=tar.len()).step_by(tar.len() / 40) {
        let watched = Watched {
            tar: &tar[..cut],
            folder: &to,
        };
        let refused = receive(&to, watched, plan.totals()).err();
        assert!(matches!(refused, Some(Refusal::Cut(_))), "cut at {cut}");
        assert_eq!(names(&to), ["kept"]);
    }
    drop(receive(&to, &tar[..], plan.totals()).unwrap());
    assert_eq!(names(&to), ["kept"]);
}

#[test]
fn what_is_there_stays_unless_the_caller_asked_to_replace_it() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    let (from, to) = (root.join("from/t"), root.join("to"));
    fs::create_dir_all(from.join("file there")).unwrap();
    fs::create_dir_all(to.join("t/folder there")).unwrap();
    for name in ["same", "new", "folder there", "file there/x"] {
        fs::write(from.join(name), "new").unwrap();
    }
    for name in ["same", "mine", "file there", "folder there/y"] {
        fs::write(to.join("t").join(name), "old").unwrap();
    }
    let read = |name: &str| fs::read_to_string(to.join("t").join(name)).unwrap();

    let report = copy(std::slice::from_ref(&from), &to, false);
    assert_eq!((report.placed, report.failed), (2, 4));
    assert!(
        report
            .failures
            .iter()
            .all(|failure| failure.problem.reason == Reason::Exists)
    );
    assert_eq!((read("same"), read("new")), ("old".into(), "new".into()));

    let report = copy(&[from], &to, true);
    assert_eq!((report.placed, report.failed), (3, 3));
    assert_eq!((read("same"), read("mine")), ("new".into(), "old".into()));
    assert_eq!(read("file there"), "old");
    assert_eq!(read("folder there/y"), "old");
    assert_eq!(names(&to), ["t"]);
}

#[test]
fn a_single_root_takes_the_name_it_is_given() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    fs::create_dir(root.join("tree")).unwrap();
    fs::write(root.join("tree/x"), "x").unwrap();
    fs::write(root.join("one"), "1").unwrap();
    let tree = root.join("tree");
    assert_eq!(copy(&[tree], &root.join("renamed"), false).failed, 0);
    assert_eq!(names(&root.join("renamed")), ["x"]);
    assert_eq!(
        copy(&[root.join("one")], &root.join("two"), false).failed,
        0
    );
    assert_eq!(fs::read(root.join("two")).unwrap(), b"1");

    let find = |name: &str, folder: bool, roots| Destination::find(&root.join(name), folder, roots);
    assert_eq!(find("three", false, 2).unwrap_err().reason, Reason::BadPath);
    assert_eq!(find("three", true, 1).unwrap_err().reason, Reason::NotFound);
    assert_eq!(
        find("gone/three", false, 1).unwrap_err().reason,
        Reason::NotFound
    );
    let taken = find("one", false, 1).unwrap();
    assert_eq!(taken.check(1, 0, false).unwrap_err().reason, Reason::Exists);
    taken.check(1, 0, true).unwrap();
    let full = taken.check(1, u64::MAX / 2, true).unwrap_err();
    assert_eq!(full.reason, Reason::NoSpace);
}

#[test]
fn a_plan_refuses_what_would_surprise() {
    let folder = tempfile::tempdir().unwrap();
    let root = base(&folder);
    fs::create_dir_all(root.join("a/same")).unwrap();
    fs::create_dir_all(root.join("b/same")).unwrap();
    let refused = |sources: &[&str], recursive| {
        let sources: Vec<_> = sources.iter().map(|name| root.join(name)).collect();
        Plan::new(&sources, recursive, share(), &|| true).unwrap_err()
    };
    assert!(refused(&["a"], false).message.contains("recursive"));
    assert!(
        refused(&["a/same", "b/same"], true)
            .message
            .contains("same name")
    );
    assert_eq!(refused(&["gone"], true).reason, Reason::NotFound);
}
