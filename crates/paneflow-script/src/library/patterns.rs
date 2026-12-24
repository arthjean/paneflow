use mlua::{Lua, LuaString, MultiValue, Table, Value as LuaValue, Variadic};

use crate::error::located;

const MAX_CAPTURES: usize = 32;
const MAX_DEPTH: usize = 200;
const STEPS_BETWEEN_CHECKS: usize = 4096;
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
const BYTES_COPIED_PER_STEP: usize = 64;
const ESCAPE: u8 = b'%';
const SPECIALS: &[u8] = b"^$*+?.([%-";

enum Stop {
    Malformed(String),
    Raised(mlua::Error),
}

type Step<T> = Result<T, Stop>;

fn malformed<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Malformed(message.into()))
}

impl From<mlua::Error> for Stop {
    fn from(error: mlua::Error) -> Self {
        Self::Raised(error)
    }
}

fn raise(lua: &Lua, stop: Stop) -> mlua::Error {
    match stop {
        Stop::Malformed(message) => located(lua, message),
        Stop::Raised(error) => error,
    }
}

struct Budget<'a> {
    lua: &'a Lua,
    left: usize,
}

impl<'a> Budget<'a> {
    fn new(lua: &'a Lua) -> Self {
        Self {
            lua,
            left: STEPS_BETWEEN_CHECKS,
        }
    }

    fn spend(&mut self, steps: usize) -> Step<()> {
        if let Some(left) = self.left.checked_sub(steps) {
            self.left = left;
            return Ok(());
        }
        self.left = STEPS_BETWEEN_CHECKS;
        crate::isolated::within_limits(self.lua)?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extent {
    Unfinished,
    Position,
    Length(usize),
}

#[derive(Clone, Copy)]
struct Capture {
    start: usize,
    extent: Extent,
}

struct Matcher<'a, 'b> {
    text: &'a [u8],
    pattern: &'a [u8],
    captures: Vec<Capture>,
    depth: usize,
    budget: &'b mut Budget<'a>,
}

fn is_class(byte: u8, class: u8) -> bool {
    let inside = match class.to_ascii_lowercase() {
        b'a' => byte.is_ascii_alphabetic(),
        b'c' => byte.is_ascii_control(),
        b'd' => byte.is_ascii_digit(),
        b'g' => byte.is_ascii_graphic(),
        b'l' => byte.is_ascii_lowercase(),
        b'p' => byte.is_ascii_punctuation(),
        b's' => byte.is_ascii_whitespace() || byte == 0x0b,
        b'u' => byte.is_ascii_uppercase(),
        b'w' => byte.is_ascii_alphanumeric(),
        b'x' => byte.is_ascii_hexdigit(),
        b'z' => byte == 0,
        _ => return class == byte,
    };
    inside != class.is_ascii_uppercase()
}

impl<'a, 'b> Matcher<'a, 'b> {
    fn new(text: &'a [u8], pattern: &'a [u8], budget: &'b mut Budget<'a>) -> Self {
        Self {
            text,
            pattern,
            captures: Vec::new(),
            depth: 0,
            budget,
        }
    }

    fn at(&self, index: usize) -> Option<u8> {
        self.pattern.get(index).copied()
    }

    fn matched_from(&mut self, start: usize) -> Step<Option<usize>> {
        self.captures.clear();
        self.depth = 0;
        self.run(start, 0)
    }

    fn run(&mut self, start: usize, pattern: usize) -> Step<Option<usize>> {
        if self.depth >= MAX_DEPTH {
            return malformed("pattern too complex");
        }
        self.depth += 1;
        let matched = self.walk(start, pattern);
        self.depth -= 1;
        matched
    }

    fn walk(&mut self, mut s: usize, mut p: usize) -> Step<Option<usize>> {
        loop {
            self.budget.spend(1)?;
            let Some(byte) = self.at(p) else {
                return Ok(Some(s));
            };
            match (byte, self.at(p + 1)) {
                (b'(', Some(b')')) => return self.open(s, p + 2, Extent::Position),
                (b'(', _) => return self.open(s, p + 1, Extent::Unfinished),
                (b')', _) => return self.close(s, p + 1),
                (b'$', None) => return Ok((s == self.text.len()).then_some(s)),
                (ESCAPE, Some(b'b')) => {
                    let Some(end) = self.balanced(s, p + 2)? else {
                        return Ok(None);
                    };
                    s = end;
                    p += 4;
                    continue;
                }
                (ESCAPE, Some(b'f')) => {
                    p += 2;
                    if self.at(p) != Some(b'[') {
                        return malformed("missing '[' after '%f' in pattern");
                    }
                    let end = self.class_end(p)?;
                    self.budget.spend(end - p)?;
                    let previous = s.checked_sub(1).map_or(0, |before| self.text[before]);
                    let next = self.text.get(s).copied().unwrap_or(0);
                    if self.in_set(previous, p, end - 1) || !self.in_set(next, p, end - 1) {
                        return Ok(None);
                    }
                    p = end;
                    continue;
                }
                (ESCAPE, Some(digit)) if digit.is_ascii_digit() => {
                    let Some(end) = self.again(s, digit)? else {
                        return Ok(None);
                    };
                    s = end;
                    p += 2;
                    continue;
                }
                _ => {}
            }
            let end = self.class_end(p)?;
            let suffix = self.at(end);
            if !self.single(s, p, end)? {
                if matches!(suffix, Some(b'*' | b'?' | b'-')) {
                    p = end + 1;
                    continue;
                }
                return Ok(None);
            }
            match suffix {
                Some(b'?') => {
                    if let Some(found) = self.run(s + 1, end + 1)? {
                        return Ok(Some(found));
                    }
                    p = end + 1;
                }
                Some(b'+') => return self.longest(s + 1, p, end),
                Some(b'*') => return self.longest(s, p, end),
                Some(b'-') => return self.shortest(s, p, end),
                _ => {
                    s += 1;
                    p = end;
                }
            }
        }
    }

    fn class_end(&self, start: usize) -> Step<usize> {
        let mut p = start + 1;
        match self.pattern[start] {
            ESCAPE if p == self.pattern.len() => malformed("malformed pattern (ends with '%')"),
            ESCAPE => Ok(p + 1),
            b'[' => {
                if self.at(p) == Some(b'^') {
                    p += 1;
                }
                loop {
                    let Some(byte) = self.at(p) else {
                        return malformed("malformed pattern (missing ']')");
                    };
                    p += 1;
                    if byte == ESCAPE && p < self.pattern.len() {
                        p += 1;
                    }
                    if self.at(p) == Some(b']') {
                        return Ok(p + 1);
                    }
                }
            }
            _ => Ok(p),
        }
    }

    fn in_set(&self, byte: u8, open: usize, close: usize) -> bool {
        let mut p = open + 1;
        let inside = self.at(p) != Some(b'^');
        if !inside {
            p += 1;
        }
        while p < close {
            let here = self.pattern[p];
            if here == ESCAPE {
                p += 1;
                if is_class(byte, self.pattern[p]) {
                    return inside;
                }
            } else if self.at(p + 1) == Some(b'-') && p + 2 < close {
                if (here..=self.pattern[p + 2]).contains(&byte) {
                    return inside;
                }
                p += 2;
            } else if here == byte {
                return inside;
            }
            p += 1;
        }
        !inside
    }

    fn single(&mut self, s: usize, p: usize, end: usize) -> Step<bool> {
        self.budget.spend(end - p)?;
        let Some(&byte) = self.text.get(s) else {
            return Ok(false);
        };
        Ok(match self.pattern[p] {
            b'.' => true,
            ESCAPE => is_class(byte, self.pattern[p + 1]),
            b'[' => self.in_set(byte, p, end - 1),
            literal => literal == byte,
        })
    }

    fn longest(&mut self, s: usize, p: usize, end: usize) -> Step<Option<usize>> {
        let mut count = 0;
        while self.single(s + count, p, end)? {
            count += 1;
        }
        loop {
            if let Some(found) = self.run(s + count, end + 1)? {
                return Ok(Some(found));
            }
            if count == 0 {
                return Ok(None);
            }
            count -= 1;
        }
    }

    fn shortest(&mut self, mut s: usize, p: usize, end: usize) -> Step<Option<usize>> {
        loop {
            if let Some(found) = self.run(s, end + 1)? {
                return Ok(Some(found));
            }
            if !self.single(s, p, end)? {
                return Ok(None);
            }
            s += 1;
        }
    }

    fn open(&mut self, s: usize, p: usize, extent: Extent) -> Step<Option<usize>> {
        if self.captures.len() >= MAX_CAPTURES {
            return malformed("too many captures");
        }
        self.captures.push(Capture { start: s, extent });
        let level = self.captures.len();
        let found = self.run(s, p)?;
        if found.is_none() {
            self.captures.truncate(level - 1);
        }
        Ok(found)
    }

    fn close(&mut self, s: usize, p: usize) -> Step<Option<usize>> {
        let Some(level) = self
            .captures
            .iter()
            .rposition(|capture| capture.extent == Extent::Unfinished)
        else {
            return malformed("invalid pattern capture");
        };
        self.captures[level].extent = Extent::Length(s - self.captures[level].start);
        let found = self.run(s, p)?;
        if found.is_none() {
            self.captures[level].extent = Extent::Unfinished;
        }
        Ok(found)
    }

    fn again(&mut self, s: usize, digit: u8) -> Step<Option<usize>> {
        let index = usize::from(digit - b'0');
        let capture = index
            .checked_sub(1)
            .and_then(|index| self.captures.get(index).copied())
            .filter(|capture| capture.extent != Extent::Unfinished);
        let Some(capture) = capture else {
            return malformed(format!("invalid capture index %{index}"));
        };
        let Extent::Length(length) = capture.extent else {
            return Ok(None);
        };
        self.budget.spend(length)?;
        let earlier = &self.text[capture.start..capture.start + length];
        Ok(self.text[s..].starts_with(earlier).then_some(s + length))
    }

    fn balanced(&mut self, s: usize, p: usize) -> Step<Option<usize>> {
        let (Some(open), Some(close)) = (self.at(p), self.at(p + 1)) else {
            return malformed("malformed pattern (missing arguments to '%b')");
        };
        if self.text.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut depth = 1usize;
        for index in s + 1..self.text.len() {
            self.budget.spend(1)?;
            let byte = self.text[index];
            if byte == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(index + 1));
                }
            } else if byte == open {
                depth += 1;
            }
        }
        Ok(None)
    }

    fn capture(&self, index: usize, start: usize, end: usize) -> Step<Captured<'a>> {
        let Some(capture) = self.captures.get(index) else {
            return if index == 0 {
                Ok(Captured::Text(&self.text[start..end]))
            } else {
                malformed(format!("invalid capture index %{}", index + 1))
            };
        };
        match capture.extent {
            Extent::Unfinished => malformed("unfinished capture"),
            Extent::Position => Ok(Captured::Position(capture.start + 1)),
            Extent::Length(length) => Ok(Captured::Text(
                &self.text[capture.start..capture.start + length],
            )),
        }
    }

    fn values(&self, whole: Option<(usize, usize)>) -> Step<Vec<LuaValue>> {
        let count = match whole {
            Some(_) => self.captures.len().max(1),
            None => self.captures.len(),
        };
        let (start, end) = whole.unwrap_or_default();
        (0..count)
            .map(|index| self.capture(index, start, end)?.value(self.budget.lua))
            .collect()
    }
}

enum Captured<'a> {
    Text(&'a [u8]),
    Position(usize),
}

impl Captured<'_> {
    fn value(&self, lua: &Lua) -> Step<LuaValue> {
        Ok(match self {
            Self::Text(text) => LuaValue::String(lua.create_string(text)?),
            Self::Position(position) => LuaValue::Integer(*position as i64),
        })
    }
}

fn first_index(init: Option<i64>, length: usize) -> Option<usize> {
    let init = init.unwrap_or(1);
    let start = match init {
        1.. => usize::try_from(init - 1).unwrap_or(usize::MAX),
        0 => 0,
        _ => length.saturating_sub(usize::try_from(init.unsigned_abs()).unwrap_or(usize::MAX)),
    };
    (start <= length).then_some(start)
}

fn plain_find(
    text: &[u8],
    wanted: &[u8],
    from: usize,
    budget: &mut Budget<'_>,
) -> Step<Option<usize>> {
    if wanted.is_empty() {
        return Ok(Some(from));
    }
    let mut start = from;
    while start + wanted.len() <= text.len() {
        let same = text[start..]
            .iter()
            .zip(wanted)
            .take_while(|(one, other)| one == other)
            .count();
        budget.spend(same + 1)?;
        if same == wanted.len() {
            return Ok(Some(start));
        }
        start += 1;
    }
    Ok(None)
}

fn split_anchor(pattern: &[u8]) -> (bool, &[u8]) {
    match pattern.strip_prefix(b"^") {
        Some(rest) => (true, rest),
        None => (false, pattern),
    }
}

fn search(
    lua: &Lua,
    text: &[u8],
    pattern: &[u8],
    init: Option<i64>,
    plain: Option<bool>,
) -> Step<Vec<LuaValue>> {
    let Some(from) = first_index(init, text.len()) else {
        return Ok(vec![LuaValue::Nil]);
    };
    let mut budget = Budget::new(lua);
    if let Some(plain) = plain
        && (plain || !pattern.iter().any(|byte| SPECIALS.contains(byte)))
    {
        return Ok(match plain_find(text, pattern, from, &mut budget)? {
            Some(start) => vec![
                LuaValue::Integer(start as i64 + 1),
                LuaValue::Integer((start + pattern.len()) as i64),
            ],
            None => vec![LuaValue::Nil],
        });
    }
    let (anchored, pattern) = split_anchor(pattern);
    let mut matcher = Matcher::new(text, pattern, &mut budget);
    for start in from..=text.len() {
        if let Some(end) = matcher.matched_from(start)? {
            if plain.is_none() {
                return matcher.values(Some((start, end)));
            }
            let mut values = vec![
                LuaValue::Integer(start as i64 + 1),
                LuaValue::Integer(end as i64),
            ];
            values.extend(matcher.values(None)?);
            return Ok(values);
        }
        if anchored {
            break;
        }
    }
    Ok(vec![LuaValue::Nil])
}

struct Cursor {
    next: usize,
    last_end: Option<usize>,
}

impl Cursor {
    fn advance(&mut self, matcher: &mut Matcher<'_, '_>) -> Step<Option<(usize, usize)>> {
        while self.next <= matcher.text.len() {
            let start = self.next;
            if let Some(end) = matcher.matched_from(start)?
                && self.last_end != Some(end)
            {
                self.next = end;
                self.last_end = Some(end);
                return Ok(Some((start, end)));
            }
            self.next += 1;
        }
        Ok(None)
    }
}

fn gmatch(
    lua: &Lua,
    (text, pattern, init): (LuaString, LuaString, Option<i64>),
) -> mlua::Result<mlua::Function> {
    let length = text.as_bytes().len();
    let mut cursor = Cursor {
        next: first_index(init, length).unwrap_or(length + 1),
        last_end: None,
    };
    lua.create_function_mut(move |lua, _: MultiValue| {
        let (text, pattern) = (text.as_bytes(), pattern.as_bytes());
        let mut budget = Budget::new(lua);
        let mut matcher = Matcher::new(&text, &pattern, &mut budget);
        cursor
            .advance(&mut matcher)
            .and_then(|found| match found {
                Some(range) => matcher.values(Some(range)),
                None => Ok(vec![LuaValue::Nil]),
            })
            .map(MultiValue::from_vec)
            .map_err(|stop| raise(lua, stop))
    })
}

fn extend(result: &mut Vec<u8>, piece: &[u8], budget: &mut Budget<'_>) -> Step<()> {
    budget.spend(1 + piece.len() / BYTES_COPIED_PER_STEP)?;
    if result.len() + piece.len() > MAX_RESULT_BYTES || result.try_reserve(piece.len()).is_err() {
        return malformed("resulting string too large");
    }
    result.extend_from_slice(piece);
    Ok(())
}

fn expand(
    template: &[u8],
    matcher: &mut Matcher<'_, '_>,
    (start, end): (usize, usize),
    into: &mut Vec<u8>,
) -> Step<()> {
    let mut rest = template;
    while let Some(escape) = rest.iter().position(|byte| *byte == ESCAPE) {
        extend(into, &rest[..escape], matcher.budget)?;
        match rest.get(escape + 1) {
            Some(&ESCAPE) => extend(into, &[ESCAPE], matcher.budget)?,
            Some(b'0') => extend(into, &matcher.text[start..end], matcher.budget)?,
            Some(digit) if digit.is_ascii_digit() => {
                match matcher.capture(usize::from(digit - b'1'), start, end)? {
                    Captured::Text(text) => extend(into, text, matcher.budget)?,
                    Captured::Position(position) => {
                        extend(into, position.to_string().as_bytes(), matcher.budget)?;
                    }
                }
            }
            _ => return malformed("invalid use of '%' in replacement string"),
        }
        rest = &rest[escape + 2..];
    }
    extend(into, rest, matcher.budget)
}

fn replaced(
    lua: &Lua,
    text: &[u8],
    pattern: &[u8],
    replacement: &LuaValue,
    limit: Option<i64>,
) -> Step<(LuaString, i64)> {
    let template = match replacement {
        LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_) => {
            lua.coerce_string(replacement.clone())?
        }
        LuaValue::Table(_) | LuaValue::Function(_) => None,
        other => {
            return malformed(format!(
                "bad argument #3 to 'gsub' (string/function/table expected, got {})",
                other.type_name()
            ));
        }
    };
    let template = template.as_ref().map(|template| template.as_bytes());
    let (anchored, pattern) = split_anchor(pattern);
    let mut budget = Budget::new(lua);
    let mut matcher = Matcher::new(text, pattern, &mut budget);
    let mut result = Vec::new();
    let mut count = 0i64;
    let mut at = 0;
    let mut last_end = None;
    while limit.is_none_or(|limit| count < limit) {
        match matcher.matched_from(at)? {
            Some(end) if last_end != Some(end) => {
                count += 1;
                let range = (at, end);
                match (&template, replacement) {
                    (Some(template), _) => expand(template, &mut matcher, range, &mut result)?,
                    (None, replacement) => {
                        let value = match replacement {
                            LuaValue::Table(table) => {
                                let key = matcher.capture(0, at, end)?.value(lua)?;
                                table.get::<LuaValue>(key)?
                            }
                            LuaValue::Function(function) => {
                                function.call(MultiValue::from_vec(matcher.values(Some(range))?))?
                            }
                            _ => LuaValue::Nil,
                        };
                        match value {
                            LuaValue::Nil | LuaValue::Boolean(false) => {
                                extend(&mut result, &text[at..end], matcher.budget)?;
                            }
                            value @ (LuaValue::String(_)
                            | LuaValue::Integer(_)
                            | LuaValue::Number(_)) => {
                                if let Some(value) = lua.coerce_string(value)? {
                                    extend(&mut result, &value.as_bytes(), matcher.budget)?;
                                }
                            }
                            other => {
                                return malformed(format!(
                                    "invalid replacement value (a {})",
                                    other.type_name()
                                ));
                            }
                        }
                    }
                }
                at = end;
                last_end = Some(end);
            }
            _ if at < text.len() => {
                extend(&mut result, &text[at..=at], matcher.budget)?;
                at += 1;
            }
            _ => break,
        }
        if anchored {
            break;
        }
    }
    extend(&mut result, &text[at..], matcher.budget)?;
    Ok((lua.create_string(&result)?, count))
}

pub(crate) fn install(lua: &Lua, string: &Table) -> mlua::Result<()> {
    string.set(
        "find",
        lua.create_function(
            |lua, (text, pattern, init, plain): (LuaString, LuaString, Option<i64>, LuaValue)| {
                let plain = !matches!(plain, LuaValue::Nil | LuaValue::Boolean(false));
                search(
                    lua,
                    &text.as_bytes(),
                    &pattern.as_bytes(),
                    init,
                    Some(plain),
                )
                .map(MultiValue::from_vec)
                .map_err(|stop| raise(lua, stop))
            },
        )?,
    )?;
    string.set(
        "match",
        lua.create_function(
            |lua, (text, pattern, init): (LuaString, LuaString, Option<i64>)| {
                search(lua, &text.as_bytes(), &pattern.as_bytes(), init, None)
                    .map(Variadic::from_iter)
                    .map_err(|stop| raise(lua, stop))
            },
        )?,
    )?;
    string.set("gmatch", lua.create_function(gmatch)?)?;
    string.set(
        "gsub",
        lua.create_function(
            |lua,
             (text, pattern, replacement, limit): (
                LuaString,
                LuaString,
                LuaValue,
                Option<i64>,
            )| {
                replaced(
                    lua,
                    &text.as_bytes(),
                    &pattern.as_bytes(),
                    &replacement,
                    limit,
                )
                .map_err(|stop| raise(lua, stop))
            },
        )?,
    )
}
