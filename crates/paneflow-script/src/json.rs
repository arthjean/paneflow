use std::collections::HashSet;

use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Number, Value};

use crate::error::located;
use crate::options::{nil_and, one};

pub const MAX_DEPTH: usize = 128;

pub fn to_json(lua: &Lua, value: &LuaValue) -> Result<Value, String> {
    let mut visiting = HashSet::new();
    convert(lua, value, &mut visiting, 0)
}

fn convert(
    lua: &Lua,
    value: &LuaValue,
    visiting: &mut HashSet<usize>,
    depth: usize,
) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "a value nested deeper than {MAX_DEPTH} levels cannot be encoded"
        ));
    }
    match value {
        LuaValue::Nil => Ok(Value::Null),
        LuaValue::Boolean(flag) => Ok(Value::Bool(*flag)),
        LuaValue::Integer(number) => Ok(Value::from(*number)),
        LuaValue::Number(number) => Number::from_f64(*number)
            .map(Value::Number)
            .ok_or_else(|| format!("the number {number} cannot be encoded as JSON")),
        LuaValue::String(text) => Ok(Value::String(text.to_string_lossy())),
        LuaValue::Table(table) => {
            let address = table.to_pointer() as usize;
            if !visiting.insert(address) {
                return Err("a table that contains itself cannot be encoded".to_string());
            }
            let converted = convert_table(lua, table, visiting, depth);
            visiting.remove(&address);
            converted
        }
        LuaValue::LightUserData(pointer) if pointer.0.is_null() => Ok(Value::Null),
        other => Err(format!("a {} cannot be encoded as JSON", other.type_name())),
    }
}

fn is_marked_array(lua: &Lua, table: &Table) -> bool {
    table
        .metatable()
        .is_some_and(|metatable| metatable == lua.array_metatable())
}

fn sequence_length(table: &Table) -> Option<usize> {
    let mut count = 0usize;
    let mut highest = 0i64;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let Ok((key, _)) = pair else {
            return None;
        };
        match key {
            LuaValue::Integer(index) if index >= 1 => {
                count += 1;
                highest = highest.max(index);
            }
            _ => return None,
        }
    }
    (count > 0 && usize::try_from(highest).ok() == Some(count)).then_some(count)
}

fn convert_table(
    lua: &Lua,
    table: &Table,
    visiting: &mut HashSet<usize>,
    depth: usize,
) -> Result<Value, String> {
    let length = sequence_length(table);
    if let Some(length) = length.or_else(|| is_marked_array(lua, table).then(|| table.raw_len())) {
        let mut items = Vec::with_capacity(length);
        for index in 1..=length {
            let item: LuaValue = table.raw_get(index).map_err(|error| error.to_string())?;
            items.push(convert(lua, &item, visiting, depth + 1)?);
        }
        return Ok(Value::Array(items));
    }
    let mut entries = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        entries.push(pair.map_err(|error| error.to_string())?);
    }
    let mut keyed = Vec::with_capacity(entries.len());
    for (key, item) in entries {
        let key = match key {
            LuaValue::String(text) => text.to_string_lossy(),
            LuaValue::Integer(number) => number.to_string(),
            LuaValue::Number(number) => number.to_string(),
            other => {
                return Err(format!(
                    "a table key of type {} cannot be encoded as JSON",
                    other.type_name()
                ));
            }
        };
        keyed.push((key, item));
    }
    keyed.sort_by(|left, right| left.0.cmp(&right.0));
    let mut object = Map::new();
    for (key, item) in keyed {
        object.insert(key, convert(lua, &item, visiting, depth + 1)?);
    }
    Ok(Value::Object(object))
}

#[derive(Debug, Clone, Copy)]
pub struct Decoding {
    pub keep_null: bool,
    pub mark_arrays: bool,
}

impl Default for Decoding {
    fn default() -> Self {
        Self {
            keep_null: false,
            mark_arrays: true,
        }
    }
}

pub fn to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    to_lua_as(lua, value, Decoding::default())
}

fn to_lua_as(lua: &Lua, value: &Value, decoding: Decoding) -> mlua::Result<LuaValue> {
    Ok(match value {
        Value::Null if decoding.keep_null => null(),
        Value::Null => LuaValue::Nil,
        Value::Bool(flag) => LuaValue::Boolean(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => LuaValue::Integer(integer),
            None => LuaValue::Number(number.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(text) => LuaValue::String(lua.create_string(text)?),
        Value::Array(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for (index, item) in items.iter().enumerate() {
                table.raw_set(index + 1, to_lua_as(lua, item, decoding)?)?;
            }
            if decoding.mark_arrays {
                table.set_metatable(Some(lua.array_metatable()))?;
            }
            LuaValue::Table(table)
        }
        Value::Object(fields) => {
            let table = lua.create_table_with_capacity(0, fields.len())?;
            for (key, item) in fields {
                table.raw_set(key.as_str(), to_lua_as(lua, item, decoding)?)?;
            }
            LuaValue::Table(table)
        }
    })
}

fn null() -> LuaValue {
    LuaValue::LightUserData(mlua::LightUserData(std::ptr::null_mut()))
}

const MAX_INDENT: i64 = 16;

fn indent(lua: &Lua, layout: LuaValue) -> mlua::Result<Option<String>> {
    const WHAT: &str = "paneflow.json.encode";
    match layout {
        LuaValue::Boolean(pretty) => return Ok(pretty.then(|| "  ".to_string())),
        LuaValue::Nil | LuaValue::Table(_) => {}
        other => {
            return Err(located(
                lua,
                format!(
                    "{WHAT}: the second argument must be true or a table such as {{ indent = 2 }}, not a {}",
                    other.type_name()
                ),
            ));
        }
    }
    let Some(options) = crate::options::table(lua, WHAT, layout, &["indent"])? else {
        return Ok(None);
    };
    match options.get::<LuaValue>("indent")? {
        LuaValue::Nil | LuaValue::Boolean(false) => Ok(None),
        LuaValue::Boolean(true) => Ok(Some("  ".to_string())),
        LuaValue::Integer(0) => Ok(None),
        LuaValue::Integer(count) if (1..=MAX_INDENT).contains(&count) => {
            Ok(Some(" ".repeat(usize::try_from(count).unwrap_or_default())))
        }
        LuaValue::String(text)
            if text
                .as_bytes()
                .iter()
                .all(|byte| matches!(byte, b' ' | b'\t'))
                && text.as_bytes().len() <= MAX_INDENT as usize =>
        {
            Ok(Some(text.to_string_lossy()).filter(|text| !text.is_empty()))
        }
        _ => Err(located(
            lua,
            format!(
                "{WHAT}: indent must be a number of spaces from 0 to {MAX_INDENT}, or a string of spaces or tabs"
            ),
        )),
    }
}

fn encode(value: &Value, indent: Option<&str>) -> Result<Vec<u8>, String> {
    let Some(indent) = indent else {
        return serde_json::to_vec(value).map_err(|error| error.to_string());
    };
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut serializer = serde_json::Serializer::with_formatter(&mut text, formatter);
    serde::Serialize::serialize(value, &mut serializer).map_err(|error| error.to_string())?;
    Ok(text)
}

fn array(lua: &Lua, items: LuaValue) -> mlua::Result<Table> {
    let table = match items {
        LuaValue::Nil => lua.create_table()?,
        LuaValue::Table(table) => table,
        other => {
            return Err(located(
                lua,
                format!(
                    "paneflow.json.array takes a table, not a {}",
                    other.type_name()
                ),
            ));
        }
    };
    if table.metatable().is_some() && !is_marked_array(lua, &table) {
        return Err(located(
            lua,
            "paneflow.json.array: the table already has a metatable",
        ));
    }
    table.set_metatable(Some(lua.array_metatable()))?;
    Ok(table)
}

pub fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    const DECODE: &str = "paneflow.json.decode";
    let json = lua.create_table()?;
    json.set("null", null())?;
    json.set("array", lua.create_function(array)?)?;
    json.set(
        "encode",
        lua.create_function(|lua, (value, layout): (LuaValue, LuaValue)| {
            let indent = indent(lua, layout)?;
            let text = to_json(lua, &value).and_then(|json| encode(&json, indent.as_deref()));
            match text {
                Ok(text) => Ok(one(LuaValue::String(lua.create_string(text)?))),
                Err(message) => nil_and(lua, message),
            }
        })?,
    )?;
    json.set(
        "decode",
        lua.create_function(|lua, (text, options): (mlua::LuaString, LuaValue)| {
            let options =
                crate::options::table(lua, DECODE, options, &["keep_null", "mark_arrays"])?;
            let mut decoding = Decoding {
                keep_null: crate::options::flag(lua, DECODE, options.as_ref(), "keep_null")?,
                ..Decoding::default()
            };
            if let Some(options) = &options
                && !options.get::<LuaValue>("mark_arrays")?.is_nil()
            {
                decoding.mark_arrays =
                    crate::options::flag(lua, DECODE, Some(options), "mark_arrays")?;
            }
            match serde_json::from_slice::<Value>(&text.as_bytes()) {
                Ok(value) => Ok(one(to_lua_as(lua, &value, decoding)?)),
                Err(error) => nil_and(lua, format!("invalid JSON: {error}")),
            }
        })?,
    )?;
    paneflow.set("json", json)
}
