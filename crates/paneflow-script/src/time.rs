use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use mlua::{Lua, Table, Value as LuaValue};

use crate::error::located;
use crate::options::{nil_and, one};
use crate::runtime::shared;

fn unix_seconds() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    }
}

fn is_rfc3339(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let at = |index: usize, accepted: &[u8]| {
        bytes.get(index).is_some_and(|byte| accepted.contains(byte))
    };
    let date = digits(0..4) && at(4, b"-") && digits(5..7) && at(7, b"-") && digits(8..10);
    let time = at(10, b"Tt ")
        && digits(11..13)
        && at(13, b":")
        && digits(14..16)
        && at(16, b":")
        && digits(17..19);
    let below = |start: usize, limit: &[u8; 2]| {
        bytes
            .get(start..start + 2)
            .is_some_and(|part| part < limit.as_slice())
    };
    if !date || !time || !below(17, b"60") {
        return false;
    }
    let mut zone = 19;
    if at(zone, b".") {
        let fraction = bytes[zone + 1..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if fraction == 0 {
            return false;
        }
        zone += 1 + fraction;
    }
    if at(zone, b"Zz") {
        return bytes.len() == zone + 1;
    }
    at(zone, b"+-")
        && digits(zone + 1..zone + 3)
        && at(zone + 3, b":")
        && digits(zone + 4..zone + 6)
        && below(zone + 1, b"24")
        && below(zone + 4, b"60")
        && bytes.len() == zone + 6
}

pub fn parse(text: &str) -> Result<f64, String> {
    if !is_rfc3339(text) {
        return Err(format!(
            "'{text}' is not an RFC 3339 time: write it like 2026-01-31T09:30:00Z"
        ));
    }
    text.parse::<Timestamp>()
        .map(|time| time.as_microsecond() as f64 / 1e6)
        .map_err(|error| format!("'{text}' is not an RFC 3339 time: {error}"))
}

pub fn format(seconds: f64) -> Option<String> {
    let micros = (seconds * 1e6).round();
    if !micros.is_finite() || micros.abs() >= i64::MAX as f64 {
        return None;
    }
    Timestamp::from_microsecond(micros as i64)
        .ok()
        .map(|time| time.to_string())
        .filter(|text| !text.starts_with('-'))
}

fn number(seconds: f64) -> LuaValue {
    if seconds.fract() == 0.0 {
        LuaValue::Integer(seconds as i64)
    } else {
        LuaValue::Number(seconds)
    }
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    let table = lua.create_table()?;
    table.set("now", lua.create_function(|_, ()| Ok(unix_seconds()))?)?;
    table.set(
        "monotonic",
        lua.create_function(|lua, ()| Ok(shared(lua)?.executor.now().as_secs_f64()))?,
    )?;
    table.set(
        "format",
        lua.create_function(|lua, seconds: LuaValue| {
            let given = match &seconds {
                LuaValue::Integer(whole) => *whole as f64,
                LuaValue::Number(number) => *number,
                other => {
                    return Err(located(
                        lua,
                        format!(
                            "paneflow.time.format: the time must be a number of seconds, not a {}",
                            other.type_name()
                        ),
                    ));
                }
            };
            format(given).ok_or_else(|| {
                located(
                    lua,
                    format!("paneflow.time.format: {given} is outside the years 0000 to 9999"),
                )
            })
        })?,
    )?;
    table.set(
        "parse",
        lua.create_function(|lua, text: LuaValue| {
            let LuaValue::String(text) = &text else {
                return Err(located(
                    lua,
                    format!(
                        "paneflow.time.parse: the time must be a string, not a {}",
                        text.type_name()
                    ),
                ));
            };
            match parse(&text.to_string_lossy()) {
                Ok(seconds) => Ok(one(number(seconds))),
                Err(message) => nil_and(lua, message),
            }
        })?,
    )?;
    paneflow.set("time", table)
}
