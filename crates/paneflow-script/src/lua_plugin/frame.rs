use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use paneflow_plugin::protocol::TerminalSize;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) const ENTER: &[u8] = b"\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h";
pub(super) const LEAVE: &[u8] = b"\x1b[?2004l\x1b[?1004l\x1b[?1006l\x1b[?1000l\x1b[?25h\x1b[0m";

#[derive(Clone, Default, PartialEq, Eq)]
struct Style {
    foreground: Option<[u8; 3]>,
    background: Option<[u8; 3]>,
    modes: [Option<bool>; 5],
    underline: Option<u8>,
    link: Option<String>,
}

fn color(value: Value, dark: bool) -> mlua::Result<Option<[u8; 3]>> {
    let value = match value {
        Value::Table(pair) => pair.raw_get(if dark { "dark" } else { "light" })?,
        value => value,
    };
    match value {
        Value::Nil => Ok(None),
        Value::String(value) => {
            let value = value.to_str()?;
            let digits = value
                .strip_prefix('#')
                .filter(|text| text.len() == 6)
                .ok_or_else(|| mlua::Error::runtime("a color must be a #RRGGBB value"))?;
            let rgb = u32::from_str_radix(digits, 16).map_err(mlua::Error::external)?;
            Ok(Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]))
        }
        _ => Err(mlua::Error::runtime(
            "a color must be a string or a light/dark pair",
        )),
    }
}

impl Style {
    fn read(value: Value, dark: bool) -> mlua::Result<Self> {
        match value {
            Value::Nil => Ok(Self::default()),
            Value::Table(table) => Self::table(&table, dark),
            Value::UserData(data) => Ok(data.borrow::<Self>()?.clone()),
            _ => Err(mlua::Error::runtime("expected a style")),
        }
    }

    fn table(table: &Table, dark: bool) -> mlua::Result<Self> {
        let mut modes = [None; 5];
        for (index, key) in ["bold", "dim", "italic", "reverse", "strikethrough"]
            .iter()
            .enumerate()
        {
            modes[index] = table.raw_get(*key)?;
        }
        let underline = match table.raw_get::<Value>("underline")? {
            Value::Nil => None,
            Value::Boolean(enabled) => Some(u8::from(enabled)),
            Value::String(name) => Some(match name.to_str()?.as_ref() {
                "none" => 0,
                "single" => 1,
                "double" => 2,
                "curly" => 3,
                "dotted" => 4,
                "dashed" => 5,
                _ => return Err(mlua::Error::runtime("unknown underline style")),
            }),
            _ => return Err(mlua::Error::runtime("expected an underline style")),
        };
        let link = table
            .raw_get::<Option<String>>("link")?
            .filter(|url| !url.chars().any(char::is_control));
        Ok(Self {
            foreground: color(table.raw_get("fg")?, dark)?,
            background: color(table.raw_get("bg")?, dark)?,
            modes,
            underline,
            link,
        })
    }

    fn over(&self, base: &Self) -> Self {
        Self {
            foreground: self.foreground.or(base.foreground),
            background: self.background.or(base.background),
            modes: std::array::from_fn(|index| self.modes[index].or(base.modes[index])),
            underline: self.underline.or(base.underline),
            link: self.link.clone().or_else(|| base.link.clone()),
        }
    }

    fn write(&self, output: &mut String) {
        output.push_str("\x1b[0m");
        output.push_str("\x1b]8;;\x1b\\");
        for (mode, number) in self.modes.iter().zip([1, 2, 3, 7, 9]) {
            if *mode == Some(true) {
                let _ = write!(output, "\x1b[{number}m");
            }
        }
        if let Some(underline) = self.underline.filter(|style| *style != 0) {
            let _ = write!(output, "\x1b[4:{underline}m");
        }
        if let Some(link) = &self.link {
            let _ = write!(output, "\x1b]8;;{link}\x1b\\");
        }
        for (color, mode) in [(self.foreground, 38), (self.background, 48)] {
            if let Some([r, g, b]) = color {
                let _ = write!(output, "\x1b[{mode};2;{r};{g};{b}m");
            }
        }
    }
}

impl UserData for Style {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("over", |_, style, base: AnyUserData| {
            let base = base.borrow::<Self>()?;
            Ok(style.over(&base))
        });
    }
}

#[derive(Clone)]
pub(super) struct Frame {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    dark: bool,
    cells: Rc<RefCell<BTreeMap<(u16, u16), Cell>>>,
}

#[derive(Clone)]
struct Cell {
    text: String,
    width: u16,
    style: Style,
}

impl Frame {
    pub fn new(size: TerminalSize, dark: bool) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.columns,
            height: size.rows,
            dark,
            cells: Rc::default(),
        }
    }

    pub fn finish(self) -> Vec<u8> {
        let cells = std::mem::take(&mut *self.cells.borrow_mut());
        let mut out = String::from("\x1b[?2026h\x1b[0m\x1b[2J\x1b[H");
        let mut expected = (0, 0);
        let mut style = Style::default();
        for ((y, x), cell) in cells {
            if expected != (y, x) {
                let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
            }
            if style != cell.style {
                cell.style.write(&mut out);
                style = cell.style;
            }
            out.push_str(&cell.text);
            expected = (y, x.saturating_add(cell.width));
        }
        out.push_str("\x1b]8;;\x1b\\\x1b[0m\x1b[?2026l");
        out.into_bytes()
    }

    fn print(&self, x: u16, y: u16, text: &str, style: &Style) -> u16 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        let mut cells = self.cells.borrow_mut();
        let row = self.y + y;
        let mut columns = 0u16;
        let max = self.width - x;
        for grapheme in text
            .graphemes(true)
            .filter(|text| !text.chars().any(char::is_control))
        {
            let width = grapheme.width() as u16;
            if width == 0 {
                continue;
            }
            if columns.saturating_add(width) > max {
                break;
            }
            let col = self.x + x + columns;
            if let Some((&previous, cell)) = cells.range((row, 0)..(row, col)).next_back()
                && previous.1.saturating_add(cell.width) > col
            {
                cells.remove(&previous);
            }
            for covered in col..col + width {
                cells.remove(&(row, covered));
            }
            cells.insert(
                (row, col),
                Cell {
                    text: grapheme.into(),
                    width,
                    style: style.clone(),
                },
            );
            columns += width;
        }
        columns
    }

    fn area(&self, x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
            dark: self.dark,
            cells: Rc::clone(&self.cells),
        }
    }
}

impl UserData for Frame {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("width", |_, frame| Ok(frame.width));
        fields.add_field_method_get("height", |_, frame| Ok(frame.height));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "print",
            |_, frame, (x, y, text, style): (u16, u16, String, Value)| {
                let x = coordinate(x)?;
                let y = coordinate(y)?;
                Ok(frame.print(x, y, &text, &Style::read(style, frame.dark)?))
            },
        );
        methods.add_method(
            "print_right",
            |_, frame, (y, text, style): (u16, String, Value)| {
                let width = u16::try_from(text.width()).unwrap_or(u16::MAX);
                frame.print(
                    frame.width.saturating_sub(width),
                    coordinate(y)?,
                    &text,
                    &Style::read(style, frame.dark)?,
                );
                Ok(())
            },
        );
        methods.add_method("fill", |_, frame, (text, style): (String, Value)| {
            let ch = text
                .chars()
                .next()
                .filter(|ch| ch.width() == Some(1) && !ch.is_control())
                .unwrap_or(' ');
            let line: String = std::iter::repeat_n(ch, frame.width as usize).collect();
            let style = Style::read(style, frame.dark)?;
            for row in 0..frame.height {
                frame.print(0, row, &line, &style);
            }
            Ok(())
        });
        methods.add_method("apply", |_, frame, style: Value| {
            let style = Style::read(style, frame.dark)?;
            let mut cells = frame.cells.borrow_mut();
            for row in frame.y..frame.y + frame.height {
                let mut column = frame.x;
                while column < frame.x + frame.width {
                    if let Some((&(previous_row, previous_column), previous)) =
                        cells.range((row, 0)..(row, column)).next_back()
                        && previous_row == row
                        && previous_column + previous.width > column
                    {
                        column = previous_column + previous.width;
                        continue;
                    }
                    let cell = cells.entry((row, column)).or_insert_with(|| Cell {
                        text: " ".into(),
                        width: 1,
                        style: Style::default(),
                    });
                    cell.style = style.over(&cell.style);
                    column += cell.width;
                }
            }
            Ok(())
        });
        methods.add_method("cut_top", |_, frame, size: u16| {
            let size = size.min(frame.height);
            Ok((
                frame.area(frame.x, frame.y, frame.width, size),
                frame.area(frame.x, frame.y + size, frame.width, frame.height - size),
            ))
        });
        methods.add_method("cut_bottom", |_, frame, size: u16| {
            let size = size.min(frame.height);
            let rest = frame.height - size;
            Ok((
                frame.area(frame.x, frame.y + rest, frame.width, size),
                frame.area(frame.x, frame.y, frame.width, rest),
            ))
        });
        methods.add_method("cut_left", |_, frame, size: u16| {
            let size = size.min(frame.width);
            Ok((
                frame.area(frame.x, frame.y, size, frame.height),
                frame.area(frame.x + size, frame.y, frame.width - size, frame.height),
            ))
        });
        methods.add_method("cut_right", |_, frame, size: u16| {
            let size = size.min(frame.width);
            let rest = frame.width - size;
            Ok((
                frame.area(frame.x + rest, frame.y, size, frame.height),
                frame.area(frame.x, frame.y, rest, frame.height),
            ))
        });
        methods.add_method("list", |_, frame, spec: Table| {
            let items: Table = spec.raw_get("items")?;
            let selected: Option<usize> = spec.raw_get("selected")?;
            let last: Option<usize> = spec.raw_get("last")?;
            let top = last.map_or(1, |last| {
                last.saturating_sub(frame.height as usize)
                    .saturating_add(1)
                    .max(1)
            });
            let selected_style = Style::read(spec.raw_get("selected_style")?, frame.dark)?;
            let plain = Style::default();
            for row in 0..frame.height {
                let index = top + row as usize;
                let item: Value = items.raw_get(index)?;
                let Value::String(item) = item else { continue };
                frame.print(
                    0,
                    row,
                    &item.to_string_lossy(),
                    if selected == Some(index) {
                        &selected_style
                    } else {
                        &plain
                    },
                );
            }
            Ok(List {
                top,
                height: frame.height,
                count: items.raw_len(),
                selected: selected.unwrap_or(1),
            })
        });
        methods.add_method("row", |_, frame, (y, values): (u16, Table)| {
            let mut x = 0;
            for value in values.sequence_values::<String>() {
                let value = value?;
                frame.print(x, coordinate(y)?, &value, &Style::default());
                x = x.saturating_add(u16::try_from(value.width() + 1).unwrap_or(u16::MAX));
            }
            Ok(())
        });
        methods.add_method("field", |_, frame, field: AnyUserData| {
            let field = field.borrow::<super::widgets::Field>()?;
            frame.print(0, 0, field.text(), &Style::default());
            Ok(())
        });
        methods.add_method("text_view", |_, frame, view: AnyUserData| {
            let mut view = view.borrow_mut::<super::widgets::TextView>()?;
            for (row, line) in view.render(frame.width, frame.height).iter().enumerate() {
                frame.print(0, row as u16, line, &Style::default());
            }
            Ok(())
        });
        methods.add_method("hints", |_, frame, specs: Table| {
            let mut hints = specs
                .sequence_values::<Table>()
                .enumerate()
                .map(|(index, spec)| {
                    let spec = spec?;
                    Ok((
                        index + 1,
                        spec.raw_get::<String>("label")?,
                        spec.raw_get::<Option<i64>>("priority")?.unwrap_or_default(),
                    ))
                })
                .collect::<mlua::Result<Vec<_>>>()?;
            let mut space = usize::from(frame.width);
            hints.sort_by_key(|(index, _, priority)| (std::cmp::Reverse(*priority), *index));
            hints.retain(|(_, label, _)| {
                let width = label.width().saturating_add(1);
                if width > space + 1 {
                    return false;
                }
                space = space.saturating_sub(width);
                true
            });
            hints.sort_by_key(|(index, _, _)| *index);
            let mut x = 0u16;
            let mut locations = Vec::new();
            for (index, label, _) in hints {
                let width = frame.print(x, 0, &label, &Style::default());
                if width > 0 {
                    locations.push((x..x + width, index));
                }
                x = x.saturating_add(width + 1);
            }
            Ok(Hints(locations))
        });
    }
}

fn coordinate(one_based: u16) -> mlua::Result<u16> {
    one_based
        .checked_sub(1)
        .ok_or_else(|| mlua::Error::runtime("frame coordinates start at 1"))
}

struct List {
    top: usize,
    height: u16,
    count: usize,
    selected: usize,
}

struct Hints(Vec<(std::ops::Range<u16>, usize)>);

impl UserData for Hints {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("at", |_, hints, (x, y): (u16, Option<u16>)| {
            let x = coordinate(x)?;
            Ok(hints
                .0
                .iter()
                .find(|(range, _)| y.unwrap_or(1) == 1 && range.contains(&x))
                .map(|(_, index)| *index))
        });
    }
}

impl UserData for List {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("top", |_, list| Ok(list.top));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("at", |_, list, y: u16| {
            let row = coordinate(y)?;
            let index = list.top + row as usize;
            Ok((row < list.height && index <= list.count).then_some(index))
        });
        methods.add_method_mut("move", |_, list, difference: isize| {
            list.selected = list
                .selected
                .saturating_add_signed(difference)
                .clamp(1, list.count.max(1));
            Ok(list.selected)
        });
        methods.add_method_mut("scroll", |_, list, difference: isize| {
            list.top = list
                .top
                .saturating_add_signed(difference)
                .clamp(1, list.count.max(1));
            Ok(list.top)
        });
    }
}

pub(super) fn install(lua: &Lua, tui: &Table, dark: Rc<std::cell::Cell<bool>>) -> mlua::Result<()> {
    tui.set(
        "style",
        lua.create_function(move |_, spec: Table| Style::table(&spec, dark.get()))?,
    )?;
    super::widgets::install(lua, tui)?;
    Ok(())
}
