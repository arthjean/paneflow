use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use mlua::{Function, Table, UserData, UserDataMethods, Value as LuaValue};
use paneflow_plugin::protocol::{
    BlockCreate, Channel, Closed, EndCode, Packet, StreamEvent, TerminalEvent, TerminalOpen,
    TerminalSize,
};
use paneflow_plugin::{Block, Context};
use serde_json::{Map, Value, json};

use super::frame::{ENTER, Frame, LEAVE};
use super::vm::{Failure, Source, Vm};

const CALL: Duration = Duration::from_secs(1);
const DRAW: Duration = Duration::from_millis(250);
const MAX_TIMEOUTS: u8 = 3;
const REQUEST_WAIT: Duration = Duration::from_secs(11);
const MAILBOX: usize = 64;

type Reply<T> = SyncSender<Result<T, String>>;

enum Request {
    Method(String, Map<String, Value>, Option<Value>, Reply<Value>),
    Event(Value),
    Save(PathBuf, Reply<()>),
    Attach(TerminalOpen, Channel),
    Packet(u64, Packet),
    Detach(u64),
    Stop,
}

pub(super) struct Proxy {
    queue: SyncSender<Request>,
}

impl Proxy {
    pub fn start(
        source: Source,
        settings: Value,
        block: BlockCreate,
        context: Context,
    ) -> Result<Self, String> {
        let (queue, messages) = mpsc::sync_channel(MAILBOX);
        let (ready, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("paneflow-lua-surface".into())
            .spawn(move || match Actor::new(source, settings, block, context) {
                Ok(mut actor) => {
                    if ready.send(Ok(())).is_ok() {
                        actor.run(&messages);
                    }
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            })
            .map_err(|error| error.to_string())?;
        result
            .recv_timeout(REQUEST_WAIT)
            .map_err(|_| "the Lua surface did not start".to_string())??;
        Ok(Self { queue })
    }

    fn request<T>(&self, build: impl FnOnce(Reply<T>) -> Request) -> Result<T, String> {
        let (reply, result) = mpsc::sync_channel(1);
        self.queue
            .try_send(build(reply))
            .map_err(|error| error.to_string())?;
        result
            .recv_timeout(REQUEST_WAIT)
            .map_err(|_| "the Lua surface did not answer".to_string())?
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.queue.try_send(Request::Stop);
    }
}

impl Block for Proxy {
    fn call_with_caller(
        &self,
        method: &str,
        args: Map<String, Value>,
        caller: Option<Value>,
    ) -> Result<Value, String> {
        self.request(|reply| Request::Method(method.into(), args, caller, reply))
    }

    fn event(&self, event: Value) {
        let _ = self.queue.try_send(Request::Event(event));
    }

    fn snapshot(&self, directory: &Path) -> Result<(), String> {
        self.request(|reply| Request::Save(directory.to_path_buf(), reply))
    }

    fn terminal(&self, open: TerminalOpen, mut channel: Channel) -> io::Result<()> {
        let id = open.key.header.stream_id;
        self.queue
            .send(Request::Attach(open, channel.try_clone()?))
            .map_err(io::Error::other)?;
        let result = (|| {
            while let Some(packet) = channel.recv()? {
                self.queue
                    .send(Request::Packet(id, packet))
                    .map_err(io::Error::other)?;
            }
            Ok(())
        })();
        let _ = self.queue.try_send(Request::Detach(id));
        result
    }
}

struct Window {
    id: u64,
    size: TerminalSize,
    channel: Channel,
    sent: u64,
    ended: bool,
}

impl Window {
    fn bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        for chunk in bytes.chunks(64 * 1024) {
            self.channel.bytes(chunk)?;
            self.sent += chunk.len() as u64;
        }
        Ok(())
    }

    fn end(&mut self, failure: Option<String>) {
        if self.ended {
            return;
        }
        self.ended = true;
        let _ = self.bytes(LEAVE);
        let code = if failure.is_some() {
            EndCode::Internal
        } else {
            EndCode::Ok
        };
        let _ = self.channel.event(&StreamEvent::Closed(Closed {
            code,
            count: self.sent,
            message: failure,
            terminal_result: None,
        }));
        self.channel.close();
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.end(None);
    }
}

struct Timer {
    due: Instant,
    repeat: Option<Duration>,
    call: Function,
    stopped: Rc<Cell<bool>>,
}

struct TimerHandle(Rc<Cell<bool>>);

impl UserData for TimerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("stop", |_, timer, ()| {
            timer.0.set(true);
            Ok(())
        });
    }
}

#[derive(Default)]
struct Pending {
    redraw: bool,
    close: bool,
    title: Option<String>,
    timers: Vec<Timer>,
}

struct Actor {
    vm: Vm,
    spec: Table,
    this: Table,
    pending: Rc<RefCell<Pending>>,
    window: Option<Window>,
    context: Context,
    timeouts: u8,
    faulted: bool,
}

impl Actor {
    fn new(
        source: Source,
        settings: Value,
        block: BlockCreate,
        context: Context,
    ) -> Result<Self, String> {
        let vm = Vm::load(source, &settings)?;
        let spec: Table = vm
            .surfaces
            .raw_get(block.creator.as_str())
            .map_err(|error| error.to_string())?;
        let this = vm.lua.create_table().map_err(|error| error.to_string())?;
        this.set("id", block.block_id)
            .map_err(|error| error.to_string())?;
        let restored = match &block.dir {
            Some(folder) => {
                let file = folder.join("state.json");
                match std::fs::read(&file) {
                    Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                        .map_err(|error| format!("{}: {error}", file.display()))?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => json!({}),
                    Err(error) => return Err(format!("{}: {error}", file.display())),
                }
            }
            None => json!({}),
        };
        this.set(
            "state",
            crate::json::to_lua(&vm.lua, &restored).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        this.set(
            "cache",
            vm.lua.create_table().map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        this.set(
            "options",
            crate::json::to_lua(&vm.lua, &Value::Object(block.options))
                .map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let pending = Rc::new(RefCell::new(Pending::default()));
        methods(&vm, &this, &pending, &context).map_err(|error| error.to_string())?;
        let mut actor = Self {
            vm,
            spec,
            this,
            pending,
            window: None,
            context,
            timeouts: 0,
            faulted: false,
        };
        let starting =
            crate::json::to_lua(&actor.vm.lua, &json!({"restored": block.dir.is_some()}))
                .map_err(|error| error.to_string())?;
        let created = actor.callback("create", starting)?;
        if block.dir.is_none()
            && let LuaValue::Table(state) = created
        {
            actor
                .this
                .set("state", state)
                .map_err(|error| error.to_string())?;
        }
        Ok(actor)
    }

    fn run(&mut self, messages: &Receiver<Request>) {
        loop {
            self.run_timers();
            self.redraw();
            if self.window.is_some() && self.pending.borrow().redraw && !self.faulted {
                continue;
            }
            let next = self
                .pending
                .borrow()
                .timers
                .iter()
                .filter(|timer| !timer.stopped.get())
                .map(|timer| timer.due)
                .min();
            let message = match next {
                Some(next) => messages.recv_timeout(next.saturating_duration_since(Instant::now())),
                None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Request::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    if !self.faulted {
                        let _ = self.callback("close", LuaValue::Nil);
                    }
                    return;
                }
                Ok(request) => self.handle(request),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Method(name, args, caller, reply) => {
                let result = self.method(&name, args, caller);
                let _ = reply.send(result);
            }
            Request::Save(dir, reply) => {
                let _ = reply.send(self.save(&dir));
            }
            Request::Event(event) if !self.faulted => {
                if let Some(name) = event["type"].as_str() {
                    self.event(name, &event["payload"]);
                }
            }
            Request::Attach(open, channel) if !self.faulted => {
                self.vm
                    .dark
                    .set(open.theme.as_ref().is_none_or(|theme| theme.dark));
                let mut window = Window {
                    id: open.key.header.stream_id,
                    size: open.size,
                    channel,
                    sent: 0,
                    ended: false,
                };
                if window.bytes(ENTER).is_ok() {
                    self.window = Some(window);
                    self.pending.borrow_mut().redraw = true;
                }
            }
            Request::Packet(id, packet)
                if self.window.as_ref().is_some_and(|window| window.id == id) && !self.faulted =>
            {
                self.packet(packet);
            }
            Request::Detach(id) if self.window.as_ref().is_some_and(|window| window.id == id) => {
                self.window = None;
            }
            _ => {}
        }
    }

    fn complete<T>(&mut self, result: Result<T, Failure>) -> Result<T, String> {
        match result {
            Ok(value) => {
                self.timeouts = 0;
                Ok(value)
            }
            Err(error) => {
                if error.timed_out {
                    self.timeouts = self.timeouts.saturating_add(1);
                }
                if !error.timed_out || self.timeouts >= MAX_TIMEOUTS {
                    self.faulted = true;
                    let _ = self.context.fault(error.message.clone());
                    if let Some(mut window) = self.window.take() {
                        window.end(Some(error.message.clone()));
                    }
                }
                Err(error.message)
            }
        }
    }

    fn callback(&mut self, name: &str, event: LuaValue) -> Result<LuaValue, String> {
        let function: Option<Function> =
            self.spec.raw_get(name).map_err(|error| error.to_string())?;
        match function {
            Some(function) => {
                let result = self
                    .vm
                    .call(CALL, || function.call((self.this.clone(), event)));
                self.complete(result)
            }
            None => Ok(LuaValue::Nil),
        }
    }

    fn method(
        &mut self,
        name: &str,
        args: Map<String, Value>,
        caller: Option<Value>,
    ) -> Result<Value, String> {
        if self.faulted {
            return Err("the Lua surface stopped".into());
        }
        let methods: Table = self
            .spec
            .raw_get("methods")
            .map_err(|error| error.to_string())?;
        let function = match methods.raw_get(name).map_err(|error| error.to_string())? {
            LuaValue::Function(method) => method,
            LuaValue::Table(method) => method
                .raw_get::<Function>("run")
                .map_err(|error| error.to_string())?,
            _ => return Err(format!("unknown Lua surface method {name}")),
        };
        let args = crate::json::to_lua(&self.vm.lua, &Value::Object(args))
            .map_err(|error| error.to_string())?;
        let caller = crate::json::to_lua(&self.vm.lua, &caller.unwrap_or(Value::Null))
            .map_err(|error| error.to_string())?;
        let result = self
            .vm
            .call(CALL, || function.call((self.this.clone(), args, caller)));
        let payload = self.complete(result)?;
        self.changed();
        crate::json::to_json(&self.vm.lua, &payload)
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let state = self
            .this
            .raw_get::<LuaValue>("state")
            .map_err(|error| error.to_string())?;
        let state = crate::json::to_json(&self.vm.lua, &state)?;
        let bytes = serde_json::to_vec(&state).map_err(|error| error.to_string())?;
        std::fs::write(dir.join("state.json"), bytes).map_err(|error| error.to_string())
    }

    fn event(&mut self, name: &str, payload: &Value) {
        let function = self
            .spec
            .raw_get::<Option<Table>>("on")
            .ok()
            .flatten()
            .and_then(|handlers| handlers.raw_get::<Option<Function>>(name).ok().flatten());
        let argument = match crate::json::to_lua(&self.vm.lua, payload) {
            Ok(value) => value,
            Err(_) => return,
        };
        if let Some(function) = function {
            let result = self
                .vm
                .call(CALL, || function.call::<()>((self.this.clone(), argument)));
            if self.complete(result).is_ok() {
                self.changed();
            }
        } else if name == "key" && self.callback(name, argument).is_ok() {
            self.changed();
        }
    }

    fn packet(&mut self, packet: Packet) {
        match packet {
            Packet::Bytes(bytes) => {
                for (event, payload) in input(&bytes) {
                    self.event(event, &payload);
                    if self.faulted {
                        break;
                    }
                }
            }
            Packet::Event(StreamEvent::Terminal(TerminalEvent::Resize(size))) => {
                if let Some(window) = self.window.as_mut() {
                    window.size = size;
                }
                self.event(
                    "resize",
                    &json!({"width": size.columns, "height": size.rows}),
                );
                self.pending.borrow_mut().redraw = true;
            }
            Packet::Event(StreamEvent::Terminal(TerminalEvent::Theme(theme))) => {
                self.vm.dark.set(theme.dark);
                self.event("theme", &json!(theme));
                self.pending.borrow_mut().redraw = true;
            }
            Packet::Event(StreamEvent::Terminal(TerminalEvent::Redraw)) => {
                self.pending.borrow_mut().redraw = true;
            }
            _ => {}
        }
    }

    fn changed(&self) {
        self.pending.borrow_mut().redraw = true;
        let _ = self.context.checkpoint();
    }

    fn run_timers(&mut self) {
        let now = Instant::now();
        let mut timers = std::mem::take(&mut self.pending.borrow_mut().timers);
        for mut timer in timers.drain(..) {
            if self.faulted || timer.stopped.get() {
                continue;
            }
            if now < timer.due {
                self.pending.borrow_mut().timers.push(timer);
                continue;
            }
            let result = self
                .vm
                .call(CALL, || timer.call.call::<()>(self.this.clone()));
            if self.complete(result).is_ok() {
                self.changed();
            }
            if let Some(after) = timer.repeat
                && !timer.stopped.get()
            {
                timer.due = Instant::now() + after;
                self.pending.borrow_mut().timers.push(timer);
            }
        }
    }

    fn redraw(&mut self) {
        if self.faulted {
            return;
        }
        if self.pending.borrow().close {
            self.window = None;
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if !std::mem::take(&mut self.pending.borrow_mut().redraw) {
            return;
        }
        let frame = Frame::new(window.size, self.vm.dark.get());
        let result = self
            .spec
            .raw_get::<Option<Function>>("draw")
            .and_then(|draw| {
                draw.ok_or_else(|| mlua::Error::runtime("the surface does not declare draw"))
            });
        let rendered = result
            .map_err(|error| Failure {
                message: error.to_string(),
                timed_out: false,
            })
            .and_then(|draw| {
                self.vm
                    .call(DRAW, || draw.call::<()>((self.this.clone(), frame.clone())))
            });
        if self.complete(rendered).is_err() {
            self.pending.borrow_mut().redraw = !self.faulted;
            return;
        }
        if let Some(window) = self.window.as_mut() {
            if let Some(title) = self.pending.borrow_mut().title.take() {
                let title: String = title.chars().filter(|ch| !ch.is_control()).collect();
                let _ = window.bytes(format!("\x1b]2;{title}\x1b\\").as_bytes());
            }
            if window.bytes(&frame.finish()).is_err() {
                self.window = None;
            }
        }
    }
}

fn methods(
    vm: &Vm,
    this: &Table,
    pending: &Rc<RefCell<Pending>>,
    context: &Context,
) -> mlua::Result<()> {
    let redraw = Rc::clone(pending);
    this.set(
        "redraw",
        vm.lua.create_function(move |_, _: Table| {
            redraw.borrow_mut().redraw = true;
            Ok(())
        })?,
    )?;
    let close = Rc::clone(pending);
    this.set(
        "close",
        vm.lua.create_function(move |_, _: Table| {
            close.borrow_mut().close = true;
            Ok(())
        })?,
    )?;
    let title = Rc::clone(pending);
    this.set(
        "set_title",
        vm.lua
            .create_function(move |_, (_, value): (Table, String)| {
                title.borrow_mut().title = Some(value);
                Ok(())
            })?,
    )?;
    let emit = context.clone();
    this.set(
        "emit",
        vm.lua
            .create_function(move |lua, (_, name, data): (Table, String, LuaValue)| {
                let data = crate::json::to_json(lua, &data).map_err(mlua::Error::runtime)?;
                emit.emit(&name, data).map_err(mlua::Error::external)
            })?,
    )?;
    for (name, repeat) in [("every", true), ("after", false)] {
        let pending = Rc::clone(pending);
        this.set(
            name,
            vm.lua
                .create_function(move |_, (_, delay, call): (Table, f64, Function)| {
                    if !delay.is_finite() || !(0.001..=86_400.0).contains(&delay) {
                        return Err(mlua::Error::runtime(
                            "a timer needs a positive delay in seconds",
                        ));
                    }
                    let delay = Duration::from_secs_f64(delay);
                    let stopped = Rc::new(Cell::new(false));
                    pending.borrow_mut().timers.push(Timer {
                        due: Instant::now() + delay,
                        repeat: repeat.then_some(delay),
                        call,
                        stopped: Rc::clone(&stopped),
                    });
                    Ok(TimerHandle(stopped))
                })?,
        )?;
    }
    Ok(())
}

fn input(bytes: &[u8]) -> Vec<(&'static str, Value)> {
    let text = String::from_utf8_lossy(bytes);
    if let Some(mouse) = text.strip_prefix("\x1b[<")
        && let Some(coordinates) = mouse.strip_suffix('M').or_else(|| mouse.strip_suffix('m'))
    {
        let coordinates: Vec<_> = coordinates
            .split(';')
            .filter_map(|part| part.parse::<u16>().ok())
            .collect();
        if let [button, x, y] = coordinates.as_slice() {
            let (kind, dy) = if button & 64 != 0 {
                ("wheel", if button & 1 == 0 { -1 } else { 1 })
            } else if mouse.ends_with('m') {
                ("release", 0)
            } else if button & 32 != 0 {
                ("move", 0)
            } else {
                ("press", 0)
            };
            let modifiers: Vec<_> = [(4, "shift"), (8, "alt"), (16, "control")]
                .into_iter()
                .filter_map(|(bit, name)| (button & bit != 0).then_some(name))
                .collect();
            let button = ["left", "middle", "right", "none"][usize::from(button & 3)];
            return vec![(
                "mouse",
                json!({"kind": kind, "button": button, "x": x, "y": y, "mods": modifiers.join("+"), "dy": dy}),
            )];
        }
    }
    if let Some(paste) = text
        .strip_prefix("\x1b[200~")
        .and_then(|text| text.strip_suffix("\x1b[201~"))
    {
        return vec![("paste", json!({"text": paste}))];
    }
    let key = match text.as_ref() {
        "\x1b[A" | "\x1bOA" => "up",
        "\x1b[B" | "\x1bOB" => "down",
        "\x1b[C" | "\x1bOC" => "right",
        "\x1b[D" | "\x1bOD" => "left",
        "\x1b[H" => "home",
        "\x1b[F" => "end",
        "\r" => "enter",
        "\t" => "tab",
        "\x7f" => "backspace",
        "\x1b" => "escape",
        "\x1b[I" => return vec![("focus", json!({"focused": true}))],
        "\x1b[O" => return vec![("focus", json!({"focused": false}))],
        other => {
            if other.starts_with('\x1b') {
                return Vec::new();
            }
            return other
                .chars()
                .filter(|ch| !ch.is_control())
                .map(|ch| {
                    (
                        "key",
                        json!({"key": ch.to_string(), "text": ch.to_string(), "mods": ""}),
                    )
                })
                .collect();
        }
    };
    vec![("key", json!({"key": key, "text": "", "mods": ""}))]
}
