use std::collections::BTreeMap;

use mlua::{Function, Table, UserData, UserDataFields, UserDataMethods, Value};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{Frame, Style};

#[derive(Clone)]
struct Row {
    item: Value,
    version: Value,
    cells: Vec<String>,
}

struct Column {
    title: String,
    width: Option<u16>,
    min: u16,
    max: u16,
    right: bool,
}

impl Column {
    fn read(value: Value) -> mlua::Result<Self> {
        let mut rule = Self {
            title: String::new(),
            width: None,
            min: 0,
            max: u16::MAX,
            right: false,
        };
        let width = match value {
            Value::Table(column) => {
                rule.title = column
                    .raw_get::<Option<String>>("title")?
                    .unwrap_or_default();
                rule.min = column.raw_get::<Option<u16>>("min_width")?.unwrap_or(0);
                rule.max = column
                    .raw_get::<Option<u16>>("max_width")?
                    .unwrap_or(u16::MAX);
                if rule.min > rule.max {
                    return Err(mlua::Error::runtime("min_width must not exceed max_width"));
                }
                rule.right = match column.raw_get::<Option<String>>("align")?.as_deref() {
                    None | Some("left") => false,
                    Some("right") => true,
                    _ => {
                        return Err(mlua::Error::runtime(
                            "column alignment must be left or right",
                        ));
                    }
                };
                column.raw_get("width")?
            }
            width => width,
        };
        rule.width = match width {
            Value::Nil => None,
            Value::String(width) if width.as_bytes() == b"auto" => None,
            Value::Integer(width) => Some(u16::try_from(width).map_err(mlua::Error::external)?),
            _ => {
                return Err(mlua::Error::runtime(
                    "column width must be an integer or auto",
                ));
            }
        };
        Ok(rule)
    }

    fn measured(&self, rows: &BTreeMap<usize, Row>, index: usize) -> u16 {
        let width = self.width.unwrap_or_else(|| {
            let widest = rows
                .values()
                .filter_map(|row| row.cells.get(index))
                .map(|cell| cell.width())
                .fold(self.title.width(), usize::max);
            u16::try_from(widest).unwrap_or(u16::MAX)
        });
        width.clamp(self.min, self.max)
    }
}

pub(super) struct List {
    top: usize,
    height: u16,
    header: u16,
    count: usize,
    selected: Option<usize>,
    rows: BTreeMap<usize, Row>,
    renderer: Option<Function>,
}

impl List {
    pub(super) fn draw(frame: &Frame, spec: &Table) -> mlua::Result<Self> {
        let items: Table = spec.raw_get("items")?;
        let count = items.raw_len();
        let columns = spec
            .raw_get::<Option<Table>>("columns")?
            .map(|columns| {
                columns
                    .sequence_values::<Value>()
                    .map(|entry| Column::read(entry?))
                    .collect::<mlua::Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let header =
            u16::from(columns.iter().any(|column| !column.title.is_empty()) && frame.height != 0);
        let height = frame.height.saturating_sub(header);
        let last = spec.raw_get::<Value>("last")?;
        let previous = match &last {
            Value::UserData(last) => Some(last.borrow::<Self>()?),
            Value::Nil | Value::Integer(_) => None,
            _ => {
                return Err(mlua::Error::runtime(
                    "last must be an earlier frame:list result",
                ));
            }
        };
        let mut top = match last {
            Value::Integer(index) => usize::try_from(index)
                .unwrap_or(0)
                .saturating_sub(height as usize)
                .saturating_add(1)
                .max(1),
            _ => previous.as_ref().map_or(1, |last| last.top),
        };
        top = top.clamp(1, count.max(1));
        let selected = spec
            .raw_get::<Option<usize>>("selected")?
            .or_else(|| previous.as_ref().and_then(|list| list.selected))
            .filter(|&index| (1..=count).contains(&index));
        let selected_style = Style::read(spec.raw_get("selected_style")?, frame.dark)?;
        let custom_row: Option<Function> = spec.raw_get("row")?;
        let row_version: Option<Function> = spec.raw_get("row_version")?;
        let cached = previous.as_ref().filter(|last| {
            last.renderer.as_ref().map(Function::to_pointer)
                == custom_row.as_ref().map(Function::to_pointer)
        });
        let mut rows = BTreeMap::new();
        for index in (top..=count).take(usize::from(height)) {
            let item: Value = items.raw_get(index)?;
            let version = row_version
                .as_ref()
                .map(|version| version.call::<Value>((item.clone(), index)))
                .transpose()?
                .unwrap_or(Value::Nil);
            if version != Value::Nil
                && let Some(row) = cached.and_then(|list| list.rows.get(&index))
                && row.item == item
                && row.version == version
            {
                rows.insert(index, row.clone());
                continue;
            }
            let row = match &custom_row {
                Some(render) => render.call::<Value>((item.clone(), index))?,
                None => item.clone(),
            };
            let cells = match row {
                Value::String(text) => vec![text.to_string_lossy()],
                Value::Table(cells) => cells
                    .sequence_values::<String>()
                    .collect::<mlua::Result<Vec<_>>>()?,
                _ => Vec::new(),
            };
            if cells.len() > columns.len().max(1) {
                return Err(mlua::Error::runtime(
                    "a list row has more cells than declared columns",
                ));
            }
            rows.insert(
                index,
                Row {
                    item,
                    version,
                    cells,
                },
            );
        }
        let widths = columns
            .iter()
            .enumerate()
            .map(|(index, column)| column.measured(&rows, index))
            .collect::<Vec<_>>();
        let plain = Style::default();
        if header != 0 {
            draw_cells(
                frame,
                0,
                columns.iter().map(|column| column.title.as_str()),
                &columns,
                &widths,
                &plain,
            );
        }
        for (&index, row) in &rows {
            let y = u16::try_from(index - top).map_err(mlua::Error::external)? + header;
            let style = if selected == Some(index) {
                &selected_style
            } else {
                &plain
            };
            draw_cells(
                frame,
                y,
                row.cells.iter().map(String::as_str),
                &columns,
                &widths,
                style,
            );
        }
        Ok(Self {
            top,
            height,
            header,
            count,
            selected,
            rows,
            renderer: custom_row,
        })
    }
}

fn draw_cells<'a>(
    frame: &Frame,
    y: u16,
    cells: impl IntoIterator<Item = &'a str>,
    columns: &[Column],
    widths: &[u16],
    style: &Style,
) {
    let mut x = 0u16;
    for (index, cell) in cells.into_iter().enumerate() {
        if x >= frame.width {
            break;
        }
        let available = frame.width - x;
        let width = widths
            .get(index)
            .copied()
            .unwrap_or(available)
            .min(available);
        let mut used = 0u16;
        let mut text = String::new();
        for grapheme in cell
            .graphemes(true)
            .filter(|text| !text.chars().any(char::is_control))
        {
            let span = u16::try_from(grapheme.width()).unwrap_or(u16::MAX);
            if span > width - used {
                break;
            }
            used += span;
            text.push_str(grapheme);
        }
        let offset = if columns.get(index).is_some_and(|column| column.right) {
            width - used
        } else {
            0
        };
        frame.print(x + offset, y, &text, style);
        x = x.saturating_add(width).saturating_add(1);
    }
}

impl UserData for List {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("top", |_, list| Ok(list.top));
        fields.add_field_method_get("height", |_, list| Ok(list.height));
        fields.add_field_method_get("selected", |_, list| Ok(list.selected));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("at", |_, list, y: i64| {
            let row = y
                .checked_sub(1 + i64::from(list.header))
                .and_then(|row| u16::try_from(row).ok())
                .filter(|row| *row < list.height);
            Ok(row
                .map(|row| list.top + usize::from(row))
                .filter(|index| *index <= list.count))
        });
        methods.add_method_mut("move", |_, list, difference: isize| {
            let selected = list
                .selected
                .unwrap_or(1)
                .saturating_add_signed(difference)
                .clamp(1, list.count.max(1));
            list.selected = (list.count > 0).then_some(selected);
            Ok(selected)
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
