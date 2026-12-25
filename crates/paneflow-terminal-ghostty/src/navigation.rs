use paneflow_libghostty_sys as sys;

use crate::engine::DisplayTerminal;
use crate::formatter::{BoundedOutput, FormatterOptions};
use crate::handles::check;
use crate::snapshot_ffi::copy_buffer;
use crate::{GhosttyError, Hyperlink, Point, Result, SelectionRange};

const MAX_HYPERLINK_BYTES: usize = 8192;
pub(crate) const MAX_SELECTION_BYTES: usize = 400_000;

impl DisplayTerminal {
    pub fn set_selection(&mut self, range: SelectionRange) -> Result<()> {
        let start = self.grid_ref(range.start)?;
        let end = self.grid_ref(range.end)?;
        let selection = sys::GhosttySelection {
            start,
            end,
            rectangle: range.rectangle,
        };
        self.install_selection(&selection)
    }

    pub fn selection_text(&self) -> Result<Option<String>> {
        let Some(selection) = self.active_selection()? else {
            return Ok(None);
        };
        let output = self.text_of(&selection)?;
        if output.total > MAX_SELECTION_BYTES {
            return Err(GhosttyError::LimitExceeded {
                resource: "selection text",
                limit: MAX_SELECTION_BYTES,
            });
        }
        String::from_utf8(output.bytes)
            .map(Some)
            .map_err(|_| GhosttyError::InvalidUtf8("selection text"))
    }

    pub(crate) fn text_of(&self, selection: &sys::GhosttySelection) -> Result<BoundedOutput> {
        let formatter = self.formatter(FormatterOptions::plain_text())?;
        formatter.select(selection)?;
        formatter.format_bounded(MAX_SELECTION_BYTES)
    }

    fn active_selection(&self) -> Result<Option<sys::GhosttySelection>> {
        let mut selection = std::mem::MaybeUninit::<sys::GhosttySelection>::uninit();
        let result = unsafe {
            sys::ghostty_terminal_get(
                self.terminal.raw(),
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SELECTION,
                selection.as_mut_ptr().cast(),
            )
        };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("terminal_get_selection", result)?;
        Ok(Some(unsafe { selection.assume_init() }))
    }

    pub fn clear_selection(&mut self) -> Result<()> {
        let result = unsafe {
            sys::ghostty_terminal_set(
                self.terminal.raw(),
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SELECTION,
                std::ptr::null(),
            )
        };
        check("clear_selection", result)
    }

    pub fn hyperlink_at(&self, point: Point) -> Result<Option<Hyperlink>> {
        let reference = self.grid_ref(point)?;
        let bytes = copy_buffer(
            "hyperlink URI",
            MAX_HYPERLINK_BYTES,
            |buffer, len, written| unsafe {
                sys::ghostty_grid_ref_hyperlink_uri(&reference, buffer, len, written)
            },
        )?;
        Ok(bytes.map(|bytes| Hyperlink {
            point,
            uri: crate::screen_format::readable(bytes),
        }))
    }

    pub(crate) fn install_optional_selection(
        &mut self,
        result: sys::GhosttyResult,
        selection: &sys::GhosttySelection,
    ) -> Result<bool> {
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            Ok(false)
        } else {
            check("derive_selection", result)?;
            self.install_selection(selection)?;
            Ok(true)
        }
    }

    pub(crate) fn install_selection(&mut self, selection: &sys::GhosttySelection) -> Result<()> {
        let result = unsafe {
            sys::ghostty_terminal_set(
                self.terminal.raw(),
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SELECTION,
                (selection as *const sys::GhosttySelection).cast(),
            )
        };
        check("set_selection", result)
    }
}
