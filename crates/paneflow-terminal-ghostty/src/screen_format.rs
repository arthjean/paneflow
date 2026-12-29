use paneflow_libghostty_sys as sys;

use crate::engine::DisplayTerminal;
use crate::handles::check;
use crate::html_output::{self, PageColors};
use crate::snapshot_ffi::{
    TerminalCols, TerminalCursorPendingWrap, TerminalCursorX, TerminalCursorY, TerminalRows, ghostty_point,
    raw_cell_wide, terminal_get,
};
use crate::{
    CursorShape, FormatterFormat, FormatterOptions, GhosttyError, PALETTE_LEN, Result, Rgb,
    TerminalExtra,
};

pub const MAX_SCREEN_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
const LINE_END: &str = "\r\n";

const INSERT: Neutral = Neutral {
    packed: ANSI_MODE | 4,
    during: "\x1b[4l",
    restored: "\x1b[4h",
    disturbs_when: true,
    moves_cursor: false,
};
const WRAPAROUND: Neutral = Neutral {
    packed: 7,
    during: "\x1b[?7h",
    restored: "\x1b[?7l",
    disturbs_when: false,
    moves_cursor: false,
};
const ORIGIN: Neutral = Neutral {
    packed: 6,
    during: "\x1b[?6l",
    restored: "\x1b[?6h",
    disturbs_when: true,
    moves_cursor: true,
};
const ANSI_MODE: u16 = 1 << 15;

const GRAPHEME_CLUSTER: u16 = 2027;
const ALTERNATE_SCREEN_MODES: [u16; 3] = [47, 1047, 1049];

struct Neutral {
    packed: u16,
    during: &'static str,
    restored: &'static str,
    disturbs_when: bool,
    moves_cursor: bool,
}

const MODES: [(&str, u16, bool, bool); 43] = [
    ("disable_keyboard", 2, true, false),
    ("insert", 4, true, false),
    ("send_receive_mode", 12, true, true),
    ("linefeed", 20, true, false),
    ("cursor_keys", 1, false, false),
    ("132_column", 3, false, false),
    ("slow_scroll", 4, false, false),
    ("reverse_colors", 5, false, false),
    ("origin", 6, false, false),
    ("wraparound", 7, false, true),
    ("autorepeat", 8, false, false),
    ("mouse_event_x10", 9, false, false),
    ("cursor_blinking", 12, false, false),
    ("cursor_visible", 25, false, true),
    ("enable_mode_3", 40, false, false),
    ("reverse_wrap", 45, false, false),
    ("alt_screen_legacy", 47, false, false),
    ("keypad_keys", 66, false, false),
    ("backarrow_key_mode", 67, false, false),
    ("enable_left_and_right_margin", 69, false, false),
    ("mouse_event_normal", 1000, false, false),
    ("mouse_event_button", 1002, false, false),
    ("mouse_event_any", 1003, false, false),
    ("focus_event", 1004, false, false),
    ("mouse_format_utf8", 1005, false, false),
    ("mouse_format_sgr", 1006, false, false),
    ("mouse_alternate_scroll", 1007, false, true),
    ("mouse_format_urxvt", 1015, false, false),
    ("mouse_format_sgr_pixels", 1016, false, false),
    ("ignore_keypad_with_numlock", 1035, false, true),
    ("alt_esc_prefix", 1036, false, true),
    ("alt_sends_escape", 1039, false, false),
    ("reverse_wrap_extended", 1045, false, false),
    ("alt_screen", 1047, false, false),
    ("save_cursor", 1048, false, false),
    ("alt_screen_save_cursor_clear_enter", 1049, false, false),
    ("bracketed_paste", 2004, false, false),
    ("synchronized_output", 2026, false, false),
    ("grapheme_cluster", 2027, false, true),
    ("report_color_scheme", 2031, false, false),
    ("report_visibility", 2033, false, false),
    ("in_band_size_reports", 2048, false, false),
    ("kitty_paste_events", 5522, false, false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalMode {
    pub name: &'static str,
    pub number: u16,
    pub ansi: bool,
    pub set: bool,
    pub default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridSpace {
    Active,
    Screen,
    History,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaPosition {
    Cursor,
    Cell { space: GridSpace, x: u32, y: u32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormatArea {
    pub from: Option<AreaPosition>,
    pub to: Option<AreaPosition>,
    pub rectangle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AreaError {
    #[error("column {x} is outside the terminal, which has {columns} columns")]
    Column { x: u32, columns: u16 },
    #[error("row {y} is outside the screen, whose rows go from 0 to {last}")]
    Row { y: u32, last: usize },
    #[error("row {y} is outside the history, which has {rows} rows")]
    History { y: u32, rows: usize },
}

#[derive(Debug, thiserror::Error)]
pub enum ScreenFormatError {
    #[error(transparent)]
    Area(#[from] AreaError),
    #[error("the output is {bytes} bytes, more than the {limit} the server formats at once")]
    TooLarge { bytes: usize, limit: usize },
    #[error(transparent)]
    Terminal(#[from] GhosttyError),
}

type Outcome<T> = std::result::Result<T, ScreenFormatError>;

impl DisplayTerminal {
    pub fn format_screen(
        &mut self,
        options: FormatterOptions,
        area: Option<&FormatArea>,
    ) -> Outcome<String> {
        self.format_screen_within(options, area, "", MAX_SCREEN_OUTPUT_BYTES)
    }

    pub fn latest_replay_within(&mut self, limit: usize) -> Outcome<String> {
        let colors = self.changed_palette()? + &self.changed_colors()?;
        let limit = limit.saturating_sub(colors.len());
        let history = self.scrollback_rows()?;
        let replay = match self.replay_from(0, "", limit) {
            Err(ScreenFormatError::TooLarge { bytes, .. }) if history > 0 => {
                self.replay_with_plain_beginning(history, bytes, limit)
            }
            whole => whole,
        };
        Ok(colors + &replay?)
    }

    fn replay_with_plain_beginning(
        &mut self,
        history: usize,
        mut bytes: usize,
        limit: usize,
    ) -> Outcome<String> {
        let styled_limit = limit - limit / 4;
        let enough = styled_limit - styled_limit / 8;
        let (mut fits, mut too_long, mut styled) = (0, history, None);
        while too_long - fits > 1 + fits / 16 && styled.is_none_or(|styled| styled < enough) {
            let tried = if fits == 0 {
                let within = too_long.saturating_mul(styled_limit) / bytes.max(styled_limit);
                (within - within / 16).clamp(1, too_long - 1)
            } else {
                (fits + too_long) / 2
            };
            match self.replay_from(history - tried, "", styled_limit) {
                Ok(replay) => (fits, styled) = (tried, Some(replay.len())),
                Err(ScreenFormatError::TooLarge { bytes: over, .. }) => {
                    (too_long, bytes) = (tried, over);
                }
                Err(error) => return Err(error),
            }
        }
        let first = history - fits;
        let styled = match styled {
            Some(styled) => styled,
            None => self.replay_from(first, "", limit)?.len(),
        };
        let beginning = self.plain_lines_before(first, limit - styled)?;
        self.replay_from(first, &beginning, limit)
    }

    fn plain_lines_before(&self, row: usize, limit: usize) -> Outcome<String> {
        let span = Span {
            from: Cell { row: 0, column: 0 },
            to: Cell {
                row: row - 1,
                column: self.columns()?.saturating_sub(1),
            },
            rectangle: false,
        };
        let options = FormatterOptions::plain_text();
        let text = readable(self.formatted(options, Some(span), MAX_SCREEN_OUTPUT_BYTES)?);
        let mut room = limit;
        let mut latest = Vec::new();
        for line in text.rsplit('\n') {
            let Some(left) = room.checked_sub(line.len() + LINE_END.len()) else {
                let cut = line.len() - room.saturating_sub(LINE_END.len()).min(line.len());
                let cut = line.ceil_char_boundary(cut);
                if cut < line.len() {
                    latest.push(&line[cut..]);
                }
                break;
            };
            latest.push(line);
            room = left;
        }
        Ok(latest
            .iter()
            .rev()
            .flat_map(|line| [*line, LINE_END])
            .collect())
    }

    fn replay_from(&mut self, row: usize, before: &str, limit: usize) -> Outcome<String> {
        let mut options = FormatterOptions::replay();
        options.extra.palette = false;
        let from = AreaPosition::Cell {
            space: GridSpace::Screen,
            x: 0,
            y: u32::try_from(row).unwrap_or(u32::MAX),
        };
        let area = FormatArea {
            from: Some(from),
            ..FormatArea::default()
        };
        self.format_screen_within(options, Some(&area), before, limit)
    }

    fn format_screen_within(
        &mut self,
        options: FormatterOptions,
        area: Option<&FormatArea>,
        before: &str,
        limit: usize,
    ) -> Outcome<String> {
        let cursor = (options.emit == FormatterFormat::Vt && options.extra.screen.cursor)
            .then(|| self.snapshot_live().map(|content| content.cursor))
            .transpose()?;
        let span = area.map(|area| self.span(area)).transpose()?;
        let plain = FormatterOptions {
            extra: TerminalExtra::default(),
            ..options
        };
        let replayed_lines = options.emit == FormatterFormat::Vt
            && options.unwrap
            && !span.is_some_and(|span| span.rectangle);
        let content = if replayed_lines {
            self.joined_lines(plain, span, limit)?
        } else {
            self.formatted(plain, span, limit)?
        };
        let output = match options.emit {
            FormatterFormat::Plain => readable(content),
            FormatterFormat::Html => {
                html_output::safe_page(&readable(content), &self.page_colors()?)
            }
            FormatterFormat::Vt if options.extra == TerminalExtra::default() => readable(content),
            FormatterFormat::Vt => {
                let content = [before.as_bytes(), &content].concat();
                let mut output = self.with_state(options, content, limit)?;
                if let Some(cursor) = cursor {
                    output.extend_from_slice(cursor_style(cursor.shape, cursor.blinking));
                }
                readable(output)
            }
        };
        if output.len() > limit {
            return Err(ScreenFormatError::TooLarge {
                bytes: output.len(),
                limit,
            });
        }
        Ok(output)
    }

    pub fn terminal_modes(&self) -> Result<Vec<TerminalMode>> {
        MODES
            .iter()
            .map(|&(name, number, ansi, default)| {
                let packed = if ansi { number | ANSI_MODE } else { number };
                Ok(TerminalMode {
                    name,
                    number,
                    ansi,
                    set: self.mode(packed)?,
                    default,
                })
            })
            .collect()
    }

    fn formatted(
        &self,
        options: FormatterOptions,
        span: Option<Span>,
        limit: usize,
    ) -> Outcome<Vec<u8>> {
        let formatter = self.formatter(options)?;
        if let Some(span) = span {
            formatter.select(&sys::GhosttySelection {
                start: self.cell_ref(span.from)?,
                end: self.cell_ref(span.to)?,
                rectangle: span.rectangle,
            })?;
        }
        let output = formatter.format_bounded(limit)?;
        if output.total > limit {
            return Err(ScreenFormatError::TooLarge {
                bytes: output.total,
                limit,
            });
        }
        Ok(output.bytes)
    }

    fn joined_lines(
        &self,
        options: FormatterOptions,
        span: Option<Span>,
        limit: usize,
    ) -> Outcome<Vec<u8>> {
        let whole = match span {
            Some(span) => span,
            None => self.span(&FormatArea::default())?,
        }
        .ordered();
        let rows = usize::from(terminal_get::<TerminalRows>(self.terminal.raw())?);
        let mut lines = LineWriter {
            terminal: self,
            options,
            limit,
            output: Vec::new(),
            from: whole.from,
            at_last_column: false,
        };
        let mut start = whole.from.row;
        for row in whole.from.row..=whole.to.row {
            let joint = if row == whole.to.row {
                Joint::LineEnd
            } else {
                self.joint(row)?
            };
            if joint == Joint::Joined {
                continue;
            }
            let continued = row - start + usize::from(lines.at_last_column);
            if continued > 0 && self.any_styled(start, row)? {
                if lines.from.row < start {
                    lines.end_at_row(start - 1)?;
                }
                lines.keep_in_view(start, row, continued, rows)?;
                if joint == Joint::WideAlone {
                    lines.end_beside_filler(row)?;
                } else if row < whole.to.row {
                    lines.end_at_row(row)?;
                }
            } else if joint == Joint::WideAlone {
                lines.end_beside_filler(row)?;
            } else if joint == Joint::Broken || (joint == Joint::LineEnd && lines.at_last_column) {
                if row == whole.to.row {
                    break;
                }
                lines.end_at_row(row)?;
            }
            start = row + 1;
        }
        lines.write_last(whole.to)?;
        Ok(lines.output)
    }

    fn any_styled(&self, from: usize, to: usize) -> Result<bool> {
        for row in from..=to {
            let first = self.cell_ref(Cell { row, column: 0 })?;
            if row_flag(&first, sys::GhosttyRowData_GHOSTTY_ROW_DATA_STYLED)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn has_text(&self, row: usize) -> Result<bool> {
        self.has_text_in(row, 0..self.columns()?)
    }

    fn has_text_in(&self, row: usize, columns: std::ops::Range<usize>) -> Result<bool> {
        for column in columns.rev() {
            let cell = self.cell_ref(Cell { row, column })?;
            if matches!(edge(&cell)?, Edge::Wide | Edge::Text) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn last_edge(&self, row: usize) -> Result<Edge> {
        edge(&self.cell_ref(Cell {
            row,
            column: self.columns()?.saturating_sub(1),
        })?)
    }

    fn joint(&self, row: usize) -> Result<Joint> {
        let last = self.cell_ref(Cell {
            row,
            column: self.columns()?.saturating_sub(1),
        })?;
        let first = self.cell_ref(Cell {
            row: row + 1,
            column: 0,
        })?;
        let wraps = row_flag(&last, sys::GhosttyRowData_GHOSTTY_ROW_DATA_WRAP)?;
        let continues = row_flag(
            &first,
            sys::GhosttyRowData_GHOSTTY_ROW_DATA_WRAP_CONTINUATION,
        )?;
        if !wraps && !continues {
            return Ok(Joint::LineEnd);
        }
        let (last, first) = (edge(&last)?, edge(&first)?);
        if !wraps || !continues {
            return Ok(Joint::Broken);
        }
        Ok(match (last, first) {
            (Edge::Text | Edge::Wide, Edge::Text | Edge::Styled | Edge::Wide) => Joint::Joined,
            (Edge::Styled, Edge::Text | Edge::Styled | Edge::Wide) if self.has_text(row)? => {
                Joint::Joined
            }
            (Edge::WideFollows, Edge::Wide) if self.has_text(row)? => Joint::Joined,
            (Edge::WideFollows, Edge::Wide) => Joint::WideAlone,
            _ => Joint::Broken,
        })
    }

    fn columns(&self) -> Result<usize> {
        Ok(usize::from(terminal_get::<TerminalCols>(
            self.terminal.raw(),
        )?))
    }

    fn with_state(
        &self,
        options: FormatterOptions,
        content: Vec<u8>,
        limit: usize,
    ) -> Outcome<Vec<u8>> {
        let corner = Cell { row: 0, column: 0 };
        let corner = Span {
            from: corner,
            to: corner,
            rectangle: false,
        };
        let around_corner =
            |extra| self.formatted(FormatterOptions { extra, ..options }, Some(corner), limit);
        let cell = around_corner(TerminalExtra::default())?;
        let mut output = around_corner(TerminalExtra {
            palette: options.extra.palette,
            modes: options.extra.modes,
            tabstops: options.extra.tabstops,
            ..TerminalExtra::default()
        })?;
        let all = around_corner(options.extra)?;
        let tail = all
            .get(output.len()..)
            .ok_or_else(|| GhosttyError::AbiMismatch("formatted state is out of order".into()))?;
        output.truncate(output.len().saturating_sub(cell.len()));
        if options.extra.palette {
            output.extend_from_slice(self.changed_colors()?.as_bytes());
        }
        let disturbed = if options.extra.modes {
            if self.mode(GRAPHEME_CLUSTER)? {
                output.extend_from_slice(b"\x1b[?2027h");
            }
            output.extend_from_slice(self.return_to_primary()?.as_bytes());
            self.disturbed_modes()?
        } else {
            Vec::new()
        };
        for mode in &disturbed {
            output.extend_from_slice(mode.during.as_bytes());
        }
        output.extend_from_slice(&content);
        for mode in disturbed.iter().filter(|mode| mode.moves_cursor) {
            output.extend_from_slice(mode.restored.as_bytes());
        }
        output.extend_from_slice(tail);
        if options.extra.screen.cursor {
            output.extend_from_slice(&self.background_under_pending_wrap(options, limit)?);
        }
        for mode in disturbed.iter().filter(|mode| !mode.moves_cursor) {
            output.extend_from_slice(mode.restored.as_bytes());
        }
        Ok(output)
    }

    fn background_under_pending_wrap(
        &self,
        options: FormatterOptions,
        limit: usize,
    ) -> Outcome<Vec<u8>> {
        if !terminal_get::<TerminalCursorPendingWrap>(self.terminal.raw())? {
            return Ok(Vec::new());
        }
        let row = usize::from(terminal_get::<TerminalCursorY>(self.terminal.raw())?);
        let cell = Cell {
            row: self.scrollback_rows()? + row,
            column: usize::from(terminal_get::<TerminalCursorX>(self.terminal.raw())?),
        };
        if edge(&self.cell_ref(cell)?)? != Edge::Background {
            return Ok(Vec::new());
        }
        let under = Span {
            from: cell,
            to: cell,
            rectangle: false,
        };
        let content = FormatterOptions {
            extra: TerminalExtra::default(),
            ..options
        };
        let mut output = b"\x1b7".to_vec();
        output.extend_from_slice(&self.formatted(content, Some(under), limit)?);
        output.extend_from_slice(b"\x1b8");
        Ok(output)
    }

    fn changed_palette(&self) -> Result<String> {
        let current = self.palette(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_PALETTE)?;
        let default =
            self.palette(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_PALETTE_DEFAULT)?;
        Ok((0..)
            .zip(current.into_iter().zip(default))
            .filter(|(_, (color, default))| color != default)
            .map(|(index, (color, _)): (usize, _)| {
                format!(
                    "\x1b]4;{index};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                    color.r, color.g, color.b
                )
            })
            .collect())
    }

    fn changed_colors(&self) -> Result<String> {
        use sys::*;
        let mut sequences = String::new();
        for (command, current, default) in [
            (
                10,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND_DEFAULT,
            ),
            (
                11,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND_DEFAULT,
            ),
            (
                12,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_CURSOR,
                GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_CURSOR_DEFAULT,
            ),
        ] {
            let current = self.color(current)?;
            if let Some(color) = current
                && current != self.color(default)?
            {
                sequences.push_str(&format!(
                    "\x1b]{command};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                    color.r, color.g, color.b
                ));
            }
        }
        Ok(sequences)
    }

    fn return_to_primary(&self) -> Result<String> {
        if self.shows_alternate_screen()? {
            return Ok(String::new());
        }
        let (mut entered, mut left) = (false, None);
        for mode in ALTERNATE_SCREEN_MODES {
            if self.mode(mode)? {
                entered = true;
            } else {
                left = Some(mode);
            }
        }
        Ok(match left {
            Some(mode) if entered => format!("\x1b[?{mode}l\x1b[H"),
            _ => String::new(),
        })
    }

    fn disturbed_modes(&self) -> Result<Vec<Neutral>> {
        let mut disturbed = Vec::new();
        for mode in [INSERT, WRAPAROUND, ORIGIN] {
            if self.mode(mode.packed)? == mode.disturbs_when {
                disturbed.push(mode);
            }
        }
        Ok(disturbed)
    }

    fn page_colors(&self) -> Result<PageColors> {
        Ok(PageColors {
            foreground: self.color(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND)?,
            background: self.color(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND)?,
            palette: self
                .palette(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_PALETTE)?,
        })
    }

    fn palette(&self, which: sys::GhosttyTerminalData) -> Result<[Rgb; PALETTE_LEN]> {
        let mut palette = [sys::GhosttyColorRgb { r: 0, g: 0, b: 0 }; PALETTE_LEN];
        check("terminal_get_palette", unsafe {
            sys::ghostty_terminal_get(
                self.terminal.raw(),
                which,
                (&raw mut palette).cast(),
            )
        })?;
        Ok(palette.map(|color| Rgb {
            r: color.r,
            g: color.g,
            b: color.b,
        }))
    }

    fn color(&self, data: sys::GhosttyTerminalData) -> Result<Option<Rgb>> {
        let mut color = sys::GhosttyColorRgb { r: 0, g: 0, b: 0 };
        let result = unsafe {
            sys::ghostty_terminal_get(self.terminal.raw(), data, (&raw mut color).cast())
        };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("terminal_get_color", result)?;
        Ok(Some(Rgb {
            r: color.r,
            g: color.g,
            b: color.b,
        }))
    }

    fn span(&self, area: &FormatArea) -> Outcome<Span> {
        let columns = terminal_get::<TerminalCols>(self.terminal.raw())?;
        let rows = terminal_get::<TerminalRows>(self.terminal.raw())?;
        let from = area.from.unwrap_or(AreaPosition::Cell {
            space: GridSpace::Screen,
            x: 0,
            y: 0,
        });
        let to = area.to.unwrap_or(AreaPosition::Cell {
            space: GridSpace::Active,
            x: u32::from(columns.saturating_sub(1)),
            y: u32::from(rows.saturating_sub(1)),
        });
        Ok(Span {
            from: self.located(from, columns, rows)?,
            to: self.located(to, columns, rows)?,
            rectangle: area.rectangle,
        })
    }

    fn located(&self, position: AreaPosition, columns: u16, rows: u16) -> Outcome<Cell> {
        let scrollback = self.scrollback_rows()?;
        let AreaPosition::Cell { space, x, y } = position else {
            let x = terminal_get::<TerminalCursorX>(self.terminal.raw())?;
            let y = terminal_get::<TerminalCursorY>(self.terminal.raw())?;
            return Ok(Cell {
                row: scrollback + usize::from(y),
                column: usize::from(x),
            });
        };
        if x >= u32::from(columns) {
            return Err(AreaError::Column { x, columns }.into());
        }
        let (above, count) = match space {
            GridSpace::Active => (scrollback, usize::from(rows)),
            GridSpace::Screen => (0, scrollback + usize::from(rows)),
            GridSpace::History => (0, scrollback),
        };
        let row = y as usize;
        if row >= count {
            return Err(match space {
                GridSpace::History => AreaError::History { y, rows: count },
                GridSpace::Active | GridSpace::Screen => AreaError::Row {
                    y,
                    last: count.saturating_sub(1),
                },
            }
            .into());
        }
        Ok(Cell {
            row: above + row,
            column: x as usize,
        })
    }

    fn cell_ref(&self, cell: Cell) -> Result<sys::GhosttyGridRef> {
        let point = ghostty_point(
            sys::GhosttyPointTag_GHOSTTY_POINT_TAG_SCREEN,
            cell.row,
            cell.column,
        )?;
        let mut reference: sys::GhosttyGridRef = unsafe { std::mem::zeroed() };
        check("terminal_grid_ref", unsafe {
            sys::ghostty_terminal_grid_ref(self.terminal.raw(), point, &mut reference)
        })?;
        Ok(reference)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cell {
    row: usize,
    column: usize,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    from: Cell,
    to: Cell,
    rectangle: bool,
}

impl Span {
    fn ordered(self) -> Self {
        Self {
            from: self.from.min(self.to),
            to: self.from.max(self.to),
            ..self
        }
    }
}

struct LineWriter<'terminal> {
    terminal: &'terminal DisplayTerminal,
    options: FormatterOptions,
    limit: usize,
    output: Vec<u8>,
    from: Cell,
    at_last_column: bool,
}

impl LineWriter<'_> {
    fn keep_in_view(
        &mut self,
        start: usize,
        end: usize,
        continued: usize,
        rows: usize,
    ) -> Outcome<()> {
        let below = rows.saturating_sub(1);
        if below == 0 {
            return Ok(());
        }
        self.reserve(continued.min(below));
        let columns = self.terminal.columns()?;
        let mut row = start;
        let mut stride = below.saturating_sub(usize::from(self.at_last_column)).max(1);
        while row + stride < end {
            let Some((cut, column)) = self.last_cut(row + 1..=row + stride, columns)? else {
                break;
            };
            row = cut;
            stride = below;
            self.write(self.options, Cell { row, column })?;
            self.reserve((end - row).min(below));
            self.output
                .extend_from_slice(format!("\x1b[{}G", column + 2).as_bytes());
            self.from = Cell {
                row,
                column: column + 1,
            };
        }
        Ok(())
    }

    fn last_cut(
        &self,
        rows: std::ops::RangeInclusive<usize>,
        columns: usize,
    ) -> Result<Option<(usize, usize)>> {
        for row in rows.rev() {
            let first = edge(&self.terminal.cell_ref(Cell { row, column: 0 })?)?;
            let column = usize::from(first == Edge::Wide);
            if self.terminal.has_text_in(row, column + 1..columns)? {
                return Ok(Some((row, column)));
            }
        }
        Ok(None)
    }

    fn reserve(&mut self, rows: usize) {
        self.output.extend(b"\r\n".repeat(rows));
        self.output
            .extend_from_slice(format!("\x1b[{rows}A").as_bytes());
    }

    fn end_at_row(&mut self, row: usize) -> Outcome<()> {
        self.write_until(row)?;
        self.output.extend_from_slice(b"\r\n");
        Ok(())
    }

    fn end_beside_filler(&mut self, row: usize) -> Outcome<()> {
        self.write_until(row)?;
        self.at_last_column = true;
        Ok(())
    }

    fn write_until(&mut self, row: usize) -> Outcome<()> {
        let columns = self.terminal.columns()?;
        let beside_filler = usize::from(self.terminal.last_edge(row)? == Edge::WideFollows);
        let to = Cell {
            row,
            column: columns.saturating_sub(1 + beside_filler),
        };
        let options = FormatterOptions {
            trim: self.options.trim && self.terminal.has_text(row)?,
            ..self.options
        };
        self.write(options, to)?;
        self.from = Cell {
            row: row + 1,
            column: 0,
        };
        Ok(())
    }

    fn write_last(&mut self, to: Cell) -> Outcome<()> {
        self.write(self.options, to)
    }

    fn write(&mut self, options: FormatterOptions, to: Cell) -> Outcome<()> {
        let part = Span {
            from: self.from,
            to,
            rectangle: false,
        };
        if std::mem::take(&mut self.at_last_column) {
            let columns = self.terminal.columns()?;
            self.output
                .extend_from_slice(format!("\x1b[{columns}G").as_bytes());
        }
        let room = self.limit.saturating_sub(self.output.len());
        let part = self.terminal.formatted(options, Some(part), room)?;
        self.output.extend_from_slice(&part);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Joint {
    Joined,
    WideAlone,
    Broken,
    LineEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Blank,
    Background,
    Styled,
    Text,
    Wide,
    WideFollows,
}

fn edge(reference: &sys::GhosttyGridRef) -> Result<Edge> {
    let mut cell = 0;
    check("grid_ref_cell", unsafe {
        sys::ghostty_grid_ref_cell(reference, &mut cell)
    })?;
    let wide = raw_cell_wide(cell)?;
    if wide == sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_HEAD {
        return Ok(Edge::WideFollows);
    }
    if wide != sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW {
        return Ok(Edge::Wide);
    }
    let mut content = sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_CODEPOINT;
    check("cell_get_content", unsafe {
        sys::ghostty_cell_get(
            cell,
            sys::GhosttyCellData_GHOSTTY_CELL_DATA_CONTENT_TAG,
            (&raw mut content).cast(),
        )
    })?;
    if content == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE
        || content == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_RGB
    {
        return Ok(Edge::Background);
    }
    let flag = |data| {
        let mut value = false;
        check("cell_get", unsafe {
            sys::ghostty_cell_get(cell, data, (&raw mut value).cast())
        })
        .map(|()| value)
    };
    Ok(if flag(sys::GhosttyCellData_GHOSTTY_CELL_DATA_HAS_TEXT)? {
        Edge::Text
    } else if flag(sys::GhosttyCellData_GHOSTTY_CELL_DATA_HAS_STYLING)? {
        Edge::Styled
    } else {
        Edge::Blank
    })
}

pub(crate) fn starts_a_prompt(reference: &sys::GhosttyGridRef) -> Result<bool> {
    let mut row = 0;
    check("grid_ref_row", unsafe {
        sys::ghostty_grid_ref_row(reference, &mut row)
    })?;
    let mut prompt = sys::GhosttyRowSemanticPrompt_GHOSTTY_ROW_SEMANTIC_NONE;
    check("row_get_semantic_prompt", unsafe {
        sys::ghostty_row_get(
            row,
            sys::GhosttyRowData_GHOSTTY_ROW_DATA_SEMANTIC_PROMPT,
            (&raw mut prompt).cast(),
        )
    })?;
    Ok(prompt == sys::GhosttyRowSemanticPrompt_GHOSTTY_ROW_SEMANTIC_PROMPT)
}

fn row_flag(reference: &sys::GhosttyGridRef, data: sys::GhosttyRowData) -> Result<bool> {
    let mut row = 0;
    check("grid_ref_row", unsafe {
        sys::ghostty_grid_ref_row(reference, &mut row)
    })?;
    let mut flag = false;
    check("row_get", unsafe {
        sys::ghostty_row_get(row, data, (&raw mut flag).cast())
    })?;
    Ok(flag)
}

fn cursor_style(shape: CursorShape, blinking: bool) -> &'static [u8] {
    match (shape, blinking) {
        (CursorShape::Block | CursorShape::HollowBlock, true) => b"\x1b[1 q",
        (CursorShape::Block | CursorShape::HollowBlock, false) => b"\x1b[2 q",
        (CursorShape::Underline, true) => b"\x1b[3 q",
        (CursorShape::Underline, false) => b"\x1b[4 q",
        (CursorShape::Bar, true) => b"\x1b[5 q",
        (CursorShape::Bar, false) => b"\x1b[6 q",
    }
}

pub(crate) fn readable(bytes: Vec<u8>) -> String {
    use std::fmt::Write as _;
    String::from_utf8(bytes).unwrap_or_else(|refused| {
        let mut text = String::with_capacity(refused.as_bytes().len());
        for chunk in refused.as_bytes().utf8_chunks() {
            text.push_str(chunk.valid());
            for byte in chunk.invalid() {
                let _ = write!(text, "%{byte:02X}");
            }
        }
        text
    })
}

#[cfg(test)]
#[path = "screen_format_tests.rs"]
mod tests;
