use mlua::{Lua, Table, Value as LuaValue, Variadic};

use crate::error::located;

fn bits(lua: &Lua, what: &str, value: &LuaValue) -> mlua::Result<i32> {
    match value {
        LuaValue::Integer(number) => Ok(*number as i32),
        LuaValue::Number(number) if number.is_finite() => {
            let wrapped = number.round_ties_even().rem_euclid(4_294_967_296.0);
            Ok(wrapped as u32 as i32)
        }
        other => Err(located(
            lua,
            format!(
                "{what}: the value must be a finite number, not a {}",
                other.type_name()
            ),
        )),
    }
}

fn fold(
    lua: &Lua,
    table: &Table,
    name: &str,
    what: &'static str,
    combine: fn(i32, i32) -> i32,
) -> mlua::Result<()> {
    table.set(
        name,
        lua.create_function(move |lua, values: Variadic<LuaValue>| {
            let Some((first, rest)) = values.split_first() else {
                return Err(located(lua, format!("{what} needs at least one number")));
            };
            let mut folded = bits(lua, what, first)?;
            for value in rest {
                folded = combine(folded, bits(lua, what, value)?);
            }
            Ok(folded)
        })?,
    )
}

fn shift(
    lua: &Lua,
    table: &Table,
    name: &str,
    what: &'static str,
    moved: fn(i32, u32) -> i32,
) -> mlua::Result<()> {
    table.set(
        name,
        lua.create_function(move |lua, (value, count): (LuaValue, LuaValue)| {
            let count = bits(lua, what, &count)? as u32 & 31;
            Ok(moved(bits(lua, what, &value)?, count))
        })?,
    )
}

fn hex(value: i32, digits: i32) -> String {
    let shown = digits.unsigned_abs().min(8) as usize;
    let all = if digits < 0 {
        format!("{:08X}", value as u32)
    } else {
        format!("{:08x}", value as u32)
    };
    all[8 - shown..].to_string()
}

pub(super) fn table(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set(
        "tobit",
        lua.create_function(|lua, value: LuaValue| bits(lua, "bit.tobit", &value))?,
    )?;
    table.set(
        "tohex",
        lua.create_function(|lua, (value, digits): (LuaValue, LuaValue)| {
            let digits = match digits {
                LuaValue::Nil => 8,
                digits => bits(lua, "bit.tohex", &digits)?,
            };
            Ok(hex(bits(lua, "bit.tohex", &value)?, digits))
        })?,
    )?;
    table.set(
        "bnot",
        lua.create_function(|lua, value: LuaValue| Ok(!bits(lua, "bit.bnot", &value)?))?,
    )?;
    table.set(
        "bswap",
        lua.create_function(|lua, value: LuaValue| {
            Ok(bits(lua, "bit.bswap", &value)?.swap_bytes())
        })?,
    )?;
    fold(lua, &table, "band", "bit.band", |left, right| left & right)?;
    fold(lua, &table, "bor", "bit.bor", |left, right| left | right)?;
    fold(lua, &table, "bxor", "bit.bxor", |left, right| left ^ right)?;
    shift(lua, &table, "lshift", "bit.lshift", |value, by| value << by)?;
    shift(lua, &table, "rshift", "bit.rshift", |value, by| {
        ((value as u32) >> by) as i32
    })?;
    shift(lua, &table, "arshift", "bit.arshift", |value, by| {
        value >> by
    })?;
    shift(lua, &table, "rol", "bit.rol", |value, by| {
        value.rotate_left(by)
    })?;
    shift(lua, &table, "ror", "bit.ror", |value, by| {
        value.rotate_right(by)
    })?;
    Ok(table)
}
