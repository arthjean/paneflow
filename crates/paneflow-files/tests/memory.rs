use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paneflow_files::{
    Budget, Destination, Entry, Kind, Parked, Plan, Problem, Reason, Refusal, Staged, Totals,
    Working, Writer,
};

use crate::copies::{base, link};
use crate::hostile::{file, folder};

struct Watched;

thread_local! {
    static BUDGET: Cell<Option<&'static Budget>> = const { Cell::new(None) };
    static HELD: Cell<isize> = const { Cell::new(0) };
    static LARGE: Cell<isize> = const { Cell::new(0) };
    static MOST_HELD: Cell<isize> = const { Cell::new(0) };
    static MOST_UNCOUNTED: Cell<isize> = const { Cell::new(isize::MIN) };
}

fn changed(bytes: isize) {
    if let Some(budget) = BUDGET.replace(None) {
        let held = HELD.get() + bytes;
        let counted = isize::try_from(budget.used().bytes).unwrap_or(isize::MAX);
        HELD.set(held);
        MOST_HELD.set(MOST_HELD.get().max(held));
        if held >= LARGE.get() {
            MOST_UNCOUNTED.set(MOST_UNCOUNTED.get().max(held - counted));
        }
        BUDGET.set(Some(budget));
    }
}

unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        changed(layout.size().cast_signed());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        changed(-layout.size().cast_signed());
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static MEMORY: Watched = Watched;

fn all_is_counted(shape: &str, at_least: isize, copy: impl FnOnce(&Arc<Budget>)) {
    let budget = Arc::new(Budget::default());
    HELD.set(0);
    LARGE.set(at_least / 2);
    MOST_HELD.set(0);
    MOST_UNCOUNTED.set(isize::MIN);
    BUDGET.set(Some(Box::leak(Box::new(Arc::clone(&budget)))));
    copy(&budget);
    BUDGET.set(None);
    let (held, uncounted) = (MOST_HELD.get(), MOST_UNCOUNTED.get());
    println!("{shape}: at most {held} bytes held, {uncounted} beyond the budget");
    assert!(held >= at_least, "{shape} holds only {held} bytes");
    assert!(uncounted <= 0, "{shape} holds {uncounted} uncounted bytes");
    assert_eq!(budget.used(), paneflow_files::Used::default(), "{shape}");
}

const WIDE: Totals = Totals {
    roots: 2_000_000,
    entries: 2_000_000,
    size: 1_000_000,
};

struct Discarded;

impl Write for Discarded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn receive(budget: &Arc<Budget>, to: &Path, tar: &[u8]) -> Result<(), Refusal> {
    let share = Arc::new(budget.share().unwrap());
    let destination = Destination::find(to, true, WIDE.roots).unwrap();
    let received = Staged::beside(destination, None, Arc::clone(&share))
        .unwrap()
        .receive(tar, WIDE, 0)?;
    let report = received.place(false).unwrap();
    serde_json::to_writer(Discarded, &report).unwrap();
    drop(report);
    drop(share);
    Ok(())
}

fn tar(entries: impl IntoIterator<Item = Entry>) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new());
    for entry in entries {
        writer.entry(&entry).unwrap();
        if let Kind::File { size } = entry.kind {
            writer.data(b"evil").unwrap();
            writer.end_of_data(size).unwrap();
        }
    }
    writer.finish().unwrap()
}

fn records(kind: u8, text: &[u8]) -> Vec<u8> {
    let mut tar = vec![0; 512];
    tar[..1].copy_from_slice(b"r");
    tar[124..135].copy_from_slice(format!("{:011o}", text.len()).as_bytes());
    tar[156] = kind;
    tar[257..265].copy_from_slice(b"ustar\x0000");
    tar[148..156].fill(b' ');
    let sum: u32 = tar.iter().map(|byte| u32::from(*byte)).sum();
    tar[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    tar.extend(text);
    tar.resize(tar.len().next_multiple_of(512), 0);
    tar
}

fn record(key: &str, value: &str) -> Vec<u8> {
    let rest = key.len() + value.len() + 3;
    let length = (rest + 1..rest + 9)
        .find(|length| rest + length.to_string().len() == *length)
        .unwrap();
    format!("{length} {key}={value}\n").into_bytes()
}

fn failure(path: String, message: String) -> Entry {
    Entry {
        kind: Kind::Failed(Problem::new(Reason::Failed, message)),
        ..folder(&path)
    }
}

fn link_to(path: &str, target: String) -> Entry {
    Entry {
        kind: Kind::Link {
            target,
            to_folder: false,
        },
        ..folder(path)
    }
}

fn nested(name: &str, depth: usize) -> impl Iterator<Item = Entry> {
    (1..=depth).map(move |depth| folder(&vec![name; depth].join("/")))
}

#[test]
fn records_of_any_shape_take_the_memory_that_is_counted() {
    const LONG: usize = 1_000_000;

    let told = |json: String| records(b'g', &record("PANEFLOW.failed", &json));
    let fields: String = (0..LONG / 10).map(|at| format!(r#""{at}":0,"#)).collect();
    let nothing = r#""path":"a","reason":"failed","message":"b""#;
    let shapes = [
        ("tiny records", records(b'g', &b"5 a=\n".repeat(LONG / 5))),
        ("tiny names", records(b'x', &b"8 path=\n".repeat(LONG / 8))),
        ("unknown fields", told(format!("{{{fields}{nothing}}}"))),
        (
            "an unknown list",
            told(format!(
                r#"{{"other":[{}0],{nothing}}}"#,
                "0,".repeat(LONG / 2)
            )),
        ),
        (
            "an escaped message",
            told(format!(
                r#"{{"path":"a","reason":"failed","message":"{}"}}"#,
                r"\n".repeat(LONG / 2)
            )),
        ),
        (
            "a long message",
            told(format!(
                r#"{{"path":"a","reason":"failed","message":"{}"}}"#,
                "m".repeat(LONG)
            )),
        ),
        (
            "a name of many parts",
            records(b'x', &record("path", &"a/".repeat(LONG / 2))),
        ),
        (
            "a name of control characters",
            records(b'x', &record("path", &"\u{1}".repeat(LONG))),
        ),
        (
            "a target of many parts",
            records(b'x', &record("linkpath", &"a/".repeat(LONG / 2))),
        ),
    ];
    for (shape, mut bytes) in shapes {
        bytes.extend(tar([link_to("link", "x".into())]));
        let folder_of_test = tempfile::tempdir().unwrap();
        let to = base(&folder_of_test);
        all_is_counted(shape, 900_000, |budget| {
            let _ = receive(budget, &to, &bytes);
        });
    }
}

#[test]
fn a_tree_of_any_shape_is_received_in_the_memory_that_is_counted() {
    let long = "n".repeat(200);
    let shapes: Vec<(&str, isize, Vec<Entry>)> = vec![
        (
            "folders",
            300_000,
            (0..8000).map(|at| folder(&at.to_string())).collect(),
        ),
        (
            "files",
            60_000,
            (0..8000).map(|at| file(&at.to_string())).collect(),
        ),
        (
            "links",
            200_000,
            (0..8000)
                .map(|at| link_to(&at.to_string(), "../x".into()))
                .collect(),
        ),
        (
            "failures",
            1_000_000,
            (0..12_000)
                .map(|at| failure(at.to_string(), "why".into()))
                .collect(),
        ),
        (
            "failures of long names",
            4_500_000,
            (0..12_000)
                .map(|at| failure(format!("{at}{long}"), long.clone()))
                .collect(),
        ),
        ("a deep tree", 100_000, nested("n", 200).collect()),
        (
            "a deep tree of long names",
            1_000_000,
            nested(&long, 120).collect(),
        ),
        (
            "a wide folder in a deep tree",
            1_000_000,
            nested(&long, 20)
                .chain(
                    (0..300)
                        .map(|at| folder(&format!("{}/{at}", vec![long.as_str(); 20].join("/")))),
                )
                .collect(),
        ),
        (
            "names no disk takes",
            1_000_000,
            (0..1000)
                .map(|at| folder(&format!("{at}{}", "\u{1}".repeat(2000))))
                .collect(),
        ),
        (
            "a target of many parts",
            1_000_000,
            vec![link_to("link", "a/".repeat(400_000))],
        ),
    ];
    for (shape, at_least, entries) in shapes {
        let bytes = tar(entries);
        for already_there in [false, true] {
            if already_there && shape != "folders" {
                continue;
            }
            let folder_of_test = tempfile::tempdir().unwrap();
            let to = base(&folder_of_test);
            if already_there {
                fs::write(to.join("0"), "kept").unwrap();
                fs::create_dir(to.join(&long)).unwrap();
            }
            all_is_counted(shape, at_least, |budget| {
                receive(budget, &to, &bytes).unwrap();
            });
        }
    }
}

#[test]
fn copies_that_wait_for_the_others_of_their_batch_take_the_memory_that_is_counted() {
    let shapes: [(&str, Vec<Entry>); 3] = [
        ("waiting files", vec![file("x")]),
        ("waiting folders", vec![folder("x"), folder("x/y")]),
        ("waiting deep trees", nested("deep", 20).collect()),
    ];
    for (shape, entries) in shapes {
        let bytes = tar(entries);
        let folder_of_test = tempfile::tempdir().unwrap();
        let to = base(&folder_of_test).join("to");
        fs::create_dir(&to).unwrap();
        let journal = base(&folder_of_test).join("journal");
        let names: Vec<String> = (0..150).map(|at| format!("{at}")).collect();
        all_is_counted(shape, 40_000, |budget| {
            let share = Arc::new(budget.share().unwrap());
            let into = Destination::find(&to, true, 1).unwrap();
            let kept: usize = names
                .iter()
                .map(|name| Parked::MOST_MEMORY + name.len())
                .sum();
            share.take(kept).unwrap();
            let mut waiting = Vec::with_capacity(names.len());
            for name in &names {
                let _working = Working::on(&share, Working::TO_RECEIVE).unwrap();
                let named = into.named(name).unwrap();
                let received = Staged::beside(named, Some(&journal), Arc::clone(&share))
                    .unwrap()
                    .receive(&*bytes, WIDE, 0)
                    .unwrap();
                waiting.push(Box::new(received.park()));
            }
            for parked in waiting {
                parked.place_under_a_free_name().unwrap();
            }
        });
        assert_eq!(fs::read_dir(&to).unwrap().count(), names.len());
    }
}

struct CutAfter<'a>(&'a [u8]);

impl Read for CutAfter<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buffer)? {
            0 => Err(io::ErrorKind::ConnectionAborted.into()),
            count => Ok(count),
        }
    }
}

#[test]
fn a_copy_that_is_cut_cleans_up_in_the_memory_that_is_counted() {
    let entries: Vec<Entry> = nested("deep", 100)
        .chain((0..3000).map(|at| folder(&at.to_string())))
        .collect();
    let bytes = tar(entries);
    let folder_of_test = tempfile::tempdir().unwrap();
    let to = base(&folder_of_test);
    all_is_counted("a cut copy", 300_000, |budget| {
        let share = Arc::new(budget.share().unwrap());
        let destination = Destination::find(&to, true, WIDE.roots).unwrap();
        let cut = Staged::beside(destination, None, Arc::clone(&share))
            .unwrap()
            .receive(CutAfter(&bytes[..bytes.len() - 1024]), WIDE, 0);
        assert!(matches!(cut, Err(Refusal::Cut(_))));
    });
    assert_eq!(fs::read_dir(&to).unwrap().count(), 0);
}

fn send(budget: &Arc<Budget>, sources: &[PathBuf]) -> Result<u64, Problem> {
    let plan = Plan::new(sources, true, budget.share().unwrap(), &|| true)?;
    Ok(plan.pack(Discarded).unwrap())
}

struct TreeToSend {
    long_names: usize,
    levels: usize,
    level: &'static str,
    link_target: usize,
}

impl TreeToSend {
    const AS_DEEP_AS_WINDOWS_TAKES: Self = Self {
        long_names: 120,
        ..Self::WITHIN_THE_PATHS_OF_LINUX
    };
    const WITHIN_THE_PATHS_OF_LINUX: Self = Self {
        long_names: 15,
        levels: 510,
        level: "deep",
        link_target: 3000,
    };
    const WITHIN_THE_PATHS_OF_MACOS: Self = Self {
        long_names: 4,
        levels: 400,
        level: "d",
        link_target: 1000,
    };
}

#[test]
fn a_tree_of_any_shape_is_sent_in_the_memory_that_is_counted() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let wide = root.join("wide");
    fs::create_dir(&wide).unwrap();
    for at in 0..5000 {
        fs::write(wide.join(at.to_string()), "").unwrap();
    }
    let shape = if cfg!(windows) {
        &TreeToSend::AS_DEEP_AS_WINDOWS_TAKES
    } else if cfg!(target_os = "macos") {
        &TreeToSend::WITHIN_THE_PATHS_OF_MACOS
    } else {
        &TreeToSend::WITHIN_THE_PATHS_OF_LINUX
    };
    let mut deep = root.join("deep");
    for _ in 0..shape.long_names {
        deep.push("n".repeat(200));
    }
    fs::create_dir_all(&deep).unwrap();
    for at in 0..1000 {
        fs::create_dir(deep.join(at.to_string())).unwrap();
    }
    let too_deep = root.join("too deep");
    let last = (0..shape.levels).fold(too_deep.clone(), |path, _| path.join(shape.level));
    fs::create_dir_all(&last).unwrap();
    for at in 0..1000 {
        fs::create_dir(last.join(at.to_string())).unwrap();
    }
    let links = root.join("links");
    fs::create_dir(&links).unwrap();
    let target = "t".repeat(shape.link_target);
    link(&target, &links.join("link"), false);

    for (shape, at_least, tree) in [
        ("a wide folder", 150_000, &wide),
        ("long paths", 100_000, &root.join("deep")),
        ("folders too deep", 100_000, &too_deep),
        ("links", (shape.link_target * 10 / 3).cast_signed(), &links),
    ] {
        all_is_counted(shape, at_least, |budget| {
            send(budget, std::slice::from_ref(tree)).unwrap();
        });
    }

    let every: Vec<PathBuf> = (0..5000).map(|at| wide.join(at.to_string())).collect();
    all_is_counted("many sources", 700_000, |budget| {
        assert_eq!(send(budget, &every).unwrap(), 0);
    });
    let mut longer = root.join("wide");
    longer.push("*");
    for (shape, pattern) in [
        ("a pattern", longer),
        ("a pattern that climbs", {
            let mut path = root.join("*");
            path.push("*");
            for _ in 0..200 {
                path.push("..");
            }
            path
        }),
    ] {
        let at_least = if cfg!(windows) && shape.ends_with("climbs") {
            0
        } else {
            300_000
        };
        all_is_counted(shape, at_least, |budget| {
            let share = budget.share().unwrap();
            let _ = paneflow_files::expand(&pattern, &share, &|| true);
        });
    }
}

#[cfg(target_os = "linux")]
#[test]
fn folders_that_cannot_be_read_take_no_more_memory_than_others() {
    use std::os::unix::fs::PermissionsExt;

    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let mut deep = root.join("deep");
    for _ in 0..15 {
        deep.push("d".repeat(250));
    }
    fs::create_dir_all(&deep).unwrap();
    for at in 0..5000 {
        let folder = deep.join(at.to_string());
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    }
    all_is_counted("unreadable folders", 300_000, |budget| {
        let share = budget.share().unwrap();
        let plan = Plan::new(&[root.join("deep")], true, share, &|| true).unwrap();
        assert!(HELD.get() < 1_000_000, "{}", HELD.get());
        assert_eq!(plan.pack(Discarded).unwrap(), 5000);
    });
}

#[cfg(any(windows, target_os = "linux"))]
fn holds_less_than(most: isize, shape: &str, act: impl FnOnce()) {
    HELD.set(0);
    LARGE.set(isize::MAX);
    MOST_HELD.set(0);
    BUDGET.set(Some(Box::leak(Box::default())));
    act();
    BUDGET.set(None);
    let held = MOST_HELD.get();
    println!("{shape}: at most {held} bytes held");
    assert!(held < most, "{shape} holds {held} bytes");
}

#[cfg(windows)]
#[test]
fn a_tree_the_trash_refuses_is_measured_without_its_names() {
    use paneflow_files::{SystemTrash, Trash};

    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let below_long_names = root.join("long");
    let mut deep = below_long_names.clone();
    for _ in 0..15 {
        deep.push("d".repeat(250));
    }
    let beside_a_long_name = root.join("wide");
    let holds_folders = root.join("steps");
    let last = (0..60).fold(holds_folders.clone(), |path, _| path.join("z"));
    for folder in [&deep, &beside_a_long_name, &last] {
        fs::create_dir_all(folder).unwrap();
        for at in 0..5000 {
            fs::File::create(folder.join(at.to_string())).unwrap();
        }
    }
    for folder in [&beside_a_long_name, &last] {
        fs::File::create(folder.join("z".repeat(250))).unwrap();
    }
    for (shape, tree) in [
        ("a trash of long paths", &below_long_names),
        ("a trash of a wide folder", &beside_a_long_name),
        ("a trash of a deep tree", &holds_folders),
    ] {
        holds_less_than(300_000, shape, || {
            let refused = SystemTrash.take(tree).unwrap_err();
            assert_eq!(refused.reason, Reason::Unsupported);
        });
        assert!(tree.exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_wide_tree_goes_to_the_trash_without_its_names() {
    use paneflow_files::{SystemTrash, Trash};

    let folder_of_test = tempfile::tempdir().unwrap();
    let root = base(&folder_of_test);
    let tree = root.join("wide");
    fs::create_dir(&tree).unwrap();
    for at in 0..5000 {
        fs::File::create(tree.join(at.to_string())).unwrap();
    }
    unsafe { std::env::set_var("XDG_DATA_HOME", root.join("data")) };
    holds_less_than(200_000, "a trash of a wide folder", || {
        SystemTrash.take(&tree).unwrap();
    });
    assert!(root.join("data/Trash/files/wide/4999").exists());
}

#[test]
fn a_copy_left_by_a_crash_is_cleaned_up_in_the_memory_that_is_counted() {
    let folder_of_test = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(folder_of_test.path()).unwrap();
    let left = root.join(format!(".paneflow-copy-{}", "a".repeat(32)));
    let wide = left.join("wide");
    let deep = (0..100).fold(left.join("deep"), |path, _| path.join("d".repeat(200)));
    fs::create_dir_all(&wide).unwrap();
    if cfg!(windows) {
        fs::create_dir_all(&deep).unwrap();
    }
    for at in 0..15_000 {
        fs::File::create(wide.join(format!("{at}{}", "n".repeat(200)))).unwrap();
    }
    #[cfg(unix)]
    fs::set_permissions(&wide, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
    let journal = root.join("journal");
    fs::create_dir(&journal).unwrap();
    fs::write(journal.join("note"), left.as_os_str().as_encoded_bytes()).unwrap();
    let sweep =
        |budget: &Arc<Budget>| paneflow_files::sweep(paneflow_files::left_behind(&journal), budget);
    let full = Arc::new(Budget::default());
    let others: Vec<_> = (0..40).map(|_| full.share().unwrap()).collect();
    for other in &others {
        while other.take(64 * 1024).is_ok() {}
    }
    sweep(&full);
    assert_eq!(fs::read_dir(&wide).unwrap().count(), 15_000);
    assert_eq!(fs::read_dir(&journal).unwrap().count(), 1);
    all_is_counted("a cleanup after a crash", 3_000_000, sweep);
    assert!(!left.exists());
    assert_eq!(fs::read_dir(&journal).unwrap().count(), 0);
}
