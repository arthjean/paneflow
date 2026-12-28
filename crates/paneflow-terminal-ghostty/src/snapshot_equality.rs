use std::collections::HashMap;

const ENVELOPE_BYTES: usize = 10;
const PAGE_TAG: u16 = 3;
const STYLE_BYTES: usize = 16;
const PAGE_CAPACITY_BYTES: usize = 12;
const STYLE_SHIFT: u32 = 26;
const LINK_SHIFT: u32 = 48;
const ID_MASK: u64 = 0xffff;
const IMPLICIT_LINK: u64 = 1;
const EXPLICIT_LINK: u64 = 2;

pub(crate) struct Bytes<'a>(pub(crate) &'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self, size: usize) -> Option<u64> {
        let mut word = [0; 8];
        word[..size].copy_from_slice(self.take(size)?);
        Some(u64::from_le_bytes(word))
    }

    fn short(&mut self) -> Option<u16> {
        self.number(2)?.try_into().ok()
    }

    fn length(&mut self, size: usize) -> Option<usize> {
        self.number(size)?.try_into().ok()
    }

    pub(crate) fn record(&mut self) -> Option<(u16, &'a [u8])> {
        let tag = self.short()?;
        let length = self.length(4)?;
        self.take(4)?;
        Some((tag, self.take(length)?))
    }

    fn text_length(&mut self) -> Option<usize> {
        let length = self.length(4)?;
        self.take(length)?;
        Some(length)
    }

    fn link(&mut self) -> Option<&'a [u8]> {
        let whole = self.0;
        match self.number(1)? {
            IMPLICIT_LINK => {
                self.take(4)?;
            }
            EXPLICIT_LINK => {
                self.text_length()?;
            }
            _ => return None,
        }
        self.text_length()?;
        whole.get(..whole.len() - self.0.len())
    }
}

pub(crate) struct Page<'a> {
    columns: u16,
    rows: u16,
    styles: HashMap<u64, &'a [u8]>,
    links: HashMap<u64, &'a [u8]>,
    grid: Bytes<'a>,
}

pub(crate) type Cell<'a> = (u64, Option<&'a [u8]>, Option<&'a [u8]>);

impl<'a> Page<'a> {
    pub(crate) fn read(payload: &'a [u8]) -> Option<Self> {
        let mut bytes = Bytes(payload);
        let (columns, rows) = (bytes.short()?, bytes.short()?);
        let (style_count, link_count) = (bytes.short()?, bytes.short()?);
        bytes.take(PAGE_CAPACITY_BYTES)?;
        let mut styles = HashMap::new();
        for _ in 0..style_count {
            styles.insert(bytes.number(2)?, bytes.take(STYLE_BYTES)?);
        }
        let mut links = HashMap::new();
        for _ in 0..link_count {
            links.insert(bytes.number(2)?, bytes.link()?);
        }
        Some(Self {
            columns,
            rows,
            styles,
            links,
            grid: bytes,
        })
    }

    pub(crate) fn rows(&self) -> u16 {
        self.rows
    }

    pub(crate) fn style_count(&self) -> usize {
        self.styles.len()
    }

    pub(crate) fn link_count(&self) -> usize {
        self.links.len()
    }

    pub(crate) fn link_text_lengths(&self) -> impl Iterator<Item = usize> {
        self.links.values().flat_map(|link| {
            let mut link = Bytes(link);
            let name = match link.number(1) {
                Some(EXPLICIT_LINK) => link.text_length(),
                _ => link.take(4).map(|_| 0),
            };
            [name, link.text_length()].into_iter().flatten()
        })
    }

    pub(crate) fn grapheme_lengths(&mut self) -> Option<Vec<usize>> {
        let count = self.grid.length(4)?;
        (0..count)
            .map(|_| {
                self.grid.take(4)?;
                let codepoints = self.grid.length(2)?;
                self.grid.take(codepoints * 4)?;
                Some(codepoints)
            })
            .collect()
    }

    pub(crate) fn row(&mut self) -> Option<(u64, Vec<Cell<'a>>)> {
        let flags = self.grid.number(1)?;
        let count = self.grid.short()?;
        let size = 1 << ((flags >> 4) & 3);
        let cells = (0..count)
            .map(|_| self.cell(size))
            .collect::<Option<_>>()?;
        Some((flags & 0xf, cells))
    }

    fn cell(&mut self, size: usize) -> Option<Cell<'a>> {
        let word = self.grid.number(size)?;
        if size < 4 {
            return Some((word << 2, None, None));
        }
        let named = |table: &HashMap<u64, &'a [u8]>, shift: u32| match (word >> shift) & ID_MASK {
            0 => Some(None),
            id => table.get(&id).map(|value| Some(*value)),
        };
        let style = named(&self.styles, STYLE_SHIFT)?;
        let link = named(&self.links, LINK_SHIFT)?;
        let rest = word & !(ID_MASK << STYLE_SHIFT) & !(ID_MASK << LINK_SHIFT);
        Some((rest, style, link))
    }
}

fn same_page(one: &[u8], other: &[u8]) -> Option<bool> {
    let (mut one, mut other) = (Page::read(one)?, Page::read(other)?);
    if (one.columns, one.rows) != (other.columns, other.rows) {
        return Some(false);
    }
    for _ in 0..one.rows {
        if one.row()? != other.row()? {
            return Some(false);
        }
    }
    Some(one.grid.0 == other.grid.0)
}

fn compare(one: &[u8], other: &[u8]) -> Option<bool> {
    let (mut one, mut other) = (Bytes(one), Bytes(other));
    if one.take(ENVELOPE_BYTES)? != other.take(ENVELOPE_BYTES)? {
        return Some(false);
    }
    while !one.0.is_empty() && !other.0.is_empty() {
        let ((tag, first), (other_tag, second)) = (one.record()?, other.record()?);
        let same = tag == other_tag
            && (first == second || (tag == PAGE_TAG && same_page(first, second)?));
        if !same {
            return Some(false);
        }
    }
    Some(one.0.is_empty() && other.0.is_empty())
}

pub(crate) fn hold_the_same(one: &[u8], other: &[u8]) -> bool {
    one == other || compare(one, other).unwrap_or(false)
}
