use std::io::{self, ErrorKind, Read};

use crate::limits::MAX_RESTORED_SCREEN_BYTES;
use crate::{GhosttyError, Result};

const MAGIC_AND_VERSION: [u8; 10] = *b"GHOSTSNP\x01\x00";
const TERMINAL: u16 = 1;
const PAGE: u16 = 3;
const READY: u16 = 5;
const FINISH: u16 = 6;

const OS_PAGE: u64 = 16 * 1024;
const ROW: u64 = 8;
const CELL: u64 = 8;
const STYLE: u64 = 32;
const HYPERLINK: u64 = 48;
const MAX_HYPERLINKS: u64 = u16::MAX as u64 / HYPERLINK;
const LINKED_CELLS_PER_HYPERLINK: u64 = 16;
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
        let cells = self.cols * self.rows;
        let hyperlinks = self.hyperlink_bytes / HYPERLINK;
        let linked_cells = if hyperlinks >= MAX_HYPERLINKS {
            cells.min(u64::from(u16::MAX))
        } else {
            hyperlinks * LINKED_CELLS_PER_HYPERLINK
        };
        let graphemes = self.grapheme_bytes.div_ceil(GRAPHEME_CHUNK);
        let content = self.rows * ROW
            + cells * CELL
            + set(self.styles, STYLE)
            + chunks(self.grapheme_bytes, GRAPHEME_CHUNK)
            + map(graphemes, 4 + 16)
            + chunks(self.string_bytes, STRING_CHUNK)
            + set(hyperlinks, HYPERLINK)
            + map((linked_cells * 5).div_ceil(4), 4 + 2);
        (content + PADDING).next_multiple_of(OS_PAGE)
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

fn empty_screens(header: &[u8; 25]) -> u64 {
    let short = |at: usize| u64::from(u16::from_le_bytes([header[at], header[at + 1]]));
    let grid = short(2) * (ROW + CELL * short(0));
    short(23).min(2) * (2 * grid + POOLED.bytes())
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
    loop {
        let mut record = [0; 10];
        fill(&mut snapshot, &mut record)?;
        let tag = u16::from_le_bytes([record[0], record[1]]);
        let payload = u32::from_le_bytes([record[2], record[3], record[4], record[5]]);
        let mut unread = u64::from(payload);
        let record_end = room.length + record.len() + payload as usize;
        match tag {
            TERMINAL if payload >= 25 => {
                let mut header = [0; 25];
                fill(&mut snapshot, &mut header)?;
                unread -= 25;
                room.reserve(empty_screens(&header))?;
            }
            PAGE if payload >= 20 => {
                let mut header = [0; 20];
                fill(&mut snapshot, &mut header)?;
                unread -= 20;
                let page = PageCapacity::announced(&header).reserved();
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
            _ => {}
        }
        let skipped = io::copy(&mut snapshot.by_ref().take(unread), &mut io::sink())
            .map_err(|error| unreadable(&error))?;
        if skipped < unread {
            return Err(unreadable(&ErrorKind::UnexpectedEof.into()));
        }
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

fn unreadable(error: &io::Error) -> GhosttyError {
    GhosttyError::InvalidSnapshot(if error.kind() == ErrorKind::UnexpectedEof {
        "it ends before its last record".into()
    } else {
        error.to_string()
    })
}
