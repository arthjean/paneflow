use crate::snapshot_equality::{Bytes, Page};

const ENVELOPE_BYTES: usize = 10;
const RECORD_HEADER_BYTES: usize = 10;
const CHECKSUM: std::ops::Range<usize> = 6..RECORD_HEADER_BYTES;
const TERMINAL_TAG: u16 = 1;
const HISTORY_LIMIT: std::ops::Range<usize> = 87..95;
const UNLIMITED: u64 = u64::MAX;
const PAGE_TAG: u16 = 3;
const STYLE_ROOM: usize = 8;
const LINK_ROOM: usize = 10;
const GRAPHEME_ROOM: usize = 12;
const STRING_ROOM: usize = 16;

const HYPERLINK_BYTES: usize = 48;
const LINKED_CELLS_PER_HYPERLINK: usize = 16;
const CODEPOINTS_PER_CHUNK: usize = 4;
const GRAPHEME_CHUNK_BYTES: usize = 16;
const STRING_CHUNK_BYTES: usize = 32;
const CHUNKS_PER_WORD: usize = 64;

#[derive(Default)]
struct Chunks {
    total: usize,
    longest: usize,
}

impl Chunks {
    fn add(&mut self, chunks: usize) {
        self.total += chunks;
        self.longest = self.longest.max(chunks);
    }

    fn room(&self, lost_per_word: usize) -> Option<usize> {
        let usable = CHUNKS_PER_WORD
            .checked_sub(lost_per_word)
            .filter(|usable| *usable > 0)?;
        Some((self.total * CHUNKS_PER_WORD).div_ceil(usable))
    }

    fn room_when_written_once(&self) -> Option<usize> {
        self.room(self.longest.saturating_sub(1))
    }

    fn room_when_grown_in_place(&self) -> Option<usize> {
        self.room(self.longest.saturating_sub(1) * 2)
    }
}

fn set_room(items: usize) -> usize {
    if items == 0 {
        0
    } else {
        ((items + 1) * 16).div_ceil(13)
    }
}

fn lower_short(payload: &mut [u8], at: usize, needed: usize) {
    let announced = u16::from_le_bytes([payload[at], payload[at + 1]]);
    let kept = u16::try_from(needed).map_or(announced, |needed| needed.min(announced));
    payload[at..at + 2].copy_from_slice(&kept.to_le_bytes());
}

fn lower_long(payload: &mut [u8], at: usize, needed: usize) {
    let field = [payload[at], payload[at + 1], payload[at + 2], payload[at + 3]];
    let announced = u32::from_le_bytes(field);
    let kept = u32::try_from(needed).map_or(announced, |needed| needed.min(announced));
    payload[at..at + 4].copy_from_slice(&kept.to_le_bytes());
}

fn fit_page(payload: &mut [u8]) -> Option<()> {
    let mut page = Page::read(payload)?;
    let styles = page.style_count();
    let links = page.link_count();
    let mut strings = Chunks::default();
    for length in page.link_text_lengths() {
        strings.add(length.div_ceil(STRING_CHUNK_BYTES));
    }
    let mut linked_cells = 0;
    for _ in 0..page.rows() {
        let (_, cells) = page.row()?;
        linked_cells += cells.iter().filter(|(_, _, link)| link.is_some()).count();
    }
    let mut graphemes = Chunks::default();
    for codepoints in page.grapheme_lengths()? {
        graphemes.add(codepoints.div_ceil(CODEPOINTS_PER_CHUNK));
    }

    let link_room = set_room(links).max(linked_cells.div_ceil(LINKED_CELLS_PER_HYPERLINK));
    lower_short(payload, STYLE_ROOM, set_room(styles));
    lower_short(payload, LINK_ROOM, link_room * HYPERLINK_BYTES);
    if let Some(chunks) = graphemes.room_when_grown_in_place() {
        lower_long(payload, GRAPHEME_ROOM, chunks * GRAPHEME_CHUNK_BYTES);
    }
    if let Some(chunks) = strings.room_when_written_once() {
        lower_long(payload, STRING_ROOM, chunks * STRING_CHUNK_BYTES);
    }
    Some(())
}

const CASTAGNOLI: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut value = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            value = (value >> 1) ^ (0x82f6_3b78 * (value & 1));
            bit += 1;
        }
        table[byte] = value;
        byte += 1;
    }
    table
};

fn checksum(covered: [&[u8]; 2]) -> u32 {
    !covered.into_iter().flatten().fold(u32::MAX, |crc, byte| {
        (crc >> 8) ^ CASTAGNOLI[usize::from(crc.to_le_bytes()[0] ^ byte)]
    })
}

fn seal(header: &mut [u8], payload: &[u8]) {
    let sum = checksum([&header[..CHECKSUM.start], payload]);
    header[CHECKSUM].copy_from_slice(&sum.to_le_bytes());
}

pub(crate) fn announced_history_limit(snapshot: &[u8]) -> Option<usize> {
    let (_, payload) = Bytes(snapshot.get(ENVELOPE_BYTES..)?).record()?;
    let limit = u64::from_le_bytes(payload.get(HISTORY_LIMIT)?.try_into().ok()?);
    usize::try_from(limit).ok().filter(|_| limit != UNLIMITED)
}

pub(crate) fn announce_history_limit(snapshot: &mut [u8], bytes: Option<usize>) -> Option<()> {
    let limit = bytes.map_or(Some(UNLIMITED), |bytes| u64::try_from(bytes).ok())?;
    let (tag, payload) = Bytes(snapshot.get(ENVELOPE_BYTES..)?).record()?;
    let record_bytes = RECORD_HEADER_BYTES + payload.len();
    if tag != TERMINAL_TAG || payload.len() < HISTORY_LIMIT.end {
        return None;
    }
    let (header, payload) = snapshot[ENVELOPE_BYTES..ENVELOPE_BYTES + record_bytes]
        .split_at_mut(RECORD_HEADER_BYTES);
    payload[HISTORY_LIMIT].copy_from_slice(&limit.to_le_bytes());
    seal(header, payload);
    Some(())
}

pub(crate) fn with_pages_no_larger_than_needed(snapshot: &[u8]) -> Option<Vec<u8>> {
    let mut fitted = snapshot.to_vec();
    let mut at = ENVELOPE_BYTES;
    while at < snapshot.len() {
        let mut rest = Bytes(snapshot.get(at..)?);
        let (tag, payload) = rest.record()?;
        let start = at + RECORD_HEADER_BYTES;
        let end = start + payload.len();
        if tag == PAGE_TAG {
            let (header, payload) = fitted[at..end].split_at_mut(RECORD_HEADER_BYTES);
            fit_page(payload)?;
            seal(header, payload);
        }
        at = end;
    }
    Some(fitted)
}
