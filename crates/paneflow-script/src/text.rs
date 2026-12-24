use mlua::{Lua, Table, Value as LuaValue};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::error::located;

pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
const ELLIPSIS: &str = "\u{2026}";

fn cells(grapheme: &str) -> usize {
    if grapheme.chars().all(char::is_control) {
        0
    } else {
        grapheme.width()
    }
}

pub fn width(text: &str) -> usize {
    text.graphemes(true).map(cells).sum()
}

fn break_word(word: &str, limit: usize, lines: &mut Vec<String>) -> (String, usize) {
    let mut line = String::new();
    let mut used = 0;
    for grapheme in word.graphemes(true) {
        let size = cells(grapheme);
        if used + size > limit && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push_str(grapheme);
        used += size;
    }
    (line, used)
}

fn is_space(character: char) -> bool {
    character == ' ' || character == '\t'
}

fn wrap_paragraph(paragraph: &str, limit: usize, lines: &mut Vec<String>) {
    let mut line = String::new();
    let mut used = 0;
    let mut rest = paragraph;
    while !rest.is_empty() {
        let word_at = rest.find(|c| !is_space(c)).unwrap_or(rest.len());
        let (gap, after) = rest.split_at(word_at);
        let (word, next) = after.split_at(after.find(is_space).unwrap_or(after.len()));
        rest = next;
        if word.is_empty() {
            break;
        }
        let needed = width(gap) + width(word);
        if used + needed <= limit {
            line.push_str(gap);
            line.push_str(word);
            used += needed;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        (line, used) = break_word(word, limit, lines);
    }
    lines.push(line);
}

pub fn wrap(text: &str, limit: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        wrap_paragraph(
            paragraph.strip_suffix('\r').unwrap_or(paragraph),
            limit,
            &mut lines,
        );
    }
    lines
}

pub fn pad(text: &str, limit: usize) -> String {
    let missing = limit.saturating_sub(width(text));
    format!("{text}{}", " ".repeat(missing))
}

fn fitting<'a>(graphemes: impl Iterator<Item = &'a str>, limit: usize) -> Vec<&'a str> {
    let mut used = 0;
    graphemes
        .take_while(|grapheme| {
            used += cells(grapheme);
            used <= limit
        })
        .collect()
}

pub fn truncate(text: &str, limit: usize) -> String {
    if width(text) <= limit {
        return text.to_string();
    }
    if limit == 0 {
        return String::new();
    }
    let mut kept = fitting(text.graphemes(true), limit - 1).concat();
    kept.push_str(ELLIPSIS);
    kept
}

pub fn truncate_left(text: &str, limit: usize) -> String {
    if width(text) <= limit {
        return text.to_string();
    }
    if limit == 0 {
        return String::new();
    }
    let mut kept = fitting(text.graphemes(true).rev(), limit - 1);
    kept.push(ELLIPSIS);
    kept.reverse();
    kept.concat()
}

fn longest(lua: &Lua) -> usize {
    if crate::isolated::is_confined(lua) {
        crate::isolated::MAX_TEXT_BYTES
    } else {
        MAX_TEXT_BYTES
    }
}

fn text_argument(lua: &Lua, what: &str, value: &LuaValue) -> mlua::Result<String> {
    let text = match value {
        LuaValue::String(text) => text.to_string_lossy(),
        LuaValue::Integer(_) | LuaValue::Number(_) => value.to_string()?,
        other => {
            return Err(located(
                lua,
                format!(
                    "{what}: the text must be a string, not a {}",
                    other.type_name()
                ),
            ));
        }
    };
    let most = longest(lua);
    if text.len() > most {
        return Err(located(
            lua,
            format!("{what}: the text is longer than {most} bytes"),
        ));
    }
    Ok(text)
}

fn width_argument(lua: &Lua, what: &str, value: &LuaValue, least: i64) -> mlua::Result<usize> {
    let given = match value {
        LuaValue::Integer(number) => Some(*number),
        LuaValue::Number(number) if number.fract() == 0.0 && number.abs() < 1e15 => {
            Some(*number as i64)
        }
        _ => None,
    };
    given
        .filter(|given| (least..=longest(lua) as i64).contains(given))
        .and_then(|given| usize::try_from(given).ok())
        .ok_or_else(|| {
            located(
                lua,
                format!("{what}: the width must be a whole number of cells from {least}"),
            )
        })
}

type Shape = fn(&str, usize) -> String;

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    let table = lua.create_table()?;
    table.set(
        "width",
        lua.create_function(|lua, text: LuaValue| {
            Ok(width(&text_argument(lua, "paneflow.text.width", &text)?))
        })?,
    )?;
    table.set(
        "wrap",
        lua.create_function(|lua, (text, limit): (LuaValue, LuaValue)| {
            let text = text_argument(lua, "paneflow.text.wrap", &text)?;
            let limit = width_argument(lua, "paneflow.text.wrap", &limit, 1)?;
            lua.create_sequence_from(wrap(&text, limit))
        })?,
    )?;
    let shapes: [(&str, &'static str, Shape); 3] = [
        ("pad", "paneflow.text.pad", pad),
        ("truncate", "paneflow.text.truncate", truncate),
        (
            "truncate_left",
            "paneflow.text.truncate_left",
            truncate_left,
        ),
    ];
    for (name, what, shape) in shapes {
        table.set(
            name,
            lua.create_function(move |lua, (text, limit): (LuaValue, LuaValue)| {
                let text = text_argument(lua, what, &text)?;
                let limit = width_argument(lua, what, &limit, 0)?;
                Ok(shape(&text, limit))
            })?,
        )?;
    }
    paneflow.set("text", table)
}
