use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Field {
    text: String,
    cursor: usize,
    limit: usize,
}

impl Field {
    fn new(text: &str, limit: usize) -> Self {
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

    fn insert(&mut self, text: &str) -> bool {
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
            let end = field.text.graphemes(true).count();
            let cursor = field.cursor;
            match key.as_str() {
                "left" => field.cursor = cursor.saturating_sub(1),
                "right" => field.cursor = (cursor + 1).min(end),
                "home" => field.cursor = 0,
                "end" => field.cursor = end,
                "backspace" if cursor > 0 => field.erase(cursor - 1, cursor),
                "delete" if cursor < end => field.erase(cursor, cursor + 1),
                "backspace" | "delete" => {}
                _ => return Ok(text.as_deref().is_some_and(|text| field.insert(text))),
            }
            Ok(true)
        });
    }
}

pub(super) struct TextView {
    text: String,
    first: usize,
    wrap: bool,
    line_numbers: bool,
    visible_rows: usize,
}

impl TextView {
    fn count(&self) -> usize {
        self.text.split('\n').count()
    }

    fn scroll(&mut self, lines: isize) {
        self.first = self
            .first
            .saturating_add_signed(lines)
            .min(self.count().saturating_sub(1));
    }

    pub fn render(&mut self, width: u16, height: u16) -> Vec<String> {
        self.visible_rows = height as usize;
        let mut shown = Vec::new();
        if height == 0 {
            return shown;
        }
        let digits = self.count().to_string().len();
        for (index, line) in self.text.split('\n').enumerate().skip(self.first) {
            let prefix = if self.line_numbers {
                format!("{:>digits$} ", index + 1)
            } else {
                String::new()
            };
            let room = usize::from(width).saturating_sub(prefix.len());
            if self.wrap && room > 0 {
                let mut row = prefix.clone();
                let mut written = 0;
                for grapheme in line.graphemes(true) {
                    if written > 0 && written + grapheme.width() > room {
                        shown.push(row);
                        if shown.len() == self.visible_rows {
                            return shown;
                        }
                        row = " ".repeat(prefix.len());
                        written = 0;
                    }
                    written += grapheme.width();
                    row.push_str(grapheme);
                }
                shown.push(row);
            } else {
                shown.push(prefix + line);
            }
            if shown.len() == self.visible_rows {
                break;
            }
        }
        shown
    }
}

impl UserData for TextView {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("text", |_, view| Ok(view.text.clone()));
        fields.add_field_method_set("text", |_, view, text: String| {
            view.text = text;
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("wrap", |_, view| Ok(view.wrap));
        fields.add_field_method_set("wrap", |_, view, wrap: bool| {
            view.wrap = wrap;
            Ok(())
        });
        fields.add_field_method_get("line_numbers", |_, view| Ok(view.line_numbers));
        fields.add_field_method_set("line_numbers", |_, view, line_numbers: bool| {
            view.line_numbers = line_numbers;
            Ok(())
        });
        fields.add_field_method_get("first", |_, view| Ok(view.first + 1));
        fields.add_field_method_set("first", |_, view, first: usize| {
            view.first = first.saturating_sub(1);
            view.scroll(0);
            Ok(())
        });
        fields.add_field_method_get("line_count", |_, view| Ok(view.count()));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("scroll", |_, view, lines: isize| {
            view.scroll(lines);
            Ok(view.first + 1)
        });
        methods.add_method_mut("key", |_, view, event: Value| {
            let (key, _) = key_event(event)?;
            let page = view.visible_rows.max(1) as isize;
            match key.as_str() {
                "up" => view.scroll(-1),
                "down" => view.scroll(1),
                "page_up" | "pageup" => view.scroll(-page),
                "page_down" | "pagedown" => view.scroll(page),
                "home" => view.first = 0,
                "end" => view.first = view.count().saturating_sub(1),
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
                wrap: spec.raw_get::<Option<bool>>("wrap")?.unwrap_or(false),
                line_numbers: spec
                    .raw_get::<Option<bool>>("line_numbers")?
                    .unwrap_or(false),
                visible_rows: 0,
            })
        })?,
    )?;
    Ok(())
}
