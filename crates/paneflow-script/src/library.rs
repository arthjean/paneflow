mod bit;
mod buffer;
mod patterns;

use mlua::{Lua, MultiValue, Table, Value as LuaValue};

use crate::error::located;
use crate::runtime::{Level, shared};

pub(crate) use patterns::install as install_patterns;

fn print(lua: &Lua, values: MultiValue) -> mlua::Result<()> {
    let mut line = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            line.push('\t');
        }
        line.push_str(&value.to_string()?);
    }
    shared(lua)?.sink.log(Level::Info, &line);
    Ok(())
}

pub(crate) fn exit_status(lua: &Lua, what: &str, code: &LuaValue) -> mlua::Result<i32> {
    let code = match code {
        LuaValue::Nil | LuaValue::Boolean(true) => 0,
        LuaValue::Boolean(false) => 1,
        LuaValue::Integer(code) => i32::try_from(*code)
            .map_err(|_| located(lua, format!("{what}: {code} is not an exit status")))?,
        LuaValue::Number(number) if number.fract() == 0.0 && number.abs() < 2_147_483_648.0 => {
            *number as i32
        }
        other => {
            return Err(located(
                lua,
                format!(
                    "{what}: the exit status must be a whole number, not a {}",
                    other.type_name()
                ),
            ));
        }
    };
    Ok(code)
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    if crate::isolated::is_confined(lua) {
        let table = bit::table(lua)?;
        crate::guard::plain_tree(lua, &table)?;
        return globals.set("bit", table);
    }
    if shared(lua)?.serving {
        globals.set("print", lua.create_function(print)?)?;
    }
    let os: Table = globals.get("os")?;
    os.set(
        "exit",
        lua.create_function(|lua, code: LuaValue| -> mlua::Result<()> {
            let code = exit_status(lua, "os.exit", &code)?;
            crate::runtime::stop_script(lua, code)
        })?,
    )?;
    for (name, table) in [("bit", bit::table(lua)?), ("buffer", buffer::table(lua)?)] {
        crate::guard::plain_tree(lua, &table)?;
        globals.set(name, table)?;
    }
    Ok(())
}
