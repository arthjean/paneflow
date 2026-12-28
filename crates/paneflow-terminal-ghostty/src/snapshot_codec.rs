use std::ffi::c_void;
use std::io::{BufReader, Read};

use paneflow_libghostty_sys as sys;

use crate::batch::{Slot, get_multi};
use crate::callbacks::{self, CallbackState};
use crate::constructor::{
    configure_appearance, configure_safety_limits, configure_scrollback, scrollback_max_lines,
};
use crate::engine::{DisplayTerminal, resize_terminal};
use crate::handles::{OwnedHandle, check};
use crate::kitty::ImageLimits;
use crate::limits::{MAX_SCROLLBACK_ROWS, MAX_SNAPSHOT_BYTES};
use crate::snapshot_room::measure;
use crate::{GhosttyError, Result, TerminalAppearance, WindowSize};

#[derive(Clone, Copy, Debug)]
pub struct SnapshotRestore {
    pub cell_width: u32,
    pub cell_height: u32,
    pub max_scrollback: Option<usize>,
    pub appearance: TerminalAppearance,
}

impl DisplayTerminal {
    pub fn encode_snapshot(&self) -> Result<Vec<u8>> {
        let mut pointer: *mut u8 = std::ptr::null_mut();
        let mut len = 0usize;
        let result = unsafe {
            sys::ghostty_snapshot_encode_alloc(
                self.terminal.raw(),
                std::ptr::null(),
                &mut pointer,
                &mut len,
            )
        };
        check("snapshot_encode_alloc", result)?;
        if pointer.is_null() {
            return Err(GhosttyError::AbiMismatch(
                "snapshot_encode_alloc returned a null buffer".into(),
            ));
        }
        let copied = unsafe { std::slice::from_raw_parts(pointer, len) }.to_vec();
        unsafe { sys::ghostty_free(std::ptr::null(), pointer, len) };
        if copied.len() > MAX_SNAPSHOT_BYTES {
            return Err(GhosttyError::LimitExceeded {
                resource: "encoded snapshot",
                limit: MAX_SNAPSHOT_BYTES,
            });
        }
        Ok(copied)
    }

    pub fn encode_snapshot_size(&self) -> Result<usize> {
        let mut needed = 0usize;
        let result = unsafe {
            sys::ghostty_snapshot_encode_buf(
                self.terminal.raw(),
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if result != sys::GhosttyResult_GHOSTTY_OUT_OF_SPACE {
            check("snapshot_encode_buf_size", result)?;
        }
        Ok(needed)
    }
}

pub fn snapshot_length<R>(read: R) -> Result<usize>
where
    R: FnMut(&mut [u8]) -> std::io::Result<usize>,
{
    struct Source<R>(R);
    impl<R: FnMut(&mut [u8]) -> std::io::Result<usize>> Read for Source<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            (self.0)(buffer)
        }
    }
    Ok(measure(BufReader::new(Source(read)))?.length)
}

#[derive(Clone, Copy, Default)]
struct DecoderOptions {
    max_continuation_bytes: Option<usize>,
    retain_continuation: Option<bool>,
    compress_history: bool,
}

pub struct SnapshotDecoder<'src> {
    raw: sys::GhosttySnapshotDecoder,
    snapshot: &'src [u8],
    kept_until: Option<usize>,
    options: DecoderOptions,
    scrollback_max_bytes: Option<usize>,
    images: ImageLimits,
    terminal: Option<DisplayTerminal>,
}

impl Drop for SnapshotDecoder<'_> {
    fn drop(&mut self) {
        unsafe { sys::ghostty_snapshot_decoder_free(self.raw) };
    }
}

impl<'src> SnapshotDecoder<'src> {
    pub fn from_bytes(snapshot: &'src [u8]) -> Result<Self> {
        unsafe { Self::from_bytes_with_allocator(snapshot, std::ptr::null()) }
    }

    pub(crate) unsafe fn from_bytes_with_allocator(
        snapshot: &'src [u8],
        allocator: *const sys::GhosttyAllocator,
    ) -> Result<Self> {
        crate::abi::validate()?;
        let kept_until = measure(snapshot)?.kept_until;
        let mut raw: sys::GhosttySnapshotDecoder = std::ptr::null_mut();
        let result = unsafe {
            sys::ghostty_snapshot_decoder_new_buf(
                allocator,
                &mut raw,
                snapshot.as_ptr(),
                snapshot.len(),
            )
        };
        check("snapshot_decoder_new_buf", result)?;
        if raw.is_null() {
            return Err(GhosttyError::AbiMismatch(
                "snapshot decoder constructor returned a null handle".into(),
            ));
        }
        Ok(Self {
            raw,
            snapshot,
            kept_until,
            options: DecoderOptions::default(),
            scrollback_max_bytes: None,
            images: ImageLimits::NONE,
            terminal: None,
        })
    }

    pub fn set_max_continuation_bytes(&mut self, bytes: usize) -> Result<()> {
        let result = unsafe {
            sys::ghostty_snapshot_decoder_set(
                self.raw,
                sys::GhosttySnapshotDecoderOption_GHOSTTY_SNAPSHOT_DECODER_OPT_MAX_CONTINUATION_BYTES,
                (&raw const bytes).cast::<c_void>(),
            )
        };
        check("snapshot_decoder_set_max_continuation_bytes", result)?;
        self.options.max_continuation_bytes = Some(bytes);
        Ok(())
    }

    pub fn set_retain_continuation(&mut self, retain: bool) -> Result<()> {
        let result = unsafe {
            sys::ghostty_snapshot_decoder_set(
                self.raw,
                sys::GhosttySnapshotDecoderOption_GHOSTTY_SNAPSHOT_DECODER_OPT_RETAIN_CONTINUATION,
                (&raw const retain).cast::<c_void>(),
            )
        };
        check("snapshot_decoder_set_retain_continuation", result)?;
        self.options.retain_continuation = Some(retain);
        Ok(())
    }

    pub fn set_compress_history(&mut self, compress: bool) -> Result<()> {
        let result = unsafe {
            sys::ghostty_snapshot_decoder_set(
                self.raw,
                sys::GhosttySnapshotDecoderOption_GHOSTTY_SNAPSHOT_DECODER_OPT_COMPRESS_HISTORY,
                (&raw const compress).cast::<c_void>(),
            )
        };
        check("snapshot_decoder_set_compress_history", result)?;
        self.options.compress_history = compress;
        Ok(())
    }

    pub fn set_scrollback_max_bytes(&mut self, bytes: usize) {
        self.scrollback_max_bytes = Some(bytes);
    }

    pub fn set_image_limits(&mut self, limits: ImageLimits) -> Result<()> {
        let result = unsafe {
            sys::ghostty_snapshot_decoder_set(
                self.raw,
                sys::GhosttySnapshotDecoderOption_GHOSTTY_SNAPSHOT_DECODER_OPT_KITTY_IMAGE_STORAGE_LIMIT,
                (&raw const limits.storage_bytes).cast::<c_void>(),
            )
        };
        check("snapshot_decoder_set_image_storage_limit", result)?;
        self.images = limits;
        Ok(())
    }

    pub fn decode(&mut self, restore: SnapshotRestore) -> Result<&mut DisplayTerminal> {
        if self.terminal.is_some() {
            return Err(GhosttyError::AbiMismatch(
                "snapshot_decoder_decode called on a decoder that already produced a terminal"
                    .into(),
            ));
        }
        if restore
            .max_scrollback
            .is_some_and(|lines| lines > MAX_SCROLLBACK_ROWS)
        {
            return Err(GhosttyError::LimitExceeded {
                resource: "scrollback rows",
                limit: MAX_SCROLLBACK_ROWS,
            });
        }
        let mut terminal = self.decode_screens(restore)?;
        let max_bytes = match (self.scrollback_max_bytes, terminal.scrollback_max_bytes()?) {
            (Some(ceiling), Some(carried)) => Some(ceiling.min(carried)),
            (ceiling, carried) => ceiling.or(carried),
        };
        terminal.set_scrollback_max_bytes(None)?;
        while self.decode_next(&mut terminal)? {}
        let restored_pages = terminal.memory_usage()?.primary_pages;
        terminal.set_scrollback_max_bytes(max_bytes)?;
        if terminal.memory_usage()?.primary_pages < restored_pages {
            drop(terminal);
            terminal = self.decode_with_room_for_every_page(restore)?;
        }
        Ok(self.terminal.insert(terminal))
    }

    pub(crate) fn decode_untouched(&mut self) -> Result<OwnedHandle<sys::GhosttyTerminal>> {
        if self.kept_until.is_some() {
            return Err(GhosttyError::LimitExceeded {
                resource: "restored snapshot memory",
                limit: crate::limits::MAX_RESTORED_SCREEN_BYTES,
            });
        }
        let mut raw: sys::GhosttyTerminal = std::ptr::null_mut();
        let result = unsafe { sys::ghostty_snapshot_decoder_decode(self.raw, &mut raw) };
        check("snapshot_decoder_decode", result)?;
        if raw.is_null() {
            return Err(GhosttyError::AbiMismatch(
                "snapshot decoder returned a null terminal".into(),
            ));
        }
        Ok(unsafe { OwnedHandle::from_raw(raw, sys::ghostty_terminal_free) })
    }

    fn decode_screens(&mut self, restore: SnapshotRestore) -> Result<DisplayTerminal> {
        let mut raw_terminal: sys::GhosttyTerminal = std::ptr::null_mut();
        let result = unsafe { sys::ghostty_snapshot_decoder_ready(self.raw, &mut raw_terminal) };
        check("snapshot_decoder_ready", result)?;
        unsafe { adopt(raw_terminal, restore, self.images) }
    }

    fn consumed(&self) -> Result<usize> {
        let mut offset = 0usize;
        let result = unsafe {
            sys::ghostty_snapshot_decoder_get(
                self.raw,
                sys::GhosttySnapshotDecoderData_GHOSTTY_SNAPSHOT_DECODER_DATA_SOURCE_OFFSET,
                (&raw mut offset).cast::<c_void>(),
            )
        };
        check("snapshot_decoder_get_source_offset", result)?;
        Ok(offset)
    }

    fn decode_next(&mut self, terminal: &mut DisplayTerminal) -> Result<bool> {
        if let Some(end) = self.kept_until
            && self.consumed()? >= end
        {
            let restored = terminal.memory_usage()?.primary_virtual_bytes;
            terminal.set_scrollback_max_bytes(Some(usize::try_from(restored).unwrap_or(usize::MAX)))?;
            self.kept_until = None;
        }
        let result = unsafe { sys::ghostty_snapshot_decoder_next(self.raw) };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(false);
        }
        check("snapshot_decoder_next", result)?;
        Ok(true)
    }

    fn decode_with_room_for_every_page(&self, restore: SnapshotRestore) -> Result<DisplayTerminal> {
        let mut decoder = Self::from_bytes(self.snapshot)?;
        if let Some(bytes) = self.options.max_continuation_bytes {
            decoder.set_max_continuation_bytes(bytes)?;
        }
        if let Some(retain) = self.options.retain_continuation {
            decoder.set_retain_continuation(retain)?;
        }
        decoder.set_image_limits(self.images)?;
        let mut terminal = decoder.decode_screens(restore)?;
        terminal.set_scrollback_max_bytes(None)?;
        let mut resident = terminal.memory_usage()?.primary_resident_bytes;
        let mut page_bytes = resident;
        while decoder.decode_next(&mut terminal)? {
            page_bytes += terminal.memory_usage()?.primary_resident_bytes - resident;
            if self.options.compress_history {
                terminal.compress_step()?;
            }
            resident = terminal.memory_usage()?.primary_resident_bytes;
        }
        terminal.set_scrollback_max_bytes(Some(usize::try_from(page_bytes).unwrap_or(usize::MAX)))?;
        Ok(terminal)
    }

    #[must_use]
    pub fn into_terminal(mut self) -> Option<DisplayTerminal> {
        self.terminal.take()
    }
}

unsafe fn adopt(
    raw: sys::GhosttyTerminal,
    restore: SnapshotRestore,
    images: ImageLimits,
) -> Result<DisplayTerminal> {
    if raw.is_null() {
        return Err(GhosttyError::AbiMismatch(
            "snapshot decoder returned a null terminal".into(),
        ));
    }
    let terminal = unsafe { OwnedHandle::from_raw(raw, sys::ghostty_terminal_free) };
    let mut cols = 0u16;
    let mut rows = 0u16;
    let mut width_px = 0u32;
    let mut height_px = 0u32;
    use sys as s;
    unsafe {
        get_multi(
            "terminal_get_multi",
            terminal.raw(),
            sys::ghostty_terminal_get_multi,
            [
                Slot::new(s::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLS, &mut cols),
                Slot::new(s::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_ROWS, &mut rows),
                Slot::new(s::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_WIDTH_PX, &mut width_px),
                Slot::new(s::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_HEIGHT_PX, &mut height_px),
            ],
        )?;
    }
    let size = WindowSize {
        cols,
        rows,
        cell_width: carried_cell(width_px, cols, restore.cell_width),
        cell_height: carried_cell(height_px, rows, restore.cell_height),
    }
    .validate()?;
    let mut callbacks = Box::new(unsafe {
        CallbackState::new(size, restore.appearance.color_scheme, std::ptr::null())?
    });
    callbacks::install(terminal.raw(), (&mut *callbacks) as *mut CallbackState)?;
    let max_scrollback = match restore.max_scrollback {
        Some(lines) => lines,
        None => scrollback_max_lines(terminal.raw())?
            .map_or(MAX_SCROLLBACK_ROWS, |carried| carried.min(MAX_SCROLLBACK_ROWS)),
    };
    configure_scrollback(terminal.raw(), max_scrollback)?;
    configure_safety_limits(terminal.raw(), images)?;
    configure_appearance(terminal.raw(), restore.appearance)?;
    resize_terminal(terminal.raw(), size)?;
    unsafe { DisplayTerminal::assemble(terminal, callbacks, std::ptr::null()) }
}

fn carried_cell(pixels: u32, cells: u16, fallback: u32) -> u32 {
    match pixels.checked_div(u32::from(cells)) {
        Some(cell) if cell > 0 => cell,
        _ => fallback,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::limits::MAX_RESTORED_SCREEN_BYTES;
    use crate::{Point, Rgb};

    fn restore() -> SnapshotRestore {
        SnapshotRestore {
            cell_width: 8,
            cell_height: 16,
            max_scrollback: Some(100),
            appearance: TerminalAppearance::default(),
        }
    }

    fn terminal(cols: usize, rows: usize) -> DisplayTerminal {
        let size = WindowSize::new(cols, rows, 8, 16).expect("valid terminal size");
        DisplayTerminal::new(size, 100, TerminalAppearance::default())
            .expect("terminal must initialize")
    }

    fn visible(terminal: &mut DisplayTerminal) -> String {
        terminal
            .snapshot()
            .expect("snapshot must render")
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect()
    }

    #[test]
    fn a_round_trip_restores_the_grid_cursor_and_scrollback() {
        let mut source = terminal(12, 3);
        source
            .feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfi\x1b[1;32mve")
            .expect("fixture output must parse");
        let before = visible(&mut source);
        let history = source.snapshot().expect("snapshot").history_size;
        let cursor = source.snapshot().expect("snapshot").cursor.point;
        assert!(history > 0, "the fixture must overflow into scrollback");

        let encoded = source.encode_snapshot().expect("terminal must encode");
        let mut decoder = SnapshotDecoder::from_bytes(&encoded).expect("decoder must open");
        decoder.decode(restore()).expect("snapshot must decode");
        let mut restored = decoder.into_terminal().expect("decode produces a terminal");

        assert_eq!(visible(&mut restored), before);
        let content = restored.snapshot().expect("restored snapshot");
        assert_eq!(content.history_size, history);
        assert_eq!(content.cursor.point, cursor);
        assert_ne!(cursor, Point::new(0, 0));
    }

    #[test]
    fn styling_survives_a_round_trip() {
        let mut source = terminal(10, 2);
        source
            .feed(b"\x1b[38;2;10;20;30mx\x1b[0m")
            .expect("styled output must parse");

        let encoded = source.encode_snapshot().expect("terminal must encode");
        let mut decoder = SnapshotDecoder::from_bytes(&encoded).expect("decoder must open");
        decoder.decode(restore()).expect("snapshot must decode");
        let mut restored = decoder.into_terminal().expect("decode produces a terminal");

        let content = restored.snapshot().expect("restored snapshot");
        let cell = content
            .cells
            .iter()
            .find(|cell| cell.character == 'x')
            .expect("the styled cell must survive");
        assert_eq!(
            cell.foreground,
            crate::Color::Rgb(Rgb {
                r: 10,
                g: 20,
                b: 30
            })
        );
    }

    #[test]
    fn the_size_query_matches_the_encoded_length() {
        let mut source = terminal(20, 4);
        source.feed(b"agree").expect("fixture output must parse");

        let allocated = source.encode_snapshot().expect("alloc path");
        assert_eq!(
            source.encode_snapshot_size().expect("size query"),
            allocated.len()
        );

    }

    #[test]
    fn an_unfinished_sequence_needs_continuation_tracking_on_both_sides() {
        let mut source = terminal(10, 2);
        source.feed(b"\x1b[1;2").expect("partial CSI must parse");
        assert!(matches!(
            source.encode_snapshot(),
            Err(GhosttyError::Ffi { .. })
        ));

        let mut source = terminal(10, 2);
        source
            .set_continuation_max_bytes(4096)
            .expect("tracking must enable");
        source.feed(b"\x1b[3").expect("partial CSI must parse");
        let encoded = source.encode_snapshot().expect("terminal must encode");

        let mut decoder = SnapshotDecoder::from_bytes(&encoded).expect("decoder must open");
        decoder
            .set_max_continuation_bytes(4096)
            .expect("budget must apply");
        decoder
            .set_retain_continuation(true)
            .expect("retention must apply");
        decoder.decode(restore()).expect("snapshot must decode");
        let mut restored = decoder.into_terminal().expect("decode produces a terminal");

        assert_eq!(
            restored.continuation().expect("restored continuation"),
            Some(b"\x1b[3".to_vec())
        );
        restored.feed(b"J").expect("sequence tail must parse");
        assert!(!visible(&mut restored).contains('J'));
    }

    #[test]
    fn images_and_the_cell_size_survive_a_round_trip_within_the_limit_of_the_reader() {
        use crate::ImageLimits;

        let kept = |terminal: &DisplayTerminal| -> Vec<u32> {
            let graphics = terminal.kitty_graphics().unwrap().unwrap();
            (1..=3)
                .filter(|id| graphics.image(*id).is_some())
                .collect()
        };
        let mut source = terminal(12, 3);
        source.set_image_limits(ImageLimits::SHARED).unwrap();
        source
            .feed(b"\x1b_Ga=t,f=24,s=1,v=1,i=1;AAAA\x1b\\\x1b_Ga=t,f=24,s=1,v=1,i=2;AAAA\x1b\\")
            .unwrap();
        let encoded = source.encode_snapshot().unwrap();
        let of_another_window = SnapshotRestore {
            cell_width: 11,
            cell_height: 23,
            ..restore()
        };
        let one_pixel = ImageLimits {
            storage_bytes: 3,
            ..ImageLimits::SHARED
        };
        for (limits, expected) in [
            (ImageLimits::SHARED, vec![1, 2]),
            (one_pixel, vec![2]),
            (ImageLimits::NONE, vec![]),
        ] {
            let mut decoder = SnapshotDecoder::from_bytes(&encoded).unwrap();
            decoder.set_image_limits(limits).unwrap();
            let restored = decoder.decode(of_another_window).unwrap();
            assert_eq!(kept(restored), expected, "{limits:?}");
            assert_eq!(restored.cell_size(), source.cell_size());
            restored
                .feed(b"\x1b[?1049h\x1b_Ga=t,f=24,s=1,v=1,i=3;AAAA\x1b\\")
                .unwrap();
            assert_eq!(kept(restored).contains(&3), !expected.is_empty());
        }
    }

    #[test]
    fn options_are_rejected_once_decoding_has_started() {
        let mut source = terminal(10, 2);
        source.feed(b"late").expect("fixture output must parse");
        let encoded = source.encode_snapshot().expect("terminal must encode");

        let mut decoder = SnapshotDecoder::from_bytes(&encoded).expect("decoder must open");
        decoder.decode(restore()).expect("snapshot must decode");
        assert!(decoder.set_retain_continuation(true).is_err());
        assert!(decoder.set_compress_history(true).is_err());
        assert!(decoder.decode(restore()).is_err());
    }

    #[test]
    fn a_restored_terminal_still_reports_events_and_resizes() {
        let mut source = terminal(10, 2);
        source.feed(b"live").expect("fixture output must parse");
        let encoded = source.encode_snapshot().expect("terminal must encode");

        let mut decoder = SnapshotDecoder::from_bytes(&encoded).expect("decoder must open");
        decoder.decode(restore()).expect("snapshot must decode");
        let mut restored = decoder.into_terminal().expect("decode produces a terminal");

        restored
            .feed(b"\x1b]0;restored\x07")
            .expect("title report must parse");
        assert!(
            restored
                .drain_events()
                .iter()
                .any(|event| matches!(event, crate::BackendEvent::Title(title) if title == "restored"))
        );

        restored
            .resize(WindowSize::new(20, 4, 8, 16).expect("valid size"))
            .expect("restored terminal must resize");
        let content = restored.snapshot().expect("resized snapshot");
        assert_eq!((content.cols, content.rows), (20, 4));
    }

    type Line = fn(usize) -> String;

    const FULL_HISTORY_LINES: usize = 10_000;
    const FULL_HISTORY_BYTES: usize = FULL_HISTORY_LINES * 1024;

    fn terminal_with_a_byte_limit(cols: usize) -> DisplayTerminal {
        let size = WindowSize::new(cols, 24, 8, 16).expect("valid terminal size");
        let mut terminal =
            DisplayTerminal::new(size, FULL_HISTORY_LINES, TerminalAppearance::default())
                .expect("terminal must initialize");
        terminal
            .set_scrollback_max_bytes(Some(FULL_HISTORY_BYTES))
            .expect("byte limit");
        terminal
    }

    fn lines(range: std::ops::Range<usize>, line: impl Fn(usize) -> String) -> Vec<u8> {
        range
            .map(|index| line(index) + "\r\n")
            .collect::<String>()
            .into_bytes()
    }

    fn linked(index: usize) -> String {
        format!("\x1b]8;;https://example.com/{index}\x1b\\line {index:05}\x1b]8;;\x1b\\")
    }

    fn history_restore() -> SnapshotRestore {
        SnapshotRestore {
            max_scrollback: Some(FULL_HISTORY_LINES),
            ..restore()
        }
    }

    fn restored_with_a_byte_limit(snapshot: &[u8]) -> DisplayTerminal {
        let mut decoder = SnapshotDecoder::from_bytes(snapshot).expect("decoder must open");
        decoder.set_compress_history(true).expect("compression");
        decoder.set_scrollback_max_bytes(FULL_HISTORY_BYTES);
        decoder
            .decode(history_restore())
            .expect("snapshot must decode");
        decoder.into_terminal().expect("decode produces a terminal")
    }

    fn restored_within_the_limits_alone(snapshot: &[u8]) -> DisplayTerminal {
        let mut decoder = SnapshotDecoder::from_bytes(snapshot).expect("decoder must open");
        decoder.set_compress_history(true).expect("compression");
        let mut raw = std::ptr::null_mut();
        let result = unsafe { sys::ghostty_snapshot_decoder_decode(decoder.raw, &mut raw) };
        check("snapshot_decoder_decode", result).expect("snapshot must decode");
        let mut terminal = unsafe { adopt(raw, history_restore(), ImageLimits::NONE) }.expect("terminal");
        terminal
            .set_scrollback_max_bytes(Some(FULL_HISTORY_BYTES))
            .expect("byte limit");
        terminal
    }

    fn history_rows(terminal: &mut DisplayTerminal) -> usize {
        terminal.snapshot().expect("snapshot").history_size
    }

    fn oldest_row(terminal: &mut DisplayTerminal) -> String {
        let oldest = -i32::try_from(history_rows(terminal)).expect("history fits i32");
        terminal.line_texts(&[oldest]).expect("oldest row")[0]
            .1
            .trim_end()
            .to_owned()
    }

    #[test]
    fn a_full_history_of_links_comes_back_whole_within_the_room_it_needs() {
        let mut source = terminal_with_a_byte_limit(100);
        source.feed(&lines(0..12_000, linked)).expect("links");
        let snapshot = source.encode_snapshot().expect("terminal must encode");
        let mut cut = restored_within_the_limits_alone(&snapshot);
        assert!(
            history_rows(&mut cut) < history_rows(&mut source),
            "the fixture must not fit in the configured limit once restored"
        );

        let mut restored = restored_with_a_byte_limit(&snapshot);
        assert_eq!(history_rows(&mut restored), history_rows(&mut source));
        assert_eq!(oldest_row(&mut restored), oldest_row(&mut source));
        assert_eq!(visible(&mut restored), visible(&mut source));

        let limit = restored
            .scrollback_max_bytes()
            .expect("limit")
            .expect("a finite limit");
        let usage = restored.memory_usage().expect("memory usage");
        assert!(limit > FULL_HISTORY_BYTES);
        assert!(limit as u64 <= usage.primary_virtual_bytes, "{limit} {usage:?}");
        if usage.compression_supported {
            assert!(
                usage.primary_compressed_pages + 2 >= usage.primary_pages,
                "{usage:?}"
            );
        }
        let pages = usage.primary_pages;
        restored
            .set_scrollback_max_bytes(Some(limit - 1))
            .expect("a tighter limit");
        assert!(
            restored.memory_usage().expect("memory usage").primary_pages < pages,
            "one byte less must lose a page"
        );
    }

    #[test]
    fn a_history_of_links_keeps_its_own_limit_when_none_is_given() {
        let mut source = terminal_with_a_byte_limit(100);
        source.feed(&lines(0..12_000, linked)).expect("links");
        let snapshot = source.encode_snapshot().expect("terminal must encode");
        let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("decoder must open");
        decoder
            .decode(history_restore())
            .expect("snapshot must decode");
        let mut restored = decoder.into_terminal().expect("decode produces a terminal");
        assert_eq!(history_rows(&mut restored), history_rows(&mut source));
        assert_eq!(oldest_row(&mut restored), oldest_row(&mut source));

        let mut small = terminal(20, 4);
        small.set_scrollback_max_bytes(Some(4_096)).expect("limit");
        small.feed(b"short").expect("text");
        let snapshot = small.encode_snapshot().expect("terminal must encode");
        let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("decoder must open");
        let restored = decoder.decode(restore()).expect("snapshot must decode");
        assert_eq!(restored.scrollback_max_bytes().expect("limit"), Some(4_096));
    }

    #[test]
    fn a_history_that_already_fits_keeps_the_configured_limit_and_the_same_memory() {
        let truecolor = |index: usize| {
            (0..100)
                .map(|col| {
                    let [red, green, blue] = [index % 256, col * 2, (index * 7 + col) % 256];
                    format!("\x1b[38;2;{red};{green};{blue}mx")
                })
                .collect::<String>()
                + "\x1b[0m"
        };
        let fixtures: [(&str, usize, Line); 6] = [
            ("short plain text", 2_000, |i| format!("line {i:05}")),
            ("plain text", 12_000, |i| format!("{i:05}{}", "x".repeat(90))),
            ("24-bit colors", 12_000, truecolor),
            (
                "composed emoji",
                12_000,
                |i| format!("{i:05} {}", "\u{1f469}\u{200d}\u{1f4bb}".repeat(20)),
            ),
            (
                "combining accents",
                12_000,
                |i| format!("{i:05} {}", "e\u{301}".repeat(60)),
            ),
            ("one link", 3_000, linked),
        ];
        for (name, count, line) in fixtures {
            let mut source = terminal_with_a_byte_limit(100);
            source.feed(&lines(0..count, line)).expect(name);
            let snapshot = source.encode_snapshot().expect("terminal must encode");
            let mut before = restored_within_the_limits_alone(&snapshot);
            let mut now = restored_with_a_byte_limit(&snapshot);
            assert_eq!(history_rows(&mut before), history_rows(&mut source), "{name}");
            for later in [0..0, count..count + 3_000] {
                let output = lines(later, line);
                before.feed(&output).expect(name);
                now.feed(&output).expect(name);
                assert_eq!(
                    now.scrollback_max_bytes().expect("limit"),
                    Some(FULL_HISTORY_BYTES),
                    "{name}"
                );
                let [now_uses, before_used] =
                    [&now, &before].map(|terminal| terminal.memory_usage().expect("memory usage"));
                assert_eq!(
                    (
                        now_uses.primary_pages,
                        now_uses.primary_compressed_pages,
                        now_uses.primary_virtual_bytes,
                    ),
                    (
                        before_used.primary_pages,
                        before_used.primary_compressed_pages,
                        before_used.primary_virtual_bytes,
                    ),
                    "{name}"
                );
                let one_percent = before_used.primary_resident_bytes / 100;
                assert!(
                    now_uses.primary_resident_bytes
                        <= before_used.primary_resident_bytes + one_percent,
                    "{name}: {now_uses:?} {before_used:?}"
                );
                assert_eq!(
                    now.encode_snapshot().expect("encodes"),
                    before.encode_snapshot().expect("encodes"),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn fewer_lines_than_the_history_holds_are_a_choice_and_not_a_loss() {
        let mut source = terminal_with_a_byte_limit(100);
        source.feed(&lines(0..12_000, linked)).expect("links");
        let snapshot = source.encode_snapshot().expect("terminal must encode");
        let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("decoder must open");
        decoder.set_scrollback_max_bytes(FULL_HISTORY_BYTES);
        let restored = decoder
            .decode(SnapshotRestore {
                max_scrollback: Some(1_000),
                ..restore()
            })
            .expect("snapshot must decode");
        assert!(history_rows(restored) <= 1_000);
        assert_eq!(
            restored.scrollback_max_bytes().expect("limit"),
            Some(FULL_HISTORY_BYTES)
        );
    }

    #[test]
    fn a_copy_restored_without_a_line_limit_keeps_its_own_up_to_the_largest() {
        let restored = |lines: Option<usize>, bytes: Option<usize>, ceiling: usize| {
            let mut source = terminal(20, 4);
            if let Some(lines) = lines {
                configure_scrollback(source.terminal.raw(), lines).expect("lines");
            }
            source.set_scrollback_max_bytes(bytes).expect("bytes");
            let snapshot = source.encode_snapshot().expect("terminal must encode");
            let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("decoder must open");
            decoder.set_scrollback_max_bytes(ceiling);
            let copy = decoder
                .decode(SnapshotRestore {
                    max_scrollback: None,
                    ..restore()
                })
                .expect("snapshot must decode");
            (
                copy.scrollback_max_lines().expect("lines"),
                copy.scrollback_max_bytes().expect("bytes"),
            )
        };
        let mib = 1024 * 1024;
        assert_eq!(restored(Some(500), Some(mib), 2 * mib), (Some(500), Some(mib)));
        assert_eq!(
            restored(Some(usize::MAX - 1), None, 2 * mib),
            (Some(MAX_SCROLLBACK_ROWS), Some(2 * mib))
        );
        assert_eq!(
            restored(Some(usize::MAX), Some(3 * mib), 2 * mib),
            (Some(MAX_SCROLLBACK_ROWS), Some(2 * mib))
        );
    }

    #[test]
    fn a_full_history_of_links_comes_back_whole_behind_a_full_screen_program() {
        let mut source = terminal_with_a_byte_limit(100);
        source.feed(&lines(0..12_000, linked)).expect("links");
        let oldest = oldest_row(&mut source);
        let rows = history_rows(&mut source);
        source.feed(b"\x1b[?1049hfull screen").expect("alternate");
        let snapshot = source.encode_snapshot().expect("terminal must encode");

        let mut restored = restored_with_a_byte_limit(&snapshot);
        assert!(visible(&mut restored).contains("full screen"));
        restored.feed(b"\x1b[?1049l").expect("primary");
        assert_eq!(history_rows(&mut restored), rows);
        assert_eq!(oldest_row(&mut restored), oldest);
    }

    pub(crate) fn records(snapshot: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut rest = &snapshot[10..];
        let mut records = Vec::new();
        while !rest.is_empty() {
            let tag = u16::from_le_bytes([rest[0], rest[1]]);
            let len = u32::from_le_bytes([rest[2], rest[3], rest[4], rest[5]]) as usize;
            records.push((tag, rest[10..10 + len].to_vec()));
            rest = &rest[10 + len..];
        }
        records
    }

    pub(crate) fn sealed(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut snapshot = b"GHOSTSNP\x01\x00".to_vec();
        for (tag, payload) in records {
            let mut covered = tag.to_le_bytes().to_vec();
            covered.extend(u32::try_from(payload.len()).expect("length").to_le_bytes());
            snapshot.extend(&covered);
            covered.extend(payload);
            let checksum = !covered.iter().fold(u32::MAX, |crc, byte| {
                (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                    (crc >> 1) ^ (0x82f6_3b78 * (crc & 1))
                })
            });
            snapshot.extend(checksum.to_le_bytes());
            snapshot.extend(payload);
        }
        snapshot
    }

    fn with_history_pages(
        records: &[(u16, Vec<u8>)],
        count: u32,
        change: impl Fn(&mut Vec<u8>),
    ) -> Vec<u8> {
        let history = records
            .iter()
            .position(|(tag, payload)| *tag == 4 && payload[2..6] != [0; 4])
            .expect("a history");
        let kept = u32::from_le_bytes(records[history].1[2..6].try_into().expect("a count"));
        let mut page = records[history + 1].clone();
        change(&mut page.1);
        let mut forged = records[..=history].to_vec();
        forged[history].1[2..6].copy_from_slice(&count.to_le_bytes());
        forged.extend(std::iter::repeat_n(page, count as usize));
        forged.extend_from_slice(&records[history + 1 + kept as usize..]);
        sealed(&forged)
    }

    fn refused(snapshot: &[u8]) -> bool {
        let over = |error: &GhosttyError| {
            matches!(
                error,
                GhosttyError::LimitExceeded {
                    resource: "restored snapshot memory",
                    ..
                }
            )
        };
        let restored = SnapshotDecoder::from_bytes(snapshot).and_then(|mut decoder| {
            decoder.set_scrollback_max_bytes(FULL_HISTORY_BYTES);
            decoder.decode(history_restore()).map(drop)
        });
        let mut unread = snapshot;
        let measured = snapshot_length(|buffer| Read::read(&mut unread, buffer));
        restored.as_ref().is_err_and(over) && measured.as_ref().is_err_and(over)
    }

    fn forgeable() -> Vec<(u16, Vec<u8>)> {
        let mut source = terminal_with_a_byte_limit(100);
        source
            .feed(&lines(0..2_000, |i| format!("line {i:05}")))
            .expect("text");
        let snapshot = source.encode_snapshot().expect("terminal must encode");
        let records = records(&snapshot);
        assert_eq!(sealed(&records), snapshot, "the forger writes real copies");
        records
    }

    fn opens_within_the_cap(snapshot: &[u8]) -> usize {
        let mut unread = snapshot;
        let length = snapshot_length(|buffer| Read::read(&mut unread, buffer)).expect("a length");
        assert_eq!(length, snapshot.len());
        let mut restored = restored_with_a_byte_limit(snapshot);
        let usage = restored.memory_usage().expect("memory usage");
        let cap = MAX_RESTORED_SCREEN_BYTES as u64;
        assert!(usage.primary_virtual_bytes <= cap + cap / 50, "{usage:?}");
        let limit = restored.scrollback_max_bytes().expect("limit");
        assert!(limit.is_some_and(|limit| limit <= MAX_RESTORED_SCREEN_BYTES));
        history_rows(&mut restored)
    }

    #[test]
    fn history_pages_that_announce_more_room_than_a_terminal_needs_stay_under_the_cap() {
        let records = forgeable();
        let inflated = |hint: usize, mebibytes: u32| {
            with_history_pages(&records, 3, |page| {
                page[hint..hint + 4].copy_from_slice(&(mebibytes << 20).to_le_bytes());
            })
        };
        let honest = opens_within_the_cap(&with_history_pages(&records, 3, |_| {}));
        for (hint, fits) in [(12, 64), (16, 128)] {
            let bounded = opens_within_the_cap(&inflated(hint, fits));
            assert!(bounded < honest, "hint at {hint}: {bounded} of {honest}");
            assert!(refused(&inflated(hint, 300)), "hint at {hint}");
        }
    }

    #[test]
    fn many_small_history_pages_that_each_take_a_whole_buffer_stay_under_the_cap() {
        let records = forgeable();
        let few = opens_within_the_cap(&with_history_pages(&records, 3, |_| {}));
        let many = opens_within_the_cap(&with_history_pages(&records, 1_000, |_| {}));
        assert!(many > few);
    }

    #[test]
    fn a_copy_that_ends_early_is_refused_before_it_is_decoded() {
        let whole = sealed(&forgeable());
        for end in [0, 9, 40, whole.len() / 2, whole.len() - 1] {
            assert!(SnapshotDecoder::from_bytes(&whole[..end]).is_err(), "{end}");
        }
    }

    #[test]
    fn a_widened_history_over_the_cap_opens_with_its_newest_lines() {
        for (count, cols) in [(100_000, 320), (50_000, 640)] {
            let size = |cols| WindowSize::new(cols, 24, 8, 16).expect("valid terminal size");
            let mut source =
                DisplayTerminal::new(size(80), count, TerminalAppearance::default())
                    .expect("terminal must initialize");
            source
                .set_scrollback_max_bytes(Some(count * 1024))
                .expect("limit");
            source
                .feed(&lines(0..count + 1_000, |i| format!("line {i:06}")))
                .expect("text");
            source.resize(size(cols)).expect("a wider window");
            let snapshot = source.encode_snapshot().expect("terminal must encode");
            let mut unread = snapshot.as_slice();
            assert_eq!(
                snapshot_length(|buffer| Read::read(&mut unread, buffer)).expect("a length"),
                snapshot.len()
            );

            let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("the copy opens");
            decoder.set_compress_history(true).expect("compression");
            decoder.set_scrollback_max_bytes(count * 1024);
            decoder
                .decode(SnapshotRestore {
                    max_scrollback: Some(count),
                    ..restore()
                })
                .expect("the copy decodes");
            let mut restored = decoder.into_terminal().expect("a terminal");
            let (kept, all) = (history_rows(&mut restored), history_rows(&mut source));
            assert!(kept < all && kept > all * 9 / 10, "{kept} of {all}");
            assert_eq!(visible(&mut restored), visible(&mut source));
            let rows: Vec<i32> = [1, kept / 2, kept]
                .map(|above| -i32::try_from(above).expect("history fits i32"))
                .to_vec();
            assert_eq!(
                restored.line_texts(&rows).expect("restored rows"),
                source.line_texts(&rows).expect("source rows")
            );
            let limit = restored.scrollback_max_bytes().expect("limit").expect("finite");
            assert!(limit <= MAX_RESTORED_SCREEN_BYTES, "{limit}");
        }
    }

    #[test]
    fn a_history_over_the_cap_keeps_the_pixels_of_every_image() {
        let count = 50_000;
        let size = |cols| WindowSize::new(cols, 24, 8, 16).expect("valid terminal size");
        let mut source = DisplayTerminal::new(size(80), count, TerminalAppearance::default())
            .expect("terminal must initialize");
        source.set_image_limits(ImageLimits::SHARED).expect("images");
        source
            .set_scrollback_max_bytes(Some(count * 1024))
            .expect("limit");
        let image = |action: &str, id: u8| format!("\x1b_Ga={action},f=24,s=1,v=1,i={id};AAAA\x1b\\");
        source.feed(image("t", 1).as_bytes()).expect("unplaced");
        source.feed(image("T", 2).as_bytes()).expect("in the oldest line");
        source
            .feed(&lines(0..count - 100, |i| format!("line {i:06}")))
            .expect("text");
        source.feed(image("T", 3).as_bytes()).expect("in the newest history");
        source
            .feed(&lines(0..50, |i| format!("last {i:06}")))
            .expect("text");
        source.feed(image("T", 4).as_bytes()).expect("on screen");
        source.resize(size(640)).expect("a wider window");
        source.feed(b"\x1b[?1049h").expect("a full screen program");
        source.feed(image("T", 5).as_bytes()).expect("on the other screen");

        let snapshot = source.encode_snapshot().expect("terminal must encode");
        assert!(measure(snapshot.as_slice()).expect("measured").kept_until.is_some());
        let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("the copy opens");
        decoder.set_compress_history(true).expect("compression");
        decoder.set_scrollback_max_bytes(count * 1024);
        decoder.set_image_limits(ImageLimits::SHARED).expect("images");
        decoder
            .decode(SnapshotRestore {
                max_scrollback: Some(count),
                ..restore()
            })
            .expect("the copy decodes");
        let mut restored = decoder.into_terminal().expect("a terminal");
        let with_pixels = |terminal: &DisplayTerminal| -> Vec<u32> {
            let graphics = terminal.kitty_graphics().unwrap().unwrap();
            (1..=5)
                .filter(|id| {
                    graphics
                        .image(*id)
                        .is_some_and(|image| image.pixels().unwrap() == Some(&[0, 0, 0][..]))
                })
                .collect()
        };
        assert_eq!(with_pixels(&restored), [5]);
        restored.feed(b"\x1b[?1049l").expect("back to the shell");
        source.feed(b"\x1b[?1049l").expect("back to the shell");
        assert_eq!(with_pixels(&restored), with_pixels(&source));
        assert_eq!(with_pixels(&restored), [1, 2, 3, 4]);
        assert!(history_rows(&mut restored) < history_rows(&mut source));
        let usage = restored.memory_usage().expect("memory usage");
        let cap = MAX_RESTORED_SCREEN_BYTES as u64;
        assert!(usage.primary_virtual_bytes <= cap + cap / 50, "{usage:?}");
    }

    #[test]
    fn an_active_page_that_announces_more_room_than_a_terminal_needs_is_refused() {
        let mut records = forgeable();
        let page = records
            .iter()
            .position(|(tag, _)| *tag == 3)
            .expect("the active page");
        records[page].1[16..20].copy_from_slice(&(300u32 * 1024 * 1024).to_le_bytes());
        assert!(refused(&sealed(&records)));
    }

    #[test]
    fn a_grid_larger_than_any_window_is_refused_before_it_is_allocated() {
        let mut records = forgeable();
        records[0].1[..4].copy_from_slice(&[0xff; 4]);
        assert!(refused(&sealed(&records)));
    }

    #[test]
    fn a_full_history_written_at_one_width_opens_whole_at_the_largest_setting() {
        let colored = |index: usize| {
            (0..100)
                .map(|col| format!("\x1b[38;2;{};{};{}mx", index % 256, col * 2, (index * 7 + col) % 256))
                .collect::<String>()
        };
        let linked_cells = |index: usize| {
            format!("\x1b]8;;https://example.com/{index}\x1b\\{}\x1b]8;;\x1b\\", "x".repeat(99))
        };
        let words = |index: usize| {
            (0..12)
                .map(|word| format!("\x1b]8;;https://example.com/{index}/{word}\x1b\\link{word:02}\x1b]8;;\x1b\\ "))
                .collect::<String>()
        };
        let fixtures: [(&str, Line); 4] = [
            ("24-bit colors", colored),
            ("rows of one link", linked_cells),
            ("rows of links", words),
            ("composed emoji", |i| {
                format!("{i:05} {}", "\u{1f469}\u{200d}\u{1f4bb}".repeat(40))
            }),
        ];
        for (name, line) in fixtures {
            let size = WindowSize::new(100, 24, 8, 16).expect("valid terminal size");
            let budget = MAX_SCROLLBACK_ROWS * 1024;
            let mut source =
                DisplayTerminal::new(size, MAX_SCROLLBACK_ROWS, TerminalAppearance::default())
                    .expect("terminal must initialize");
            source.set_scrollback_max_bytes(Some(budget)).expect("limit");
            for start in (0..102_000).step_by(2_000) {
                source.feed(&lines(start..start + 2_000, line)).expect(name);
            }
            let snapshot = source.encode_snapshot().expect("terminal must encode");
            let announced = measure(snapshot.as_slice()).expect("measured");
            assert_eq!(announced.length, snapshot.len());
            let mut decoder = SnapshotDecoder::from_bytes(&snapshot).expect("decoder must open");
            decoder.set_compress_history(true).expect("compression");
            decoder.set_scrollback_max_bytes(1);
            decoder
                .decode(SnapshotRestore {
                    max_scrollback: Some(MAX_SCROLLBACK_ROWS),
                    ..restore()
                })
                .expect(name);
            let mut restored = decoder.into_terminal().expect("a terminal");
            assert_eq!(history_rows(&mut restored), history_rows(&mut source), "{name}");
            let pages = restored.scrollback_max_bytes().expect("limit").expect("finite") as u64;
            assert!(
                (pages..pages + pages / 10 + (1 << 20)).contains(&announced.reserved),
                "{name}: {announced:?} for {pages}"
            );
        }
    }
}
