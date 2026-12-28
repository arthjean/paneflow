use crate::Result;
use crate::engine::DisplayTerminal;
use crate::snapshot_ffi::{TerminalCols, TerminalRows, terminal_get};
use crate::snapshot_room::{SMALLEST_PAGE_BYTES, most_rows_in_smallest_page};

const MOST_ROOM_PER_CONFIGURED_BYTE: usize = 2;
const ROOM_OF_A_SMALLEST_PAGE_BYTES: usize = 100 * 4 * 1024;
const SMALLEST_ROOM_BYTES: usize = 6 * ROOM_OF_A_SMALLEST_PAGE_BYTES;
const UNEVEN_PAGES_BYTES: usize = 2 * SMALLEST_PAGE_BYTES;

fn fewest_pages(columns: u16, screen_rows: u16) -> usize {
    usize::from(screen_rows).div_ceil(most_rows_in_smallest_page(columns).max(1)) + 1
}

pub(crate) fn bytes_the_engine_allows(
    configured_bytes: usize,
    columns: u16,
    screen_rows: u16,
) -> usize {
    configured_bytes.max(fewest_pages(columns, screen_rows) * ROOM_OF_A_SMALLEST_PAGE_BYTES)
}

pub(crate) fn most_room(allowed_bytes: usize) -> usize {
    allowed_bytes
        .saturating_mul(MOST_ROOM_PER_CONFIGURED_BYTE)
        .max(SMALLEST_ROOM_BYTES)
}

pub(crate) struct HistoryRoom {
    configured_bytes: usize,
    columns: u16,
    screen_rows: u16,
    rows: usize,
    rows_once_woken: usize,
    pages_once_woken: u64,
    most_rows: usize,
}

impl HistoryRoom {
    pub(crate) fn configured_bytes(&self) -> usize {
        self.configured_bytes
    }

    fn most_bytes(&self) -> usize {
        most_room(bytes_the_engine_allows(
            self.configured_bytes,
            self.columns,
            self.screen_rows,
        ))
    }

    fn most_rows_without_naps(&self) -> usize {
        (self.configured_bytes / SMALLEST_PAGE_BYTES)
            .max(fewest_pages(self.columns, self.screen_rows) + 1)
            .saturating_mul(most_rows_in_smallest_page(self.columns))
    }

    fn wait_for_a_new_page(&mut self) {
        let one_page = most_rows_in_smallest_page(self.columns);
        self.most_rows = self
            .most_rows_without_naps()
            .max(self.rows.saturating_add(one_page));
    }

    fn bytes_that_still_hold_every_row(&self) -> usize {
        let most = self.most_bytes();
        let most_rows = self.most_rows_without_naps();
        let share = most as u128 * self.rows as u128 / most_rows.max(1) as u128;
        usize::try_from(share)
            .unwrap_or(most)
            .saturating_add(UNEVEN_PAGES_BYTES)
            .min(most)
    }
}

impl DisplayTerminal {
    pub(crate) fn keep_room_for_woken_history(&mut self, configured_bytes: usize) -> Result<()> {
        let (columns, screen_rows) = self.size_now()?;
        let rows = self.primary_history_rows()?.unwrap_or(0);
        let mut room = HistoryRoom {
            configured_bytes,
            columns,
            screen_rows,
            rows,
            rows_once_woken: rows,
            pages_once_woken: self.memory_usage()?.primary_pages,
            most_rows: 0,
        };
        room.most_rows = room.most_rows_without_naps();
        if rows > room.most_rows {
            room.wait_for_a_new_page();
        }
        self.history_room = Some(room);
        Ok(())
    }

    pub(crate) fn most_bytes_once_woken(&self, configured_bytes: usize) -> usize {
        let has_a_new_page = |room: &HistoryRoom| {
            room.rows < room.rows_once_woken
                || !self
                    .memory_usage()
                    .is_ok_and(|usage| usage.primary_pages == room.pages_once_woken)
        };
        match &self.history_room {
            Some(room) if has_a_new_page(room) => room.bytes_that_still_hold_every_row(),
            _ => {
                let size = self.callbacks.size();
                most_room(bytes_the_engine_allows(configured_bytes, size.cols, size.rows))
            }
        }
    }

    pub(crate) fn note_changed_history(&mut self) {
        self.invalidate_search_rail();
        if let Some(mut room) = self.history_room.take() {
            let is_kept = self.remove_rows_no_terminal_keeps(&mut room).unwrap_or(true);
            self.history_room = is_kept.then_some(room);
        }
    }

    fn remove_rows_no_terminal_keeps(&mut self, room: &mut HistoryRoom) -> Result<bool> {
        let Some(rows) = self.primary_history_rows()? else {
            return Ok(true);
        };
        let (columns, screen_rows) = self.size_now()?;
        room.rows = rows;
        room.screen_rows = screen_rows;
        if columns != room.columns {
            room.columns = columns;
            room.wait_for_a_new_page();
        }
        if rows == 0 {
            self.set_scrollback_max_bytes(Some(room.configured_bytes))?;
            return Ok(false);
        }
        if rows > room.most_rows {
            room.most_rows = room.most_rows_without_naps();
            let most = room.most_bytes();
            let mut bytes = usize::try_from(self.memory_usage()?.primary_virtual_bytes)
                .unwrap_or(most)
                .min(most);
            while room.rows > room.most_rows && bytes > room.configured_bytes {
                bytes = bytes
                    .saturating_sub(SMALLEST_PAGE_BYTES / 2)
                    .max(room.configured_bytes);
                self.set_scrollback_max_bytes(Some(bytes))?;
                room.rows = self.scrollback_rows()?;
            }
            self.set_scrollback_max_bytes(Some(most))?;
        }
        Ok(true)
    }

    fn primary_history_rows(&self) -> Result<Option<usize>> {
        if self.shows_alternate_screen()? {
            return Ok(None);
        }
        self.scrollback_rows().map(Some)
    }

    fn size_now(&self) -> Result<(u16, u16)> {
        let terminal = self.terminal.raw();
        Ok((
            terminal_get::<TerminalCols>(terminal)?,
            terminal_get::<TerminalRows>(terminal)?,
        ))
    }
}
