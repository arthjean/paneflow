use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_files::{Destination, Entry, Staged, Totals};

use crate::copies::{base, names, receive, share};
use crate::hostile::{file, folder, link_folder, tar_of};

const WIDE: Totals = Totals {
    roots: 100,
    entries: 100_000,
    size: 10_000_000,
};

struct Places {
    _folder: tempfile::TempDir,
    root: PathBuf,
    to: PathBuf,
    outside: PathBuf,
}

impl Places {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = base(&folder);
        let (to, outside) = (root.join("project"), root.join("outside"));
        for folder in [&to, &outside, &outside.join("t"), &outside.join("t/sub")] {
            fs::create_dir(folder).unwrap();
        }
        for victim in ["x", "t/x", "t/sub/x"] {
            fs::write(outside.join(victim), "precious").unwrap();
        }
        Self {
            _folder: folder,
            root,
            to,
            outside,
        }
    }

    fn assert_nothing_went_outside(&self, case: &str) {
        for (folder, expected) in [
            ("", vec!["t", "x"]),
            ("t", vec!["sub", "x"]),
            ("t/sub", vec!["x"]),
        ] {
            assert_eq!(names(&self.outside.join(folder)), expected, "{case}");
            let victim = self.outside.join(folder).join("x");
            assert_eq!(fs::read(victim).unwrap(), b"precious", "{case}");
        }
    }
}

fn staging_in(to: &Path) -> Option<PathBuf> {
    fs::read_dir(to)
        .into_iter()
        .flatten()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(".paneflow-copy-"))
        })
        .map(|entry| entry.path())
}

struct Swapping<'a> {
    tar: &'a [u8],
    left: usize,
    folder: Box<dyn Fn() -> Option<PathBuf> + 'a>,
    aside: PathBuf,
    target: PathBuf,
    swaps: usize,
}

impl Read for Swapping<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(folder) = (self.folder)()
            && self.swaps == 0
            && folder.is_dir()
        {
            if self.left > 0 {
                self.left -= 1;
            } else if fs::rename(&folder, &self.aside).is_ok() {
                link_folder(&self.target, &folder);
                self.swaps += 1;
            }
        }
        Read::read(&mut self.tar, buffer)
    }
}

#[test]
fn a_folder_swapped_for_a_link_while_receiving_never_leads_the_copy_outside() {
    let entries: Vec<Entry> = vec![
        folder("t"),
        folder("t/sub"),
        file("t/sub/x"),
        file("t/x"),
        folder("t/sub/deeper"),
        file("t/sub/deeper/y"),
        file("x"),
    ];
    let tar = tar_of(&entries);
    let mut swaps = [0; 4];
    for (at, swapped) in ["the destination", "", "t", "t/sub"]
        .into_iter()
        .enumerate()
    {
        for step in 0..12 {
            let places = Places::new();
            let to = places.to.clone();
            let folder = move || {
                let staging = staging_in(&to)?;
                Some(match swapped {
                    "the destination" => to.clone(),
                    "" => staging,
                    inside => staging.join(inside),
                })
            };
            let mut swapping = Swapping {
                tar: &tar,
                left: step,
                folder: Box::new(folder),
                aside: places.root.join("aside"),
                target: match swapped {
                    "t" => places.outside.join("t"),
                    "t/sub" => places.outside.join("t/sub"),
                    _ => places.outside.clone(),
                },
                swaps: 0,
            };
            let destination = Destination::find(&places.to, false, 2).unwrap();
            let received = Staged::beside(destination, None, Arc::new(share()))
                .unwrap()
                .receive(&mut swapping, WIDE, 0);
            swaps[at] += swapping.swaps;
            let placed = received.map(|received| received.place(true));
            places.assert_nothing_went_outside(&format!("{swapped} at step {step}: {placed:?}"));
        }
    }
    assert!(swaps[3] > 0, "{swaps:?}");
    if cfg!(unix) {
        assert!(swaps.iter().all(|swaps| *swaps > 0), "{swaps:?}");
    }
}

fn insist(mut act: impl FnMut() -> io::Result<()>) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if act().is_ok() {
            return true;
        }
    }
    false
}

#[test]
fn a_folder_swapped_for_a_link_while_placing_never_leads_the_copy_outside() {
    let places = Places::new();
    let to = places.to.clone();
    fs::create_dir(to.join("t")).unwrap();
    link_folder(&places.outside.join("t"), &to.join("trap"));
    let mut entries = vec![folder("t")];
    entries.extend((0..3000).map(|number| file(&format!("t/f{number:05}"))));
    entries.push(file("t/x"));
    let received = receive(&to, &tar_of(&entries)[..], WIDE).unwrap();
    let swapping = std::thread::spawn(move || {
        while !to.join("t/f00010").exists() {}
        insist(|| fs::rename(to.join("t"), to.join("old")))
            && insist(|| fs::rename(to.join("trap"), to.join("t")))
    });
    let report = received.place(true).unwrap();
    assert!(swapping.join().unwrap(), "the folder was never swapped");
    places.assert_nothing_went_outside(&format!("{} placed", report.placed));
    assert_eq!(report.placed + report.failed, 3002);
}
