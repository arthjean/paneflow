use std::cell::Cell;
use std::fs;
use std::io::{self, Read};
use std::sync::{Arc, Barrier};

use paneflow_files::{
    Budget, Destination, Entry, Kind, NoMemory, Plan, Reason, Refusal, Staged, Totals, Used, Writer,
};

use crate::copies::{base, names, receive, share};
use crate::hostile::{file, folder, link_folder, tar_of};

const MOST_READ: usize = 200;
const NUMBER: &str = "number ";

struct Endless {
    entry: Vec<u8>,
    digits: Option<usize>,
    made: usize,
    at: usize,
}

impl Endless {
    fn of(entry: &Entry) -> Self {
        let mut writer = Writer::new(Vec::new());
        writer.entry(entry).unwrap();
        let mut entry = writer.finish().unwrap();
        entry.truncate(entry.len() - 1024);
        Self {
            digits: entry
                .windows(NUMBER.len())
                .rposition(|part| part == NUMBER.as_bytes())
                .map(|at| at + NUMBER.len()),
            entry,
            made: 0,
            at: 0,
        }
    }
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.at == self.entry.len() {
            self.at = 0;
            self.made += 1;
            if self.made > MOST_READ {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if let Some(digits) = self.digits {
                self.entry[digits..digits + 4]
                    .copy_from_slice(format!("{:04}", self.made).as_bytes());
            }
        }
        let count = (&self.entry[self.at..]).read(buffer)?;
        self.at += count;
        Ok(count)
    }
}

#[test]
fn the_names_and_targets_a_copy_keeps_have_a_total() {
    let long = "x".repeat(1_000_000);
    let link = Entry {
        kind: Kind::Link {
            target: long.clone(),
            to_folder: false,
        },
        ..folder("link")
    };
    for entry in [link, folder(&format!("{long}{NUMBER}0000"))] {
        let folder_of_test = tempfile::tempdir().unwrap();
        let to = base(&folder_of_test);
        let totals = Totals {
            roots: 2_000_000,
            entries: 2_000_000,
            size: 0,
        };
        let refused = receive(&to, Endless::of(&entry), totals).err().unwrap();
        assert!(
            matches!(refused, Refusal::NoMemory(NoMemory::ForNames)),
            "{refused}"
        );
        assert!(refused.to_string().contains("names and link targets"));
        assert_eq!(names(&to), [""; 0]);
    }
}

struct Stalling<'a> {
    tar: Endless,
    entries: usize,
    all_wait: &'a Barrier,
}

impl Read for Stalling<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.tar.made == self.entries && self.tar.at == self.tar.entry.len() {
            self.all_wait.wait();
            self.all_wait.wait();
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.tar.read(buffer)
    }
}

#[test]
fn many_copies_at_once_stay_under_one_total_and_an_honest_one_still_ends() {
    const HOSTILE: usize = 12;

    let budget = Arc::new(Budget::default());
    let all_wait = Barrier::new(HOSTILE + 1);
    let long = "x".repeat(1_000_000);
    let link = Entry {
        kind: Kind::Link {
            target: long,
            to_folder: false,
        },
        ..folder("link")
    };
    let wide = Totals {
        roots: 2_000_000,
        entries: 2_000_000,
        size: 0,
    };
    let copy = |to: &std::path::Path, tar: &mut dyn Read, totals: Totals| {
        let destination = Destination::find(to, true, totals.roots).unwrap();
        Staged::beside(destination, None, Arc::new(budget.share().unwrap()))
            .unwrap()
            .receive(tar, totals, 0)
    };
    std::thread::scope(|scope| {
        for _ in 0..HOSTILE {
            let (all_wait, copy) = (&all_wait, &copy);
            let tar = Endless::of(&link);
            scope.spawn(move || {
                let folder_of_test = tempfile::tempdir().unwrap();
                let to = base(&folder_of_test);
                let mut stalling = Stalling {
                    tar,
                    entries: 40,
                    all_wait,
                };
                let refused = copy(&to, &mut stalling, wide).err().unwrap();
                if matches!(refused, Refusal::NoMemory(NoMemory::ForNames)) {
                    all_wait.wait();
                    all_wait.wait();
                } else {
                    assert!(matches!(refused, Refusal::Cut(_)), "{refused}");
                }
                assert_eq!(names(&to), [""; 0]);
            });
        }
        all_wait.wait();
        let held = budget.used().bytes;
        let folder_of_test = tempfile::tempdir().unwrap();
        let to = base(&folder_of_test);
        let honest: Vec<Entry> = (0..300)
            .map(|number| folder(&format!("{number}")))
            .collect();
        let totals = Totals {
            roots: 300,
            entries: 300,
            size: 0,
        };
        let placed = copy(&to, &mut &tar_of(&honest)[..], totals)
            .and_then(|received| {
                received
                    .place(false)
                    .map_err(|problem| Refusal::Failed(problem.message))
            })
            .map(|report| report.placed);
        all_wait.wait();
        assert_eq!(placed.unwrap(), 300);
        assert!(held > 40_000_000 && held <= Budget::TOTAL, "{held}");
    });
    assert_eq!(budget.used(), Used::default());
}

#[test]
fn the_failures_a_copy_tells_have_a_total() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let to = base(&folder_of_test);
    let entries: Vec<Entry> = (0..40)
        .map(|number| Entry {
            kind: Kind::Failed(paneflow_files::Problem::new(
                Reason::Failed,
                "y".repeat(1_000_000),
            )),
            ..folder(&format!("{number}"))
        })
        .collect();
    let totals = Totals {
        roots: 40,
        entries: 40,
        size: 0,
    };
    let report = receive(&to, &tar_of(&entries)[..], totals)
        .unwrap()
        .place(false)
        .unwrap();
    assert_eq!((report.failed, report.failures.len()), (40, 16));
}

fn refused_for_room(entries: &[Entry]) {
    let folder_of_test = tempfile::tempdir().unwrap();
    let to = base(&folder_of_test);
    let mut writer = Writer::new(Vec::new());
    let mut size_of_all = 0;
    for entry in entries {
        writer.entry(entry).unwrap();
        if let Kind::File { size } = entry.kind {
            writer
                .data(&vec![1; usize::try_from(size).unwrap()])
                .unwrap();
            writer.end_of_data(size).unwrap();
            size_of_all += size;
        }
    }
    let count = entries.len() as u64;
    let totals = Totals {
        roots: count,
        entries: count,
        size: size_of_all,
    };
    let refused = Staged::beside(
        Destination::find(&to, true, count).unwrap(),
        None,
        Arc::new(share()),
    )
    .unwrap()
    .receive(&writer.finish().unwrap()[..], totals, u64::MAX)
    .err()
    .unwrap();
    assert!(matches!(refused, Refusal::NoSpace(_)), "{refused}");
    assert_eq!(names(&to), [""; 0]);
}

#[test]
fn a_disk_that_fills_during_a_copy_stops_it_before_the_room_left_free() {
    let large = Entry {
        kind: Kind::File { size: 17_000_000 },
        ..folder("large")
    };
    refused_for_room(&[large]);
}

#[test]
fn small_files_and_folders_count_for_the_room_they_take() {
    let small: Vec<Entry> = (0..5000)
        .map(|number| file(&format!("f{number}")))
        .collect();
    refused_for_room(&small);
    let folders: Vec<Entry> = (0..5000)
        .map(|number| folder(&format!("d{number}")))
        .collect();
    refused_for_room(&folders);
}

#[test]
fn a_pattern_goes_through_each_folder_once() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    for name in ["a", "b"] {
        link_folder(&root, &root.join(name));
    }
    fs::create_dir(root.join("c")).unwrap();
    fs::write(root.join("c/file"), "x").unwrap();
    let mut pattern = root.clone();
    pattern.extend(["*"; 16]);
    let listed = Cell::new(0);
    let counted = || {
        listed.set(listed.get() + 1);
        true
    };
    let found = paneflow_files::expand(&pattern, &share(), &counted).unwrap();
    let mut names: Vec<_> = found
        .iter()
        .map(|path| path.file_name().unwrap().to_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["a", "b", "c", "file"]);
    assert!(listed.get() < 300, "{}", listed.get());
    for name in ["a", "b"] {
        let link = root.join(name);
        fs::remove_dir(&link)
            .or_else(|_| fs::remove_file(&link))
            .unwrap();
    }
}

#[test]
fn a_pattern_and_a_plan_stop_as_soon_as_they_are_told() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    for number in 0..100 {
        fs::create_dir(root.join(number.to_string())).unwrap();
    }
    for stop_after in [0, 1, 50, 150] {
        let asked = Cell::new(0);
        let goes_on = || {
            asked.set(asked.get() + 1);
            asked.get() <= stop_after
        };
        let refused = paneflow_files::expand(&root.join("*/*"), &share(), &goes_on).unwrap_err();
        assert!(refused.message.contains("in time"), "{refused}");
        assert!(asked.get() <= stop_after + 2, "{}", asked.get());
        asked.set(0);
        let refused = Plan::new(std::slice::from_ref(&root), true, share(), &goes_on).unwrap_err();
        assert!(refused.message.contains("in time"), "{refused}");
        assert!(asked.get() <= stop_after + 3, "{}", asked.get());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_disk_that_is_full_refuses_the_whole_copy_and_keeps_what_was_there() {
    const SMALL_DISK: &str = "PANEFLOW_TEST_SMALL_DISK";
    const NAME: &str =
        "bounded::a_disk_that_is_full_refuses_the_whole_copy_and_keeps_what_was_there";

    let Some(to) = std::env::var_os(SMALL_DISK) else {
        let disk = tempfile::tempdir().unwrap();
        let ran = std::process::Command::new("bwrap")
            .args(["--dev-bind", "/", "/", "--size", "8000000", "--tmpfs"])
            .arg(disk.path())
            .arg("--setenv")
            .arg(SMALL_DISK)
            .arg(disk.path())
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .output()
            .expect("this test needs bwrap, from bubblewrap");
        let told = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && told.contains("1 passed"), "{ran:?}");
        return;
    };
    let to = std::path::PathBuf::from(to);
    fs::write(to.join("kept"), "kept").unwrap();
    let large = Entry {
        kind: Kind::File { size: 17_000_000 },
        ..folder("kept")
    };
    let mut writer = Writer::new(Vec::new());
    writer.entry(&large).unwrap();
    writer.data(&vec![1; 17_000_000]).unwrap();
    writer.end_of_data(17_000_000).unwrap();
    let totals = Totals {
        roots: 1,
        entries: 1,
        size: 17_000_000,
    };
    let refused = receive(&to, &writer.finish().unwrap()[..], totals)
        .err()
        .unwrap();
    assert!(matches!(refused, Refusal::NoSpace(_)), "{refused}");
    assert!(refused.to_string().starts_with("kept: "), "{refused}");
    assert_eq!(names(&to), ["kept"]);
    assert_eq!(fs::read(to.join("kept")).unwrap(), b"kept");
}
