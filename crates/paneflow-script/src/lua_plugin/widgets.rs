use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Field {
    text: String,
    cursor: usize,
    limit: usize,
}

impl Field {
    pub(super) fn new(text: &str, limit: usize) -> Self {
        let mut field = Self {
            text: String::new(),
            cursor: 0,
            limit,
        };
        field.insert(text);
        field
    }

    fn byte(&self, cursor: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .nth(cursor)
            .map_or(self.text.len(), |(offset, _)| offset)
    }

    pub(super) fn insert(&mut self, text: &str) -> bool {
        let room = self.limit.saturating_sub(self.text.graphemes(true).count());
        let inserted: String = text
            .graphemes(true)
            .filter(|grapheme| !grapheme.chars().any(char::is_control))
            .take(room)
            .collect();
        if inserted.is_empty() {
            return false;
        }
        let at = self.byte(self.cursor);
        self.cursor += inserted.graphemes(true).count();
        self.text.insert_str(at, &inserted);
        true
    }

    fn erase(&mut self, first: usize, last: usize) {
        let start = self.byte(first);
        let end = self.byte(last);
        self.text.replace_range(start..end, "");
        self.cursor = first;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn key(&mut self, key: &str, text: Option<&str>) -> bool {
        let end = self.text.graphemes(true).count();
        let cursor = self.cursor;
        match key {
            "left" => self.cursor = cursor.saturating_sub(1),
            "right" => self.cursor = (cursor + 1).min(end),
            "home" => self.cursor = 0,
            "end" => self.cursor = end,
            "backspace" if cursor > 0 => self.erase(cursor - 1, cursor),
            "delete" if cursor < end => self.erase(cursor, cursor + 1),
            "backspace" | "delete" => {}
            _ => return text.is_some_and(|text| self.insert(text)),
        }
        true
    }
}

fn key_event(event: Value) -> mlua::Result<(String, Option<String>)> {
    match event {
        Value::Table(event) => Ok((event.raw_get("key")?, event.raw_get("text")?)),
        Value::String(key) => Ok((key.to_string_lossy(), None)),
        _ => Err(mlua::Error::runtime("expected a key event")),
    }
}

impl UserData for Field {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("text", |_, field| Ok(field.text.clone()));
        fields.add_field_method_set("text", |_, field, text: String| {
            *field = Self::new(&text, field.limit);
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("insert", |_, field, text: String| Ok(field.insert(&text)));
        methods.add_method_mut("key", |_, field, event: Value| {
            let (key, text) = key_event(event)?;
            Ok(field.key(&key, text.as_deref()))
        });
    }
}

pub(super) struct TextView {
    text: String,
    first: usize,
    wrapped_offset: usize,
    wrap: bool,
    line_numbers: bool,
    size: (u16, u16),
}

impl TextView {
    fn count(&self) -> usize {
        self.text.split('\n').count()
    }

    fn scroll(&mut self, lines: isize) {
        let room = self.room();
        let counts: Vec<_> = self
            .text
            .split('\n')
            .map(|line| wrapped(line, room).len())
            .collect();
        let first = self.first.min(counts.len().saturating_sub(1));
        let current = counts[..first].iter().sum::<usize>()
            + self.wrapped_offset.min(counts[first].saturating_sub(1));
        let last = counts
            .iter()
            .sum::<usize>()
            .saturating_sub(usize::from(self.size.1.max(1)));
        let mut target = current.saturating_add_signed(lines).min(last);
        for (index, count) in counts.into_iter().enumerate() {
            if target < count {
                self.first = index;
                self.wrapped_offset = target;
                break;
            }
            target -= count;
        }
    }

    pub fn render(&mut self, width: u16, height: u16) -> Vec<String> {
        if self.size != (width, height) {
            self.size = (width, height);
            self.scroll(0);
        }
        self.visible().0
    }

    fn room(&self) -> usize {
        let prefix = if self.line_numbers {
            self.count().to_string().len() + 1
        } else {
            0
        };
        if self.wrap {
            usize::from(self.size.0).saturating_sub(prefix)
        } else {
            0
        }
    }

    fn visible(&self) -> (Vec<String>, usize) {
        let mut shown = Vec::new();
        let mut last = self.first + 1;
        let height = usize::from(self.size.1.max(1));
        let room = self.room();
        let digits = self.count().to_string().len();
        for (index, line) in self.text.split('\n').enumerate().skip(self.first) {
            last = index + 1;
            let prefix = if self.line_numbers {
                format!("{:>digits$} ", index + 1)
            } else {
                String::new()
            };
            let skip = if index == self.first {
                self.wrapped_offset
            } else {
                0
            };
            for (row, body) in wrapped(line, room).into_iter().enumerate().skip(skip) {
                let decoration = if row == 0 {
                    prefix.clone()
                } else {
                    " ".repeat(prefix.len())
                };
                shown.push(decoration + body);
                if shown.len() == height {
                    return (shown, last);
                }
            }
        }
        (shown, last)
    }
}

pub(super) fn wrapped(line: &str, room: usize) -> Vec<&str> {
    if room == 0 {
        return vec![line];
    }
    let mut rows = Vec::new();
    let mut start = 0;
    let mut occupied = 0;
    for (offset, cluster) in line.grapheme_indices(true) {
        let width = cluster.width();
        if occupied > 0 && occupied + width > room {
            rows.push(&line[start..offset]);
            start = offset;
            occupied = 0;
        }
        occupied += width;
    }
    rows.push(&line[start..]);
    rows
}

impl UserData for TextView {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("text", |_, view| Ok(view.text.clone()));
        fields.add_field_method_set("text", |_, view, text: String| {
            view.text = text;
            view.wrapped_offset = 0;
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("wrap", |_, view| Ok(view.wrap));
        fields.add_field_method_set("wrap", |_, view, wrap: bool| {
            view.wrap = wrap;
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("line_numbers", |_, view| Ok(view.line_numbers));
        fields.add_field_method_set("line_numbers", |_, view, line_numbers: bool| {
            view.line_numbers = line_numbers;
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("first", |_, view| Ok(view.first + 1));
        fields.add_field_method_set("first", |_, view, first: usize| {
            view.first = first.saturating_sub(1);
            view.wrapped_offset = 0;
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("line_count", |_, view| Ok(view.count()));
        fields.add_field_method_get("last", |_, view| Ok(view.visible().1));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("scroll", |_, view, lines: isize| {
            view.scroll(lines);
            Ok(view.first + 1)
        });
        methods.add_method_mut("key", |_, view, event: Value| {
            let (key, _) = key_event(event)?;
            let page = isize::try_from(view.size.1.max(1)).unwrap_or(isize::MAX);
            match key.as_str() {
                "up" => view.scroll(-1),
                "down" => view.scroll(1),
                "page_up" | "pageup" => view.scroll(-page),
                "page_down" | "pagedown" => view.scroll(page),
                "home" => view.scroll(isize::MIN),
                "end" => view.scroll(isize::MAX),
                _ => return Ok(false),
            }
            Ok(true)
        });
    }
}

pub(super) fn install(lua: &Lua, tui: &Table) -> mlua::Result<()> {
    tui.set(
        "field",
        lua.create_function(|_, spec: Option<Table>| {
            let text = spec
                .as_ref()
                .map(|spec| spec.raw_get::<Option<String>>("text"))
                .transpose()?
                .flatten()
                .unwrap_or_default();
            let limit = spec
                .as_ref()
                .map(|spec| spec.raw_get::<Option<usize>>("limit"))
                .transpose()?
                .flatten()
                .unwrap_or(usize::MAX);
            Ok(Field::new(&text, limit))
        })?,
    )?;
    tui.set(
        "text_view",
        lua.create_function(|_, spec: Table| {
            Ok(TextView {
                text: spec.raw_get::<Option<String>>("text")?.unwrap_or_default(),
                first: 0,
                wrapped_offset: 0,
                wrap: spec.raw_get::<Option<bool>>("wrap")?.unwrap_or(false),
                line_numbers: spec
                    .raw_get::<Option<bool>>("line_numbers")?
                    .unwrap_or(false),
                size: (0, 0),
            })
        })?,
    )?;
    Ok(())
}
