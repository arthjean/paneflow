use std::io::Write as _;

use paneflow_terminal_ghostty::{Grapheme, first_grapheme};
use ratatui_core::buffer::{Buffer, Cell, CellWidth as _};
use ratatui_core::style::{Color, Modifier};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pen {
    fg: Color,
    bg: Color,
    underline: Color,
    modifier: Modifier,
}

impl Pen {
    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            underline: cell.underline_color,
            modifier: cell.modifier,
        }
    }

    fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b[0");
        for (modifier, code) in [
            (Modifier::BOLD, 1),
            (Modifier::DIM, 2),
            (Modifier::ITALIC, 3),
            (Modifier::UNDERLINED, 4),
            (Modifier::SLOW_BLINK, 5),
            (Modifier::RAPID_BLINK, 6),
            (Modifier::REVERSED, 7),
            (Modifier::HIDDEN, 8),
            (Modifier::CROSSED_OUT, 9),
        ] {
            if self.modifier.contains(modifier) {
                let _ = write!(out, ";{code}");
            }
        }
        write_color(out, 38, self.fg);
        write_color(out, 48, self.bg);
        write_color(out, 58, self.underline);
        out.push(b'm');
    }
}

fn write_color(out: &mut Vec<u8>, base: u8, color: Color) {
    let index = match color {
        Color::Reset => return,
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::Gray => 7,
        Color::DarkGray => 8,
        Color::LightRed => 9,
        Color::LightGreen => 10,
        Color::LightYellow => 11,
        Color::LightBlue => 12,
        Color::LightMagenta => 13,
        Color::LightCyan => 14,
        Color::White => 15,
        Color::Indexed(index) => index,
        Color::Rgb(r, g, b) => {
            let _ = write!(out, ";{base}:2::{r}:{g}:{b}");
            return;
        }
    };
    let _ = write!(out, ";{base}:5:{index}");
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Placed {
    column: usize,
    width: usize,
    text: String,
    pen: Pen,
}

impl Placed {
    fn is_ascii(&self) -> bool {
        matches!(self.text.as_bytes(), [0x20..=0x7e])
    }
}

struct Cluster {
    text: String,
    room: usize,
    pen: Pen,
}

fn printable(symbol: &str) -> String {
    symbol.chars().filter(|shown| !shown.is_control()).collect()
}

fn never_joins(shown: char) -> bool {
    shown <= '\u{ff}'
}

fn drawn_grapheme(text: &str) -> Grapheme {
    let whole = first_grapheme(text);
    let apart = text
        .char_indices()
        .skip(1)
        .find(|(at, shown)| *at < whole.bytes && never_joins(*shown));
    match apart {
        Some((at, _)) => first_grapheme(&text[..at]),
        None => whole,
    }
}

fn joined_to(before: &str, after: &str) -> usize {
    if after.starts_with(never_joins) {
        return 0;
    }
    drawn_grapheme(&format!("{before}{after}"))
        .bytes
        .saturating_sub(before.len())
}

fn invisible_head(text: &str) -> usize {
    let head = text.chars().next().map_or(0, char::len_utf8);
    if first_grapheme(&text[..head]).width == 0 {
        head
    } else {
        0
    }
}

fn holds_its_column(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|shown| ('\u{2500}'..='\u{25ff}').contains(&shown))
}

fn clusters_of(buffer: &Buffer, row: u16) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut column = 0;
    while column < buffer.area.width {
        let cell = &buffer[(buffer.area.x + column, row)];
        let mut rest = printable(cell.symbol());
        let room = if rest.is_empty() {
            1
        } else {
            rest.as_str().cell_width().max(1)
        };
        let room = room.min(buffer.area.width - column);
        column += room;
        let mut room = usize::from(room);
        if rest.is_empty() {
            rest.push(' ');
        }
        while !rest.is_empty() {
            if let Some(last) = clusters.last_mut() {
                let joined = joined_to(&last.text, &rest);
                if joined > 0 {
                    last.text.extend(rest.drain(..joined));
                    last.room += std::mem::take(&mut room);
                    continue;
                }
            }
            let invisible = invisible_head(&rest);
            rest.drain(..invisible);
            if invisible > 0 && !(rest.is_empty() && room > 0) {
                continue;
            }
            if rest.is_empty() {
                rest.push(' ');
            }
            let first = drawn_grapheme(&rest).bytes.clamp(1, rest.len());
            let text = rest.drain(..first).collect();
            clusters.push(Cluster {
                text,
                room: std::mem::take(&mut room),
                pen: Pen::of(cell),
            });
        }
    }
    clusters
}

struct Layout {
    placed: Vec<Placed>,
    column: usize,
    width: usize,
}

impl Layout {
    fn put(&mut self, text: String, width: usize, pen: Pen) {
        if let Some(last) = self.placed.last()
            && joined_to(&last.text, &text) > 0
        {
            self.blank(1, last.pen);
        }
        if self.column + width > self.width {
            self.blank(self.width - self.column, pen);
            return;
        }
        self.placed.push(Placed {
            column: self.column,
            width,
            text,
            pen,
        });
        self.column += width;
    }

    fn blank(&mut self, count: usize, pen: Pen) {
        for _ in 0..count.min(self.width - self.column) {
            self.placed.push(Placed {
                column: self.column,
                width: 1,
                text: " ".into(),
                pen,
            });
            self.column += 1;
        }
    }

    fn cut_back_to(&mut self, column: usize) {
        let mut pen = None;
        while self.column > column {
            let Some(cut) = self.placed.pop() else {
                break;
            };
            self.column = cut.column;
            pen = Some(cut.pen);
        }
        if let Some(pen) = pen {
            self.blank(column - self.column, pen);
        }
    }
}

fn lay_out(buffer: &Buffer, row: u16) -> Vec<Placed> {
    let mut layout = Layout {
        placed: Vec::new(),
        column: 0,
        width: usize::from(buffer.area.width),
    };
    let mut asked = 0;
    for Cluster { text, room, pen } in clusters_of(buffer, row) {
        let late = layout.column.saturating_sub(asked);
        if holds_its_column(&text) {
            layout.cut_back_to(asked);
        } else if text == " " && late > 0 {
            asked += room;
            layout.blank(asked.saturating_sub(layout.column), pen);
            continue;
        }
        asked += room;
        match usize::from(drawn_grapheme(&text).width) {
            0 => {}
            width => layout.put(text, width, pen),
        }
        layout.blank(asked.saturating_sub(layout.column), pen);
    }
    layout.placed
}

#[derive(Default)]
pub(super) struct Painter {
    shown: Vec<Vec<Placed>>,
    pen: Option<Pen>,
}

impl Painter {
    pub(super) fn clear(&mut self, out: &mut Vec<u8>) {
        self.shown.clear();
        self.pen = None;
        out.extend_from_slice(b"\x1b[0m\x1b[2J");
    }

    pub(super) fn paint(&mut self, buffer: &Buffer, out: &mut Vec<u8>) {
        self.shown
            .resize_with(usize::from(buffer.area.height), Vec::new);
        for (line, row) in (buffer.area.y..buffer.area.bottom()).enumerate() {
            let wanted = lay_out(buffer, row);
            let shown = std::mem::replace(&mut self.shown[line], wanted);
            self.paint_row(line, &shown, out);
        }
    }

    fn paint_row(&mut self, line: usize, shown: &[Placed], out: &mut Vec<u8>) {
        let mut before = shown.iter().peekable();
        let mut cursor = None;
        for placed in &self.shown[line] {
            while before.next_if(|held| held.column < placed.column).is_some() {}
            if before.peek() == Some(&placed) {
                continue;
            }
            if cursor != Some(placed.column) {
                let _ = write!(out, "\x1b[{};{}H", line + 1, placed.column + 1);
            }
            if self.pen != Some(placed.pen) {
                placed.pen.write(out);
                self.pen = Some(placed.pen);
            }
            out.extend_from_slice(placed.text.as_bytes());
            cursor = placed.is_ascii().then_some(placed.column + 1);
        }
    }
}
