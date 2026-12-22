use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::{Cell, RowIdentity, WideCell};

const WORD_BOUNDARIES: [char; 20] = [
    '\0', ' ', '\t', '\'', '"', '│', '`', '|', ':', ';', ',', '(', ')', '[', ']', '{', '}', '<',
    '>', '$',
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScreenIdentity {
    pub(crate) terminal: u64,
    pub(crate) alternate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellText {
    character: char,
    marks: u32,
    hyperlink: bool,
    spacer: bool,
}

impl CellText {
    pub(crate) fn of(cell: &Cell) -> Self {
        let marks = cell.zerowidth.as_ref().map_or(0, |marks| {
            let mut hasher = DefaultHasher::new();
            marks.hash(&mut hasher);
            hasher.finish() as u32
        });
        Self {
            character: cell.character,
            marks,
            hyperlink: cell.hyperlink,
            spacer: matches!(cell.wide, WideCell::SpacerTail | WideCell::SpacerHead),
        }
    }

    fn is_blank(self) -> bool {
        !self.spacer && matches!(self.character, '\0' | ' ' | '\t')
    }

    fn is_boundary(self) -> bool {
        !self.spacer && WORD_BOUNDARIES.contains(&self.character)
    }

    fn is_rule(self) -> bool {
        !self.spacer && matches!(self.character, '|' | '\u{2500}'..='\u{259f}')
    }

    fn is_ink(self) -> bool {
        !self.is_blank() && !self.is_rule()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowText {
    pub(crate) cells: Arc<[CellText]>,
    pub(crate) wraps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aim {
    Cell,
    Word,
    Line,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenCell {
    rows: Arc<ViewportRows>,
    row: usize,
    column: usize,
}

impl SeenCell {
    pub fn is_on_the_row_of(&self, other: &Self) -> bool {
        self.rows.screen == other.rows.screen
            && self.rows.identities.get(self.row) == other.rows.identities.get(other.row)
            && self.rows.rows.get(self.row) == other.rows.rows.get(other.row)
    }

    pub fn is_the_link_of(&self, other: &Self) -> bool {
        self.rows.screen == other.rows.screen
            && self.rows.id(self.row) == other.rows.id(other.row)
            && self.reads_like(other, Aim::Link)
    }

    pub fn has_the_columns_of(&self, other: &Self, mut columns: RangeInclusive<usize>) -> bool {
        self.rows.columns == other.rows.columns
            && columns.all(|column| {
                let shown = self.rows.cell(self.start_of_row() + column);
                shown.is_some() && shown == other.rows.cell(other.start_of_row() + column)
            })
    }

    fn start_of_row(&self) -> usize {
        self.row * self.rows.columns
    }

    fn reads_like(&self, painted: &Self, aim: Aim) -> bool {
        self.has_the_text_of(painted, &self.aimed(aim), &painted.aimed(aim))
    }

    fn keeps_the_block_of(&self, painted: &Self) -> bool {
        match (self.block(), painted.block()) {
            (Some(here), Some(there)) => self.has_the_text_of(painted, &here, &there),
            _ => false,
        }
    }

    fn has_the_text_of(
        &self,
        painted: &Self,
        here: &RangeInclusive<usize>,
        there: &RangeInclusive<usize>,
    ) -> bool {
        let (at, painted_at) = (self.offset(), painted.offset());
        self.rows.columns == painted.rows.columns
            && self.column == painted.column
            && at - here.start() == painted_at - there.start()
            && here.end() - at == there.end() - painted_at
            && here
                .clone()
                .zip(there.clone())
                .all(|(here, there)| self.rows.cell(here) == painted.rows.cell(there))
    }

    fn shows_text(&self, aim: Aim) -> bool {
        self.aimed(aim)
            .any(|offset| self.rows.cell(offset).is_some_and(CellText::is_ink))
    }

    fn offset(&self) -> usize {
        self.start_of_row() + self.column
    }

    fn aimed(&self, aim: Aim) -> RangeInclusive<usize> {
        let at = self.offset();
        let Some(cell) = self.rows.cell(at) else {
            return at..=at;
        };
        match aim {
            Aim::Cell if cell.is_boundary() => at..=at,
            Aim::Cell | Aim::Word => self
                .rows
                .run(at, true, |other| other.is_boundary() == cell.is_boundary()),
            Aim::Line => self.rows.run(at, true, |_| true),
            Aim::Link => self
                .rows
                .run(at, false, |other| other.hyperlink == cell.hyperlink),
        }
    }

    fn block(&self) -> Option<RangeInclusive<usize>> {
        let at = self.offset();
        let panel = self.rows.run(at, false, |cell| !cell.is_rule());
        let anchor = panel
            .clone()
            .filter(|offset| self.rows.cell(*offset).is_some_and(CellText::is_ink))
            .min_by_key(|offset| offset.abs_diff(at))?;
        let blank = |offset: usize| self.rows.cell(offset).is_some_and(CellText::is_blank);
        let start = (*panel.start()..anchor)
            .rev()
            .find(|offset| blank(*offset) && blank(offset + 1))
            .map_or(*panel.start(), |gap| gap + 2);
        let end = (anchor + 1..=*panel.end())
            .find(|offset| blank(*offset) && blank(offset - 1))
            .map_or(*panel.end(), |gap| gap - 2);
        Some(start.min(at)..=end.max(at))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewportRows {
    pub(crate) screen: ScreenIdentity,
    pub(crate) identities: Arc<[RowIdentity]>,
    pub(crate) rows: Arc<[RowText]>,
    pub(crate) columns: usize,
    pub(crate) display_offset: usize,
}

impl ViewportRows {
    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn len(&self) -> usize {
        self.identities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.identities.is_empty()
    }

    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    pub fn cell_at(&self, line: i32, column: usize) -> Option<SeenCell> {
        let row = i64::from(line) + i64::try_from(self.display_offset).ok()?;
        let row = usize::try_from(row).ok()?;
        self.cell_on(row, column)
    }

    fn cell_on(&self, row: usize, column: usize) -> Option<SeenCell> {
        (row < self.len() && column < self.columns).then(|| SeenCell {
            rows: Arc::new(self.clone()),
            row,
            column,
        })
    }

    pub fn line_of(&self, seen: &SeenCell, aim: Aim) -> Option<i32> {
        let row = self.row_of(&seen.rows, seen.row)?;
        self.cell_on(row, seen.column)?
            .reads_like(seen, aim)
            .then(|| self.line(row))?
    }

    pub fn line_showing(&self, seen: &SeenCell, aim: Aim) -> Option<i32> {
        self.line_of(seen, aim).or_else(|| {
            if self.rows_crossed(seen) {
                return None;
            }
            let here = self.cell_on(seen.row, seen.column)?;
            let unchanged = match aim {
                Aim::Cell => here.keeps_the_block_of(seen),
                Aim::Word | Aim::Line | Aim::Link => {
                    seen.shows_text(aim) && here.reads_like(seen, aim)
                }
            };
            unchanged.then(|| self.line(seen.row))?
        })
    }

    pub fn line_nearest(&self, seen: &SeenCell) -> Option<i32> {
        self.line_showing(seen, Aim::Cell).or_else(|| {
            if self.row_of(&seen.rows, seen.row).is_some() {
                return None;
            }
            let survivor = |row: usize| self.row_of(&seen.rows, row);
            let last = self.len().checked_sub(1)?;
            let left_at_the_top = (seen.row + 1..seen.rows.len()).find_map(survivor) == Some(0);
            let left_at_the_bottom = (0..seen.row).rev().find_map(survivor) == Some(last);
            match (left_at_the_top, left_at_the_bottom) {
                (true, _) => self.line(0),
                (_, true) => self.line(last),
                _ => None,
            }
        })
    }

    pub fn first_line(&self) -> Option<i32> {
        self.line(0)
    }

    pub fn last_line(&self) -> Option<i32> {
        self.line(self.len().checked_sub(1)?)
    }

    fn rows_crossed(&self, seen: &SeenCell) -> bool {
        (0..seen.rows.len()).any(|row| {
            self.row_of(&seen.rows, row).is_some_and(|now| {
                (row > seen.row && now <= seen.row) || (row < seen.row && now >= seen.row)
            })
        })
    }

    fn row_of(&self, painted: &Self, row: usize) -> Option<usize> {
        let id = painted.id(row)?;
        (self.screen == painted.screen)
            .then(|| self.identities.iter().position(|live| live.id == id))?
    }

    fn id(&self, row: usize) -> Option<crate::RowId> {
        self.identities.get(row).map(|identity| identity.id)
    }

    fn cell(&self, offset: usize) -> Option<CellText> {
        let row = self.rows.get(offset.checked_div(self.columns)?)?;
        row.cells.get(offset % self.columns).copied()
    }

    fn joined(&self, offset: usize, across_rows: bool) -> bool {
        !(offset + 1).is_multiple_of(self.columns)
            || (across_rows
                && self
                    .rows
                    .get(offset / self.columns)
                    .is_some_and(|row| row.wraps))
    }

    fn run(
        &self,
        at: usize,
        across_rows: bool,
        belongs: impl Fn(CellText) -> bool,
    ) -> RangeInclusive<usize> {
        let belongs = |offset: usize| self.cell(offset).is_some_and(&belongs);
        let (mut start, mut end) = (at, at);
        while start > 0 && self.joined(start - 1, across_rows) && belongs(start - 1) {
            start -= 1;
        }
        while self.joined(end, across_rows) && belongs(end + 1) {
            end += 1;
        }
        start..=end
    }

    fn line(&self, row: usize) -> Option<i32> {
        i32::try_from(i64::try_from(row).ok()? - i64::try_from(self.display_offset).ok()?).ok()
    }
}
