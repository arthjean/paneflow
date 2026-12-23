use mlua::{Lua, MultiValue, Table, Value as LuaValue};

use crate::error::{located, location};
use crate::runtime::{Level, shared};

pub(crate) fn warn_unknown(
    lua: &Lua,
    what: &str,
    options: &Table,
    known: &[&str],
) -> mlua::Result<()> {
    let mut unknown = Vec::new();
    for pair in options.pairs::<LuaValue, LuaValue>() {
        let (key, _) = pair?;
        let key = match key {
            LuaValue::String(key) => key.to_string_lossy(),
            other => other.to_string()?,
        };
        if !known.contains(&key.as_str()) {
            unknown.push(key);
        }
    }
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort();
    shared(lua)?.sink.log(
        Level::Warn,
        &format!(
            "{}{what}: ignoring unknown option{} {}; it takes {}",
            location(lua),
            if unknown.len() == 1 { "" } else { "s" },
            unknown.join(", "),
            known.join(", ")
        ),
    );
    Ok(())
}

pub(crate) fn table(
    lua: &Lua,
    what: &str,
    options: LuaValue,
    known: &[&str],
) -> mlua::Result<Option<Table>> {
    match options {
        LuaValue::Nil => Ok(None),
        LuaValue::Table(options) => {
            warn_unknown(lua, what, &options, known)?;
            Ok(Some(options))
        }
        other => Err(located(
            lua,
            format!(
                "{what}: the options must be a table, not a {}",
                other.type_name()
            ),
        )),
    }
}

pub(crate) fn flag(
    lua: &Lua,
    what: &str,
    options: Option<&Table>,
    name: &str,
) -> mlua::Result<bool> {
    let Some(options) = options else {
        return Ok(false);
    };
    match options.get::<LuaValue>(name)? {
        LuaValue::Nil => Ok(false),
        LuaValue::Boolean(flag) => Ok(flag),
        other => Err(located(
            lua,
            format!(
                "{what}: {name} must be true or false, not a {}",
                other.type_name()
            ),
        )),
    }
}

pub(crate) fn string(
    lua: &Lua,
    what: &str,
    options: Option<&Table>,
    name: &str,
) -> mlua::Result<Option<String>> {
    let Some(options) = options else {
        return Ok(None);
    };
    match options.get::<LuaValue>(name)? {
        LuaValue::Nil => Ok(None),
        LuaValue::String(text) => Ok(Some(text.to_string_lossy())),
        other => Err(located(
            lua,
            format!(
                "{what}: {name} must be a string, not a {}",
                other.type_name()
            ),
        )),
    }
}

pub(crate) fn nil_and(lua: &Lua, message: impl AsRef<str>) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_iter([
        LuaValue::Nil,
        LuaValue::String(lua.create_string(message.as_ref())?),
    ]))
}

pub(crate) fn one(value: LuaValue) -> MultiValue {
    MultiValue::from_iter([value])
}
