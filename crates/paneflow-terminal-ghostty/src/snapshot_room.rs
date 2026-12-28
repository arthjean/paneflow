use std::io::{self, ErrorKind, Read};

use crate::limits::MAX_RESTORED_SCREEN_BYTES;
use crate::snapshot_equality::Bytes;
use crate::{GhosttyError, Result};

const MAGIC_AND_VERSION: [u8; 10] = *b"GHOSTSNP\x01\x00";
const TERMINAL: u16 = 1;
const SCREEN: u16 = 2;
const PAGE: u16 = 3;
const READY: u16 = 5;
const FINISH: u16 = 6;
const IMAGE_STORAGE: u16 = 8;
const IMAGE_PIXELS: u16 = 9;
const IMAGE_PAGE_PLACEMENTS: u16 = 10;

const TERMINAL_HEADER_BYTES: usize = 103;
const PALETTE_BYTES: u64 = 256 * 3;
const SAVED_CURSOR_BYTES: u64 = 23;
const IMPLICIT_LINK: u8 = 1;
const EXPLICIT_LINK: u8 = 2;

const SMALLEST_PLACEMENT_BYTES: u64 = 46;

const RESTORED_IMAGE: u64 = 320;
const RESTORED_PLACEMENT: u64 = 320;
const RESTORED_FRAME: u64 = 64;

const OS_PAGE: u64 = 16 * 1024;
const ROW: u64 = 8;
const CELL: u64 = 8;
const STYLE: u64 = 32;
const HYPERLINK: u64 = 48;
const MAX_HYPERLINKS: u64 = u16::MAX as u64 / HYPERLINK;
const LINKED_CELLS_PER_HYPERLINK: u64 = 16;
pub(crate) const SMALLEST_PAGE_BYTES: usize = 97 * 4 * 1024;
const GRAPHEME_CHUNK: u64 = 16;
const STRING_CHUNK: u64 = 32;
const PADDING: u64 = 512;

const POOLED: PageCapacity = PageCapacity {
    cols: 215,
    rows: 215,
    styles: 128,
    hyperlink_bytes: 4 * HYPERLINK,
    grapheme_bytes: 8192,
    string_bytes: 2048,
};

#[derive(Clone, Copy)]
struct PageCapacity {
    cols: u64,
    rows: u64,
    styles: u64,
    hyperlink_bytes: u64,
    grapheme_bytes: u64,
    string_bytes: u64,
}

impl PageCapacity {
    fn announced(header: &[u8; 20]) -> Self {
        let short = |at: usize| u64::from(u16::from_le_bytes([header[at], header[at + 1]]));
        let long = |at: usize| short(at) | (short(at + 2) << 16);
        Self {
            cols: short(0),
            rows: short(2),
            styles: short(8),
            hyperlink_bytes: short(10),
            grapheme_bytes: long(12),
            string_bytes: long(16),
        }
    }

    fn bytes(self) -> u64 {
        (self.grid_bytes() + self.table_bytes() + PADDING).next_multiple_of(OS_PAGE)
    }

    fn grid_bytes(self) -> u64 {
        self.rows * (ROW + self.cols * CELL)
    }

    fn table_bytes(self) -> u64 {
        let cells = self.cols * self.rows;
        let hyperlinks = self.hyperlink_bytes / HYPERLINK;
        let linked_cells = if hyperlinks >= MAX_HYPERLINKS {
            cells.min(u64::from(u16::MAX))
        } else {
            hyperlinks * LINKED_CELLS_PER_HYPERLINK
        };
        let graphemes = self.grapheme_bytes.div_ceil(GRAPHEME_CHUNK);
        set(self.styles, STYLE)
            + chunks(self.grapheme_bytes, GRAPHEME_CHUNK)
            + map(graphemes, 4 + 16)
            + chunks(self.string_bytes, STRING_CHUNK)
            + set(hyperlinks, HYPERLINK)
            + map((linked_cells * 5).div_ceil(4), 4 + 2)
    }

    fn reserved(self) -> u64 {
        self.bytes().max(POOLED.bytes())
    }
}

fn slots(count: u64) -> u64 {
    if count == 0 { 0 } else { count.next_power_of_two() }
}

fn set(count: u64, item: u64) -> u64 {
    slots(count) * 2 + slots(count) * 13 / 16 * item
}

fn map(count: u64, entry: u64) -> u64 {
    slots(count) * (1 + entry)
}

fn chunks(bytes: u64, chunk: u64) -> u64 {
    let words = bytes.div_ceil(chunk).div_ceil(64);
    words * (8 + 64 * chunk)
}

pub(crate) fn most_rows_in_smallest_page(columns: u16) -> usize {
    let row = ROW + CELL * u64::from(columns);
    let room = SMALLEST_PAGE_BYTES as u64 - POOLED.table_bytes();
    usize::try_from(room / row).unwrap_or(usize::MAX)
}

pub(crate) fn has_page_larger_than_smallest(snapshot: &[u8]) -> Option<bool> {
    let mut records = Bytes(snapshot.get(MAGIC_AND_VERSION.len()..)?);
    while !records.0.is_empty() {
        let (tag, payload) = records.record()?;
        if tag == PAGE && PageCapacity::announced(payload.first_chunk()?).bytes() > POOLED.bytes() {
            return Some(true);
        }
    }
    Some(false)
}

fn empty_screens(header: &[u8; TERMINAL_HEADER_BYTES]) -> u64 {
    let short = |at: usize| u64::from(u16::from_le_bytes([header[at], header[at + 1]]));
    let grid = short(2) * (ROW + CELL * short(0));
    short(23).min(2) * (2 * grid + POOLED.bytes())
}

struct Payload<'a, R> {
    snapshot: &'a mut R,
    unread: u64,
}

impl<R: Read> Payload<'_, R> {
    fn claim(&mut self, bytes: u64) -> Result<()> {
        self.unread = self.unread.checked_sub(bytes).ok_or_else(|| {
            GhosttyError::InvalidSnapshot("a record announces more than it holds".into())
        })?;
        Ok(())
    }

    fn array<const LEN: usize>(&mut self) -> Result<[u8; LEN]> {
        self.claim(LEN as u64)?;
        let mut bytes = [0; LEN];
        fill(self.snapshot, &mut bytes)?;
        Ok(bytes)
    }

    fn long(&mut self) -> Result<u64> {
        Ok(u64::from(u32::from_le_bytes(self.array()?)))
    }

    fn skip(&mut self, bytes: u64) -> Result<()> {
        self.claim(bytes)?;
        pass(self.snapshot, bytes)
    }

    fn text(&mut self) -> Result<u64> {
        let length = self.long()?;
        self.skip(length)?;
        Ok(length)
    }

    fn terminal_state(&mut self, header: &[u8; TERMINAL_HEADER_BYTES]) -> Result<()> {
        let columns = u64::from(u16::from_le_bytes([header[0], header[1]]));
        self.skip(columns.div_ceil(8) + PALETTE_BYTES)?;
        let overrides: u32 = self.array::<32>()?.iter().map(|byte| byte.count_ones()).sum();
        self.skip(u64::from(overrides) * 3)?;
        self.text()?;
        self.text()?;
        Ok(())
    }

    fn screen(&mut self) -> Result<()> {
        let [.., has_saved_cursor] = self.array::<53>()?;
        if has_saved_cursor != 0 {
            self.skip(SAVED_CURSOR_BYTES)?;
        }
        match self.array()? {
            [IMPLICIT_LINK] => self.skip(4)?,
            [EXPLICIT_LINK] if self.text()? > 0 => {}
            _ => return Ok(()),
        }
        self.text()?;
        Ok(())
    }

    fn placements(&mut self, count: u64) -> Result<u64> {
        self.skip(count * SMALLEST_PLACEMENT_BYTES)?;
        Ok(count * RESTORED_PLACEMENT)
    }

    fn image_storage(&mut self) -> Result<u64> {
        self.skip(10)?;
        let images = self.long()?;
        let placements = self.long()?;
        self.skip(1)?;
        let mut frames = 0;
        for _ in 0..images {
            let [.., animated] = self.array::<27>()?;
            if animated != 0 {
                self.skip(17)?;
                let count = self.long()?;
                self.skip(count * 12)?;
                frames += count;
            }
        }
        Ok(images * RESTORED_IMAGE + frames * RESTORED_FRAME + self.placements(placements)?)
    }

    fn image_pixels(&mut self) -> Result<()> {
        self.skip(10)?;
        let length = u64::from_le_bytes(self.array()?);
        self.skip(length)
    }

    fn page_placements(&mut self) -> Result<u64> {
        self.skip(2)?;
        let count = self.long()?;
        self.placements(count)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SnapshotRoom {
    pub(crate) length: usize,
    pub(crate) reserved: u64,
    pub(crate) kept_until: Option<usize>,
}

pub(crate) fn measure(mut snapshot: impl Read) -> Result<SnapshotRoom> {
    let mut opening = [0; MAGIC_AND_VERSION.len()];
    fill(&mut snapshot, &mut opening)?;
    if opening != MAGIC_AND_VERSION {
        return Err(GhosttyError::InvalidSnapshot(
            "it does not start like a snapshot".into(),
        ));
    }
    let mut room = SnapshotRoom {
        length: opening.len(),
        reserved: 0,
        kept_until: None,
    };
    let mut kept_end = 0;
    let mut in_history = false;
    let mut image_records = 0;
    loop {
        let mut record = [0; 10];
        fill(&mut snapshot, &mut record)?;
        let tag = u16::from_le_bytes([record[0], record[1]]);
        let length = u32::from_le_bytes([record[2], record[3], record[4], record[5]]);
        let record_end = room.length + record.len() + length as usize;
        let mut payload = Payload {
            snapshot: &mut snapshot,
            unread: u64::from(length),
        };
        match tag {
            TERMINAL => {
                let header = payload.array()?;
                room.reserve(empty_screens(&header))?;
                payload.terminal_state(&header)?;
            }
            SCREEN => payload.screen()?,
            PAGE => {
                let page = PageCapacity::announced(&payload.array()?).reserved();
                if !in_history {
                    room.reserve(page)?;
                } else if page > MAX_RESTORED_SCREEN_BYTES as u64 {
                    return Err(too_large());
                } else if room.kept_until.is_none() {
                    if room.fits(page) {
                        room.reserved += page;
                        kept_end = record_end;
                    } else {
                        room.kept_until = Some(kept_end);
                    }
                }
            }
            READY => in_history = true,
            IMAGE_STORAGE => image_records += payload.image_storage()?,
            IMAGE_PIXELS => payload.image_pixels()?,
            IMAGE_PAGE_PLACEMENTS => image_records += payload.page_placements()?,
            _ => {}
        }
        if image_records > MAX_RESTORED_SCREEN_BYTES as u64 {
            return Err(too_large());
        }
        let unread = payload.unread;
        pass(&mut snapshot, unread)?;
        room.length = record_end;
        if tag == FINISH {
            return Ok(room);
        }
    }
}

impl SnapshotRoom {
    fn fits(self, bytes: u64) -> bool {
        self.reserved.saturating_add(bytes) <= MAX_RESTORED_SCREEN_BYTES as u64
    }

    fn reserve(&mut self, bytes: u64) -> Result<()> {
        if !self.fits(bytes) {
            return Err(too_large());
        }
        self.reserved += bytes;
        Ok(())
    }
}

fn too_large() -> GhosttyError {
    GhosttyError::LimitExceeded {
        resource: "restored snapshot memory",
        limit: MAX_RESTORED_SCREEN_BYTES,
    }
}

fn fill(snapshot: &mut impl Read, bytes: &mut [u8]) -> Result<()> {
    snapshot
        .read_exact(bytes)
        .map_err(|error| unreadable(&error))
}

fn pass(snapshot: &mut impl Read, bytes: u64) -> Result<()> {
    let passed = io::copy(&mut snapshot.take(bytes), &mut io::sink())
        .map_err(|error| unreadable(&error))?;
    if passed < bytes {
        return Err(unreadable(&ErrorKind::UnexpectedEof.into()));
    }
    Ok(())
}

fn unreadable(error: &io::Error) -> GhosttyError {
    GhosttyError::InvalidSnapshot(if error.kind() == ErrorKind::UnexpectedEof {
        "it ends before its last record".into()
    } else {
        error.to_string()
    })
}

#[cfg(test)]
#[path = "snapshot_room_tests.rs"]
mod tests;
