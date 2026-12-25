use std::fs;
use std::path::Path;

use paneflow_files::{Entry, Kind, Reason, Refusal, Report, Totals, Writer};

use crate::copies::{base, names, receive};

pub fn folder(path: &str) -> Entry {
    Entry {
        path: path.into(),
        kind: Kind::Folder,
        mode: 0o755,
        modified: None,
    }
}

pub fn file(path: &str) -> Entry {
    Entry {
        kind: Kind::File { size: 4 },
        ..folder(path)
    }
}

fn link(path: &str, target: &str) -> Entry {
    Entry {
        kind: Kind::Link {
            target: target.into(),
            to_folder: true,
        },
        ..folder(path)
    }
}

const WIDE: Totals = Totals {
    roots: 100,
    entries: 100,
    size: 1000,
};

pub fn link_folder(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let plain = |path: &Path| path.to_str().unwrap().replace(r"\\?\", "");
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([plain(at), plain(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

pub fn tar_of(entries: &[Entry]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new());
    for entry in entries {
        writer.entry(entry).unwrap();
        if let Kind::File { size } = entry.kind {
            writer.data(b"evil").unwrap();
            writer.end_of_data(size).unwrap();
        }
    }
    writer.finish().unwrap()
}

fn unpack(to: &Path, entries: &[Entry], totals: Totals) -> Result<Report, Refusal> {
    let tar = tar_of(entries);
    receive(to, &tar[..], totals).map(|received| received.place(true).unwrap())
}

#[test]
fn an_entry_that_aims_outside_refuses_the_whole_copy() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let to = root.join("to");
    fs::create_dir(&to).unwrap();
    fs::create_dir(root.join("outside")).unwrap();
    let outside = root.join("outside");
    let absolute = format!("{}/x", outside.to_str().unwrap());
    let cases: Vec<(&str, Vec<Entry>)> = vec![
        ("a parent", vec![file("../outside/x")]),
        (
            "a parent inside",
            vec![folder("a"), file("a/../../outside/x")],
        ),
        ("a folder that is a parent", vec![folder("..")]),
        ("an absolute path", vec![file("/outside-x")]),
        ("an empty part", vec![folder("a"), file("a//x")]),
        ("a dot", vec![file("./x")]),
        ("an empty name", vec![file("")]),
        (
            "through a link of the same tar",
            vec![link("a", outside.to_str().unwrap()), file("a/x")],
        ),
        ("through a file", vec![file("a"), file("a/x")]),
        ("no folder before", vec![file("a/x")]),
        ("twice", vec![file("a"), file("a")]),
        ("a folder twice", vec![folder("a"), folder("a")]),
        (
            "a file over a link",
            vec![link("a", "../outside/x"), file("a")],
        ),
        (
            "a link over a folder",
            vec![folder("a"), link("a", "../outside")],
        ),
        ("nothing", vec![]),
    ];
    for (what, entries) in cases {
        let mut all = vec![file("innocent")];
        if entries.is_empty() {
            all.clear();
        }
        all.extend(entries);
        let refused = unpack(&to, &all, WIDE).unwrap_err();
        assert!(matches!(refused, Refusal::Broken(_)), "{what}: {refused}");
        assert_eq!(names(&to), [""; 0], "{what}");
        assert_eq!(names(&outside), [""; 0], "{what}");
    }
    let _ = unpack(&to, &[file(&absolute)], WIDE);
    assert_eq!(names(&outside), [""; 0]);
    assert_eq!(names(&root), ["outside", "to"]);
}

#[test]
fn a_tar_larger_than_announced_is_refused() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let to = base(&folder_of_test);
    let entries = [folder("a"), file("a/x"), file("b")];
    for (roots, entries_most, size) in [(1, 100, 100), (100, 2, 100), (100, 100, 7)] {
        let totals = Totals {
            roots,
            entries: entries_most,
            size,
        };
        let refused = unpack(&to, &entries, totals).unwrap_err();
        assert!(matches!(refused, Refusal::Broken(_)), "{refused}");
        assert_eq!(names(&to), [""; 0]);
    }
}

#[cfg(windows)]
#[test]
fn a_name_windows_reads_as_something_else_is_told_and_never_written() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let to = base(&folder_of_test);
    let mut entries = vec![folder("t"), file("t/fine")];
    let bad = [
        "NUL", "con.txt", "COM1", "lpt9.log", "COM¹", "x.", "x ", "a:b", "C:", r"..\..\x", r"\x",
        "a*b", "a?b", "a\u{1}b", "CONIN$",
    ];
    entries.extend(bad.iter().map(|name| file(&format!("t/{name}"))));
    entries.extend([folder("AUX"), file("AUX/x"), file("t/FINE")]);
    let report = unpack(&to, &entries, WIDE).unwrap();
    assert_eq!(names(&to), ["t"]);
    assert_eq!(names(&to.join("t")), ["fine"]);
    assert_eq!(report.placed, 2);
    assert_eq!(report.failed, bad.len() as u64 + 3);
    let reasons: Vec<_> = report
        .failures
        .iter()
        .map(|failure| failure.problem.reason)
        .collect();
    assert_eq!(reasons.len(), bad.len() + 2);
    assert!(
        reasons[..=bad.len()]
            .iter()
            .all(|reason| *reason == Reason::BadName)
    );
    assert_eq!(reasons.last(), Some(&Reason::Exists));
}

#[test]
fn a_copy_never_goes_through_a_link_that_was_there() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let (to, outside) = (root.join("to"), root.join("outside"));
    fs::create_dir(&to).unwrap();
    fs::create_dir(&outside).unwrap();
    link_folder(&outside, &to.join("a"));
    let report = unpack(&to, &[folder("a"), file("a/x")], WIDE).unwrap();
    assert_eq!((report.placed, report.failed), (0, 2));
    assert_eq!(report.failures[0].problem.reason, Reason::Exists);
    assert_eq!(names(&outside), [""; 0]);
}
