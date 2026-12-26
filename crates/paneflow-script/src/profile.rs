use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue};

use crate::error::{halt_of, located};
use crate::options::{self, nil_and, one};
use crate::runtime::{Shared, shared};

pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(1);
const MAX_DEPTH: usize = 128;
const MAX_ROWS: usize = 10_000;
const MAX_CALLBACKS: usize = 1024;
const REPORTED_LINES: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Place {
    source: String,
    line: usize,
}

#[derive(Debug, Clone, Default)]
struct Weight {
    name: Option<String>,
    own: u64,
    total: u64,
}

struct Recording {
    interval: Duration,
    started: Duration,
    last: Duration,
    samples: u64,
    dropped: u64,
    functions: BTreeMap<Place, Weight>,
    lines: BTreeMap<Place, Weight>,
}

#[derive(Debug, Clone, Default)]
struct Calls {
    calls: u64,
    errors: u64,
    timeouts: u64,
    max: Duration,
    total: Duration,
}

#[derive(Default)]
pub(crate) struct Profile {
    recording: RefCell<Option<Recording>>,
    callbacks: RefCell<BTreeMap<String, Calls>>,
}

struct Frame {
    function: Place,
    name: Option<String>,
    line: Option<usize>,
}

fn stack(lua: &Lua) -> Vec<Frame> {
    let mut frames = Vec::new();
    for level in 0..MAX_DEPTH {
        let frame = lua.inspect_stack(level, |debug| {
            let source = debug.source();
            let shown = source.short_src.as_deref()?;
            if source.what == "C"
                || shown.starts_with(crate::error::INTERNAL_CHUNK)
                || shown.starts_with(crate::error::MLUA_CHUNK)
            {
                return None;
            }
            Some(Frame {
                function: Place {
                    source: shown.to_string(),
                    line: source.line_defined.unwrap_or(0),
                },
                name: if source.what == "main" {
                    Some("main chunk".to_string())
                } else {
                    debug.names().name.map(|name| name.into_owned())
                },
                line: debug.current_line(),
            })
        });
        match frame {
            Some(Some(frame)) => frames.push(frame),
            Some(None) => {}
            None => break,
        }
    }
    frames
}

fn credit(rows: &mut BTreeMap<Place, Weight>, place: Place, name: Option<&String>, own: bool) {
    if rows.len() >= MAX_ROWS && !rows.contains_key(&place) {
        return;
    }
    let row = rows.entry(place).or_default();
    row.total += 1;
    row.own += u64::from(own);
    if row.name.is_none() {
        row.name = name.cloned();
    }
}

impl Recording {
    fn sample(&mut self, lua: &Lua, now: Duration, slice_started: Duration) {
        let since = now.saturating_sub(self.last.max(slice_started));
        if since < self.interval {
            return;
        }
        self.last = now;
        let due = since.as_nanos() / self.interval.as_nanos().max(1);
        self.dropped += u64::try_from(due.saturating_sub(1)).unwrap_or(u64::MAX);
        let frames = stack(lua);
        if frames.is_empty() {
            return;
        }
        self.samples += 1;
        let mut functions = HashSet::new();
        let mut lines = HashSet::new();
        for (depth, frame) in frames.iter().enumerate() {
            if functions.insert(&frame.function) {
                credit(
                    &mut self.functions,
                    frame.function.clone(),
                    frame.name.as_ref(),
                    depth == 0,
                );
            }
            let Some(line) = frame.line else {
                continue;
            };
            let place = Place {
                source: frame.function.source.clone(),
                line,
            };
            if lines.insert(place.clone()) {
                credit(&mut self.lines, place, None, depth == 0);
            }
        }
    }
}

pub(crate) fn on_instructions(lua: &Lua, shared: &Shared) {
    let Ok(mut recording) = shared.profile.recording.try_borrow_mut() else {
        return;
    };
    if let Some(recording) = recording.as_mut() {
        recording.sample(
            lua,
            shared.executor.now(),
            shared.executor.slice_started().unwrap_or_default(),
        );
    }
}

pub(crate) fn place_of(function: &Function) -> String {
    let info = function.info();
    match (info.short_src, info.line_defined) {
        (Some(source), Some(line)) => format!("{source}:{line}"),
        _ => "?".to_string(),
    }
}

impl Profile {
    fn note(&self, callback: &str, change: impl FnOnce(&mut Calls)) {
        let mut callbacks = self.callbacks.borrow_mut();
        if callbacks.len() >= MAX_CALLBACKS && !callbacks.contains_key(callback) {
            return;
        }
        change(callbacks.entry(callback.to_string()).or_default());
    }

    pub(crate) fn record_callback(&self, callback: &str, ran: Duration, end: CallbackEnd) {
        self.note(callback, |calls| {
            calls.calls += 1;
            calls.total += ran;
            calls.max = calls.max.max(ran);
            match end {
                CallbackEnd::Returned => {}
                CallbackEnd::Raised => calls.errors += 1,
                CallbackEnd::TimedOut => calls.timeouts += 1,
            }
        });
    }

    pub(crate) fn callbacks_table(&self, lua: &Lua) -> mlua::Result<Table> {
        let mut rows: Vec<_> = self
            .callbacks
            .borrow()
            .iter()
            .map(|(name, calls)| (name.clone(), calls.clone()))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.1.total));
        let table = lua.create_table_with_capacity(rows.len(), 0)?;
        for (index, (name, calls)) in rows.into_iter().enumerate() {
            let row = lua.create_table()?;
            row.set("callback", name)?;
            row.set("calls", calls.calls)?;
            row.set("errors", calls.errors)?;
            row.set("timeouts", calls.timeouts)?;
            row.set("max", calls.max.as_secs_f64())?;
            row.set("total", calls.total.as_secs_f64())?;
            table.raw_set(index + 1, row)?;
        }
        table.set_metatable(Some(lua.array_metatable()))?;
        Ok(table)
    }
}

pub(crate) enum CallbackEnd {
    Returned,
    Raised,
    TimedOut,
}

pub(crate) struct Placed<F> {
    future: Pin<Box<F>>,
    shared: Rc<Shared>,
    place: String,
}

pub(crate) fn placed<F>(shared: &Rc<Shared>, place: String, future: F) -> Placed<F> {
    Placed {
        future: Box::pin(future),
        shared: shared.clone(),
        place,
    }
}

impl<F: Future> Future for Placed<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let place = self.place.clone();
        let outer = self.shared.running_place.replace(place);
        let polled = self.future.as_mut().poll(context);
        self.shared.running_place.replace(outer);
        polled
    }
}

pub(crate) struct Measured<F> {
    future: Pin<Box<F>>,
    shared: Rc<Shared>,
    callback: String,
    ran: Cell<Duration>,
    ended: bool,
}

pub(crate) fn measured<F>(shared: &Rc<Shared>, callback: String, future: F) -> Measured<F> {
    Measured {
        future: Box::pin(future),
        shared: shared.clone(),
        callback,
        ran: Cell::new(Duration::ZERO),
        ended: false,
    }
}

impl<F> Measured<F> {
    fn end(&mut self, end: CallbackEnd) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        self.shared
            .profile
            .record_callback(&self.callback, self.ran.get(), end);
    }
}

impl<T, F: Future<Output = mlua::Result<T>>> Future for Measured<F> {
    type Output = mlua::Result<T>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let started = self.shared.executor.now();
        let polled = self.future.as_mut().poll(context);
        let ran = self.shared.executor.now().saturating_sub(started);
        self.ran.set(self.ran.get() + ran);
        if let Poll::Ready(result) = &polled {
            let end = match result {
                Ok(_) => CallbackEnd::Returned,
                Err(error) if halt_of(error).is_some() => CallbackEnd::Returned,
                Err(_) if crate::config::expired_limit(&self.shared).is_some() => {
                    CallbackEnd::TimedOut
                }
                Err(_) => CallbackEnd::Raised,
            };
            self.end(end);
        }
        polled
    }
}

impl<F> Drop for Measured<F> {
    fn drop(&mut self) {
        self.end(CallbackEnd::TimedOut);
    }
}

struct Row {
    place: Place,
    weight: Weight,
}

fn heaviest(rows: BTreeMap<Place, Weight>) -> Vec<Row> {
    let mut rows: Vec<Row> = rows
        .into_iter()
        .map(|(place, weight)| Row { place, weight })
        .collect();
    rows.sort_by(|left, right| {
        (right.weight.own, right.weight.total).cmp(&(left.weight.own, left.weight.total))
    });
    rows
}

fn rows_table(lua: &Lua, rows: &[Row], interval: Duration, named: bool) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(rows.len(), 0)?;
    for (index, row) in rows.iter().enumerate() {
        let entry = lua.create_table()?;
        if named {
            entry.set("name", row.weight.name.as_deref())?;
        }
        entry.set("source", row.place.source.as_str())?;
        entry.set("line", row.place.line)?;
        entry.set("self", seconds(row.weight.own, interval))?;
        entry.set("total", seconds(row.weight.total, interval))?;
        table.raw_set(index + 1, entry)?;
    }
    table.set_metatable(Some(lua.array_metatable()))?;
    Ok(table)
}

fn seconds(samples: u64, interval: Duration) -> f64 {
    samples as f64 * interval.as_secs_f64()
}

fn summary(recording: &Recording, duration: Duration, lines: &[Row]) -> String {
    let mut text = format!(
        "{} samples in {:.2} s, each for {} ms",
        recording.samples,
        duration.as_secs_f64(),
        recording.interval.as_secs_f64() * 1000.0
    );
    for row in lines.iter().take(REPORTED_LINES) {
        let share = row.weight.own as f64 * 100.0 / recording.samples.max(1) as f64;
        text.push_str(&format!(
            "\n{share:5.1}% {:8.1} ms  {}:{}",
            seconds(row.weight.own, recording.interval) * 1000.0,
            row.place.source,
            row.place.line
        ));
    }
    if lines.len() > REPORTED_LINES {
        text.push_str(&format!(
            "\nand {} more lines",
            lines.len() - REPORTED_LINES
        ));
    }
    text
}

fn start(lua: &Lua, given: LuaValue) -> mlua::Result<bool> {
    const WHAT: &str = "paneflow.profile.start";
    let given = options::table(lua, WHAT, given, &["interval"])?;
    let interval = match given.map(|given| given.get::<LuaValue>("interval")) {
        None => DEFAULT_INTERVAL,
        Some(interval) => match interval? {
            LuaValue::Nil => DEFAULT_INTERVAL,
            LuaValue::Integer(whole) => crate::timers::duration(lua, WHAT, whole as f64)?,
            LuaValue::Number(number) => crate::timers::duration(lua, WHAT, number)?,
            other => {
                return Err(located(
                    lua,
                    format!(
                        "{WHAT}: interval must be a number of seconds, not a {}",
                        other.type_name()
                    ),
                ));
            }
        },
    };
    if interval.is_zero() {
        return Err(located(
            lua,
            format!("{WHAT}: the interval must be more than 0 seconds"),
        ));
    }
    let shared = shared(lua)?;
    let mut recording = shared.profile.recording.borrow_mut();
    if recording.is_some() {
        return Err(located(
            lua,
            format!(
                "{WHAT}: a profile is already running; end it with paneflow.profile.stop first"
            ),
        ));
    }
    let now = shared.executor.now();
    *recording = Some(Recording {
        interval,
        started: now,
        last: now,
        samples: 0,
        dropped: 0,
        functions: BTreeMap::new(),
        lines: BTreeMap::new(),
    });
    Ok(true)
}

fn stop(lua: &Lua, (): ()) -> mlua::Result<MultiValue> {
    let shared = shared(lua)?;
    let Some(mut recording) = shared.profile.recording.borrow_mut().take() else {
        return nil_and(lua, "no profile is running");
    };
    let duration = shared.executor.now().saturating_sub(recording.started);
    let functions = heaviest(std::mem::take(&mut recording.functions));
    let lines = heaviest(std::mem::take(&mut recording.lines));
    let table = lua.create_table()?;
    table.set("duration", duration.as_secs_f64())?;
    table.set("interval", recording.interval.as_secs_f64())?;
    table.set("samples", recording.samples)?;
    table.set("dropped", recording.dropped)?;
    table.set(
        "functions",
        rows_table(lua, &functions, recording.interval, true)?,
    )?;
    table.set("lines", rows_table(lua, &lines, recording.interval, false)?)?;
    let text = summary(&recording, duration, &lines);
    let metatable = lua.create_table()?;
    metatable.set(
        "__tostring",
        lua.create_function(move |_, _: LuaValue| Ok(text.clone()))?,
    )?;
    table.set_metatable(Some(metatable))?;
    Ok(one(LuaValue::Table(table)))
}

fn callbacks(lua: &Lua, (): ()) -> mlua::Result<Table> {
    shared(lua)?.profile.callbacks_table(lua)
}

fn time_left(lua: &Lua, (): ()) -> mlua::Result<Option<f64>> {
    let shared = shared(lua)?;
    let limit = crate::config::current_deadline(&shared).or(shared.expires_at.get());
    Ok(limit.map(|limit| limit.saturating_sub(shared.executor.now()).as_secs_f64()))
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    let table = lua.create_table()?;
    table.set("start", lua.create_function(start)?)?;
    table.set("stop", lua.create_function(stop)?)?;
    table.set("callbacks", lua.create_function(callbacks)?)?;
    paneflow.set("profile", table)?;
    paneflow.set("time_left", lua.create_function(time_left)?)
}
