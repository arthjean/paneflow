use std::cell::{Cell, RefCell};
use std::rc::Rc;

use mlua::{AnyUserData, Function, Lua, LuaString, MultiValue, Table, UserData, Value as LuaValue};

use crate::error::located;

pub const MAX_BYTES: usize = 64 * 1024 * 1024;

struct Bytes {
    data: RefCell<Vec<u8>>,
    live: Rc<Cell<usize>>,
}

impl UserData for Bytes {}

impl Drop for Bytes {
    fn drop(&mut self) {
        let freed = self.data.borrow().len();
        self.live.set(self.live.get().saturating_sub(freed));
    }
}

fn make(
    lua: &Lua,
    what: &str,
    live: &Rc<Cell<usize>>,
    size: usize,
    fill: impl FnOnce() -> Vec<u8>,
) -> mlua::Result<AnyUserData> {
    let fits = |live: &Cell<usize>| {
        live.get()
            .checked_add(size)
            .is_some_and(|total| total <= MAX_BYTES)
    };
    if !fits(live) {
        lua.gc_collect()?;
        lua.gc_collect()?;
    }
    if !fits(live) {
        return Err(located(
            lua,
            format!(
                "{what}: {size} more bytes would pass the {} MiB a script may hold in buffers",
                MAX_BYTES / (1024 * 1024)
            ),
        ));
    }
    live.set(live.get() + size);
    lua.create_userdata(Bytes {
        data: RefCell::new(fill()),
        live: live.clone(),
    })
}

fn whole(lua: &Lua, what: &str, name: &str, value: &LuaValue) -> mlua::Result<usize> {
    let given = match value {
        LuaValue::Integer(number) => Some(*number),
        LuaValue::Number(number) if number.fract() == 0.0 && number.abs() < 1e15 => {
            Some(*number as i64)
        }
        _ => None,
    };
    given
        .and_then(|given| usize::try_from(given).ok())
        .ok_or_else(|| {
            located(
                lua,
                format!("{what}: {name} must be a whole number of zero or more"),
            )
        })
}

fn whole_or(
    lua: &Lua,
    what: &str,
    name: &str,
    value: &LuaValue,
    default: usize,
) -> mlua::Result<usize> {
    if value.is_nil() {
        return Ok(default);
    }
    whole(lua, what, name, value)
}

fn with<T>(
    lua: &Lua,
    what: &str,
    buffer: &LuaValue,
    work: impl FnOnce(&mut Vec<u8>) -> mlua::Result<T>,
) -> mlua::Result<T> {
    let held = match buffer {
        LuaValue::UserData(held) => held.borrow::<Bytes>().ok(),
        _ => None,
    };
    let Some(held) = held else {
        return Err(located(
            lua,
            format!(
                "{what}: a buffer was expected, not a {}",
                buffer.type_name()
            ),
        ));
    };
    let mut data = held.data.borrow_mut();
    work(&mut data)
}

fn range(
    lua: &Lua,
    what: &str,
    length: usize,
    offset: usize,
    count: usize,
) -> mlua::Result<std::ops::Range<usize>> {
    offset
        .checked_add(count)
        .filter(|end| *end <= length)
        .map(|end| offset..end)
        .ok_or_else(|| {
            located(
                lua,
                format!(
                    "{what}: {count} bytes at offset {offset} are outside the buffer of {length} bytes"
                ),
            )
        })
}

fn integer(lua: &Lua, what: &str, value: &LuaValue) -> mlua::Result<i64> {
    match value {
        LuaValue::Integer(number) => Ok(*number),
        LuaValue::Number(number) if number.is_finite() => {
            Ok(number.trunc().rem_euclid(4_294_967_296.0) as i64)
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

fn float(lua: &Lua, what: &str, value: &LuaValue) -> mlua::Result<f64> {
    match value {
        LuaValue::Integer(number) => Ok(*number as f64),
        LuaValue::Number(number) => Ok(*number),
        other => Err(located(
            lua,
            format!(
                "{what}: the value must be a number, not a {}",
                other.type_name()
            ),
        )),
    }
}

type Decode = fn(&[u8]) -> LuaValue;
type Encode = fn(&Lua, &str, &LuaValue) -> mlua::Result<Vec<u8>>;

struct Number {
    read: (&'static str, &'static str),
    write: (&'static str, &'static str),
    size: usize,
    decode: Decode,
    encode: Encode,
}

macro_rules! number {
    ($name:literal, $kind:ty, $size:literal, $variant:ident, $wide:ty, $take:ident) => {
        Number {
            read: (concat!("read", $name), concat!("buffer.read", $name)),
            write: (concat!("write", $name), concat!("buffer.write", $name)),
            size: $size,
            decode: |bytes| {
                let mut raw = [0u8; $size];
                raw.copy_from_slice(bytes);
                LuaValue::$variant(<$wide>::from(<$kind>::from_le_bytes(raw)))
            },
            encode: |lua, what, value| {
                Ok(($take(lua, what, value)? as $kind).to_le_bytes().to_vec())
            },
        }
    };
}

const NUMBERS: [Number; 8] = [
    number!("i8", i8, 1, Integer, i64, integer),
    number!("u8", u8, 1, Integer, i64, integer),
    number!("i16", i16, 2, Integer, i64, integer),
    number!("u16", u16, 2, Integer, i64, integer),
    number!("i32", i32, 4, Integer, i64, integer),
    number!("u32", u32, 4, Integer, i64, integer),
    number!("f32", f32, 4, Number, f64, float),
    number!("f64", f64, 8, Number, f64, float),
];

fn add_numbers(lua: &Lua, table: &Table) -> mlua::Result<()> {
    for Number {
        read,
        write,
        size,
        decode,
        encode,
    } in NUMBERS
    {
        let what = read.1;
        table.set(
            read.0,
            lua.create_function(move |lua, (buffer, offset): (LuaValue, LuaValue)| {
                let offset = whole(lua, what, "the offset", &offset)?;
                with(lua, what, &buffer, |data| {
                    Ok(decode(&data[range(lua, what, data.len(), offset, size)?]))
                })
            })?,
        )?;
        let what = write.1;
        table.set(
            write.0,
            lua.create_function(
                move |lua, (buffer, offset, value): (LuaValue, LuaValue, LuaValue)| {
                    let offset = whole(lua, what, "the offset", &offset)?;
                    let bytes = encode(lua, what, &value)?;
                    with(lua, what, &buffer, |data| {
                        let range = range(lua, what, data.len(), offset, size)?;
                        data[range].copy_from_slice(&bytes);
                        Ok(())
                    })
                },
            )?,
        )?;
    }
    Ok(())
}

fn add_strings(lua: &Lua, table: &Table) -> mlua::Result<()> {
    table.set(
        "tostring",
        lua.create_function(|lua, buffer: LuaValue| {
            with(lua, "buffer.tostring", &buffer, |data| {
                lua.create_string(data.as_slice())
            })
        })?,
    )?;
    table.set(
        "len",
        lua.create_function(|lua, buffer: LuaValue| {
            with(lua, "buffer.len", &buffer, |data| Ok(data.len()))
        })?,
    )?;
    table.set(
        "readstring",
        lua.create_function(
            |lua, (buffer, offset, count): (LuaValue, LuaValue, LuaValue)| {
                const WHAT: &str = "buffer.readstring";
                let offset = whole(lua, WHAT, "the offset", &offset)?;
                let count = whole(lua, WHAT, "the count", &count)?;
                with(lua, WHAT, &buffer, |data| {
                    lua.create_string(&data[range(lua, WHAT, data.len(), offset, count)?])
                })
            },
        )?,
    )?;
    table.set(
        "writestring",
        lua.create_function(
            |lua, (buffer, offset, text, count): (LuaValue, LuaValue, LuaString, LuaValue)| {
                const WHAT: &str = "buffer.writestring";
                let offset = whole(lua, WHAT, "the offset", &offset)?;
                let bytes = text.as_bytes();
                let count = whole_or(lua, WHAT, "the count", &count, bytes.len())?;
                let from = range(lua, WHAT, bytes.len(), 0, count)?;
                with(lua, WHAT, &buffer, |data| {
                    let range = range(lua, WHAT, data.len(), offset, count)?;
                    data[range].copy_from_slice(&bytes[from]);
                    Ok(())
                })
            },
        )?,
    )?;
    table.set(
        "fill",
        lua.create_function(
            |lua, (buffer, offset, value, count): (LuaValue, LuaValue, LuaValue, LuaValue)| {
                const WHAT: &str = "buffer.fill";
                let offset = whole(lua, WHAT, "the offset", &offset)?;
                let value = integer(lua, WHAT, &value)? as u8;
                with(lua, WHAT, &buffer, |data| {
                    let rest = data.len().saturating_sub(offset);
                    let count = whole_or(lua, WHAT, "the count", &count, rest)?;
                    let range = range(lua, WHAT, data.len(), offset, count)?;
                    data[range].fill(value);
                    Ok(())
                })
            },
        )?,
    )?;
    table.set(
        "copy",
        lua.create_function(
            |lua,
             (target, target_offset, source, source_offset, count): (
                LuaValue,
                LuaValue,
                LuaValue,
                LuaValue,
                LuaValue,
            )| {
                const WHAT: &str = "buffer.copy";
                let target_offset = whole(lua, WHAT, "the target offset", &target_offset)?;
                let from = whole_or(lua, WHAT, "the source offset", &source_offset, 0)?;
                let moved = with(lua, WHAT, &source, |data| {
                    let rest = data.len().saturating_sub(from);
                    let count = whole_or(lua, WHAT, "the count", &count, rest)?;
                    Ok(data[range(lua, WHAT, data.len(), from, count)?].to_vec())
                })?;
                with(lua, WHAT, &target, |data| {
                    let range = range(lua, WHAT, data.len(), target_offset, moved.len())?;
                    data[range].copy_from_slice(&moved);
                    Ok(())
                })
            },
        )?,
    )
}

fn add_formats(lua: &Lua, table: &Table) -> mlua::Result<()> {
    let string: Table = lua.globals().get("string")?;
    let pack: Function = string.get("pack")?;
    let unpack: Function = string.get("unpack")?;
    let size: Function = string.get("packsize")?;
    table.set(
        "pack",
        lua.create_function(
            move |lua, (buffer, offset, format, values): (LuaValue, LuaValue, LuaString, MultiValue)| {
                const WHAT: &str = "buffer.pack";
                let offset = whole(lua, WHAT, "the offset", &offset)?;
                let mut arguments = values;
                arguments.push_front(LuaValue::String(format));
                let packed: LuaString = pack
                    .call(arguments)
                    .map_err(|error| located(lua, crate::error::describe(&error)))?;
                let bytes = packed.as_bytes();
                with(lua, WHAT, &buffer, |data| {
                    let range = range(lua, WHAT, data.len(), offset, bytes.len())?;
                    let end = range.end;
                    data[range].copy_from_slice(&bytes);
                    Ok(end)
                })
            },
        )?,
    )?;
    table.set(
        "unpack",
        lua.create_function(
            move |lua, (buffer, offset, format): (LuaValue, LuaValue, LuaString)| {
                const WHAT: &str = "buffer.unpack";
                let offset = whole(lua, WHAT, "the offset", &offset)?;
                let fixed = size.call::<usize>(&format).ok();
                let bytes = with(lua, WHAT, &buffer, |data| {
                    let rest = data.len().saturating_sub(offset);
                    let range = range(lua, WHAT, data.len(), offset, fixed.unwrap_or(rest))?;
                    lua.create_string(&data[range])
                })?;
                let mut values: MultiValue = unpack
                    .call((format, bytes))
                    .map_err(|error| located(lua, crate::error::describe(&error)))?;
                if let Some(LuaValue::Integer(next)) = values.pop_back() {
                    values.push_back(LuaValue::Integer(next - 1 + offset as i64));
                }
                Ok(values)
            },
        )?,
    )
}

pub(super) fn table(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    let live = Rc::new(Cell::new(0));
    let counted = live.clone();
    table.set(
        "create",
        lua.create_function(move |lua, size: LuaValue| {
            const WHAT: &str = "buffer.create";
            let size = whole(lua, WHAT, "the size", &size)?;
            make(lua, WHAT, &counted, size, || vec![0; size])
        })?,
    )?;
    table.set(
        "fromstring",
        lua.create_function(move |lua, text: LuaString| {
            let bytes = text.as_bytes();
            make(lua, "buffer.fromstring", &live, bytes.len(), || {
                bytes.to_vec()
            })
        })?,
    )?;
    add_numbers(lua, &table)?;
    add_strings(lua, &table)?;
    add_formats(lua, &table)?;
    Ok(table)
}
