use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use super::{IMAGE_PAGE_PLACEMENTS, IMAGE_PIXELS, IMAGE_STORAGE, PAGE, SCREEN, TERMINAL};
use crate::constructor::tests::{AllocationState, tracked_allocator};
use crate::snapshot_codec::tests::{records, sealed};
use crate::{
    DisplayTerminal, GhosttyError, ImageLimits, Result, SnapshotDecoder, SnapshotRestore,
    TerminalAppearance, WindowSize, snapshot_length,
};

type Records = Vec<(u16, Vec<u8>)>;

struct Counted;

thread_local! {
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

fn count(bytes: usize) {
    let _ = ASKED.try_with(|asked| asked.set(asked.get().saturating_add(bytes)));
}

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(block, layout, size) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

const HISTORY: u16 = 4;
const TITLE: &str = "a title";
const FOLDER: &str = "file:///C:/dev/here";
const LINK: &str = "https://example.invalid/open";
const LINK_NAME: &str = "a-name";
const LINES: usize = 3_000;
const A_REFUSAL: usize = 1024;

#[cfg(windows)]
fn peak_memory() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let read = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) };
    assert_ne!(read, 0);
    counters.PeakPagefileUsage
}

#[cfg(target_os = "linux")]
fn peak_memory() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").expect("the status of the test");
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmPeak:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse::<usize>().ok())
        .expect("a peak");
    peak * 1024
}

#[cfg(target_os = "macos")]
fn peak_memory() -> usize {
    let this_process = i32::try_from(std::process::id()).expect("a process id");
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let read = unsafe {
        libc::proc_pid_rusage(this_process, libc::RUSAGE_INFO_V4, (&raw mut usage).cast())
    };
    assert_eq!(read, 0);
    usize::try_from(usage.ri_lifetime_max_phys_footprint).expect("a peak")
}

fn image(keys: &str, pixels: usize) -> String {
    format!("\x1b_G{keys};{}\x1b\\", "AAAA".repeat(pixels))
}

fn source(link: &str) -> DisplayTerminal {
    let size = WindowSize::new(40, 6, 8, 16).expect("a size");
    let mut terminal =
        DisplayTerminal::new(size, 10_000, TerminalAppearance::default()).expect("a terminal");
    terminal.set_image_limits(ImageLimits::SHARED).expect("images");
    terminal
        .set_scrollback_max_bytes(Some(64 * 1024 * 1024))
        .expect("a limit");
    let mut output = format!("\x1b]2;{TITLE}\x07\x1b]7;{FOLDER}\x07\x1b]4;1;rgb:12/34/56\x07");
    output += &image("a=T,f=24,s=1,v=1,i=1,q=2", 1);
    for line in 0..LINES {
        output += &format!("\x1b]8;;https://example.invalid/{line}\x07line {line:04}\x1b]8;;\x07\r\n");
    }
    output += &image("a=T,f=24,s=32,v=32,i=2,q=2", 1024);
    output += &image("a=f,f=24,s=32,v=32,i=2,z=40,q=2", 1024);
    output += &format!("\x1b7\x1b[?1049h\x1b7\x1b]8;{link};{LINK}\x07the other scr");
    output += &image("a=T,f=24,s=1,v=1,i=3,q=2", 1);
    output += &image("a=t,f=24,s=2,v=1,i=4,m=1,q=2", 1);
    terminal.feed(output.as_bytes()).expect("output");
    terminal
}

fn copy() -> Records {
    copy_with_link(&format!("id={LINK_NAME}"))
}

fn copy_with_link(link: &str) -> Records {
    let snapshot = source(link).encode_snapshot().expect("a copy");
    let records = records(&snapshot);
    assert_eq!(sealed(&records), snapshot, "the forger writes real copies");
    records
}

fn open(snapshot: &[u8]) -> Result<DisplayTerminal> {
    open_with(SnapshotDecoder::from_bytes(snapshot)?)
}

fn asked_to_open(snapshot: &[u8]) -> usize {
    let state = AllocationState::default();
    let allocator = tracked_allocator(&state);
    let before = ASKED.get();
    let decoder = unsafe { SnapshotDecoder::from_bytes_with_allocator(snapshot, &allocator) };
    drop(decoder.and_then(open_with));
    ASKED.get() - before
}

fn open_with(mut decoder: SnapshotDecoder<'_>) -> Result<DisplayTerminal> {
    decoder.set_compress_history(true)?;
    decoder.set_image_limits(ImageLimits::SHARED)?;
    decoder.decode(SnapshotRestore {
        cell_width: 8,
        cell_height: 16,
        max_scrollback: None,
        appearance: TerminalAppearance::default(),
    })?;
    Ok(decoder.into_terminal().expect("a terminal"))
}

fn payload(records: &mut Records, tag: u16) -> &mut Vec<u8> {
    let found = records.iter_mut().find(|(other, _)| *other == tag);
    &mut found.expect("a record").1
}

fn length_before(payload: &[u8], text: &str) -> usize {
    let at = payload
        .windows(text.len())
        .rposition(|window| window == text.as_bytes())
        .expect("the text");
    let length = u32::try_from(text.len()).expect("a length").to_le_bytes();
    assert_eq!(payload[at - 4..at], length);
    at - 4
}

fn assert_refused_within_its_size(name: &str, records: &Records) {
    let snapshot = sealed(records);
    let before = peak_memory();
    let opened = open(&snapshot).map(drop);
    let reserved = peak_memory() - before;
    assert!(
        cfg!(target_os = "macos") || reserved <= snapshot.len(),
        "{name}: {reserved} bytes reserved for a copy of {}, {opened:?}",
        snapshot.len()
    );
    let asked = asked_to_open(&snapshot) - asked_to_open(&[]);
    assert!(
        asked <= A_REFUSAL,
        "{name}: {asked} bytes asked for a refused copy, {opened:?}"
    );
    assert!(
        matches!(opened, Err(GhosttyError::InvalidSnapshot(_))),
        "{name}: {opened:?}"
    );
    let mut unread = snapshot.as_slice();
    let measured = snapshot_length(|buffer| std::io::Read::read(&mut unread, buffer));
    assert!(
        matches!(measured, Err(GhosttyError::InvalidSnapshot(_))),
        "{name}: {measured:?}"
    );
}

fn assert_text_refused(mut forged: Records, tag: u16, text: &str) {
    let (_, payload) = forged
        .iter_mut()
        .rfind(|(other, _)| *other == tag)
        .expect("a record");
    let at = length_before(payload, text);
    payload[at..at + 4].fill(0xff);
    assert_refused_within_its_size(text, &forged);
}

#[test]
fn a_title_longer_than_its_record_is_refused() {
    assert_text_refused(copy(), TERMINAL, TITLE);
}

#[test]
fn a_folder_longer_than_its_record_is_refused() {
    assert_text_refused(copy(), TERMINAL, FOLDER);
}

#[test]
fn a_named_cursor_link_longer_than_its_record_is_refused() {
    assert_text_refused(copy(), SCREEN, LINK);
}

#[test]
fn the_name_of_a_cursor_link_longer_than_its_record_is_refused() {
    assert_text_refused(copy(), SCREEN, LINK_NAME);
}

#[test]
fn an_unnamed_cursor_link_longer_than_its_record_is_refused() {
    assert_text_refused(copy_with_link(""), SCREEN, LINK);
}

#[test]
fn a_title_one_byte_longer_than_its_record_is_refused() {
    let mut forged = copy();
    let terminal = payload(&mut forged, TERMINAL);
    let at = length_before(terminal, TITLE);
    terminal[at] += 1;
    assert_refused_within_its_size("title", &forged);
}

#[test]
fn pixels_longer_than_their_record_are_refused() {
    let mut forged = copy();
    let storage = payload(&mut forged, IMAGE_STORAGE);
    let (width, height) = (4096u32, 2048u32);
    let length = u64::from(width) * u64::from(height) * 3;
    storage[27..31].copy_from_slice(&width.to_le_bytes());
    storage[31..35].copy_from_slice(&height.to_le_bytes());
    storage[37..45].copy_from_slice(&length.to_le_bytes());
    let first = storage[19..23].to_vec();
    let (_, pixels) = forged
        .iter_mut()
        .find(|(tag, payload)| *tag == IMAGE_PIXELS && payload[2..6] == first)
        .expect("the pixels");
    pixels[10..18].copy_from_slice(&length.to_le_bytes());
    assert_refused_within_its_size("pixels", &forged);
}

#[test]
fn more_image_entries_than_a_record_holds_are_refused() {
    let honest = copy();
    let animated = honest
        .iter()
        .find(|(tag, _)| *tag == IMAGE_STORAGE)
        .and_then(|(_, storage)| {
            let entries = [19, 46];
            entries.into_iter().find(|entry| storage[entry + 26] != 0)
        })
        .expect("an animation");
    for (name, tag, at) in [
        ("images", IMAGE_STORAGE, 10),
        ("placements", IMAGE_STORAGE, 14),
        ("frames", IMAGE_STORAGE, animated + 27 + 17),
        ("placements of a page", IMAGE_PAGE_PLACEMENTS, 2),
    ] {
        let mut forged = honest.clone();
        payload(&mut forged, tag)[at..at + 4].fill(0xff);
        assert_refused_within_its_size(name, &forged);
    }
}

#[test]
fn image_entries_that_need_more_memory_than_a_terminal_gets_are_refused() {
    let honest = copy();
    let storage = honest
        .iter()
        .position(|(tag, _)| *tag == IMAGE_STORAGE)
        .expect("images");
    let entry = honest[storage].1[19..46].to_vec();
    assert_eq!(entry[26], 0, "a still image");
    for (count, opens) in [(100_000u32, true), (1_000_000, false)] {
        let mut forged = honest.clone();
        let payload = &mut forged[storage].1;
        payload.truncate(10);
        payload.extend(count.to_le_bytes());
        payload.extend([0; 5]);
        for id in 1..=count {
            payload.extend(id.to_le_bytes());
            payload.extend(&entry[4..]);
        }
        let snapshot = sealed(&forged);
        let before = peak_memory();
        let opened = open(&snapshot).map(drop);
        let reserved = peak_memory() - before;
        if opens {
            opened.expect("many small images");
        } else {
            assert!(
                matches!(opened, Err(GhosttyError::LimitExceeded { .. })),
                "{opened:?}"
            );
            assert!(reserved <= snapshot.len(), "{reserved}");
        }
    }
}

#[test]
fn counts_that_the_records_do_not_back_reserve_little() {
    let honest = copy();
    let room = 16 * 1024 * 1024;
    for (name, tag, count) in [
        ("pages of a screen", SCREEN, 2..4),
        ("pages of a history", HISTORY, 2..6),
        ("styles of a page", PAGE, 4..6),
        ("links of a page", PAGE, 6..8),
    ] {
        let mut forged = honest.clone();
        payload(&mut forged, tag)[count].fill(0xff);
        let snapshot = sealed(&forged);
        let before = peak_memory();
        assert!(open(&snapshot).is_err(), "{name}");
        let reserved = peak_memory() - before;
        assert!(reserved <= room, "{name}: {reserved}");
    }
}

#[test]
fn a_copy_with_every_kind_of_text_and_image_comes_back_byte_for_byte() {
    let snapshot = source(&format!("id={LINK_NAME}")).encode_snapshot().expect("a copy");
    let mut restored = open(&snapshot).expect("the copy opens");
    assert_eq!(restored.encode_snapshot().expect("a copy"), snapshot);
    restored.feed(b"\x1b[?1049l").expect("the shell");
    let content = restored.snapshot().expect("the screen");
    assert!(content.history_size > LINES - 10, "{}", content.history_size);
}
