use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

use base64::Engine as _;
use mlua::prelude::LuaThreadStatus;
use mlua::{Function, Table, Thread, UserData, UserDataMethods, Value as LuaValue};
use paneflow_plugin::protocol::{
    BlockCreate, Channel, Closed, EndCode, Packet, SURFACE_CALLBACK_WAIT as CALL, StreamEvent,
    TerminalEvent, TerminalOpen, TerminalSize,
};
use paneflow_plugin::{Acknowledgement, Block, CallScope, Context, SnapshotError};
use serde_json::{Map, Value, json};

use super::failure::Report;
use super::frame::{ENTER, Frame, LEAVE};
use super::vm::{Failure, ServerCall, Source, Vm, declared_method};
use super::widgets::Field;

const DRAW: Duration = Duration::from_millis(250);
const MAX_TIMEOUTS: u8 = 3;
const MOST_TIMERS: usize = 1024;
const REQUEST_WAIT: Duration = Duration::from_secs(11);
const PACKETS: usize = 64;

type Reply<T, E = String> = SyncSender<Result<T, E>>;

enum Request {
    Method(
        String,
        Map<String, Value>,
        Option<Value>,
        Option<CallScope>,
        Reply<Value>,
    ),
    Event(Value, Acknowledgement),
    Save(PathBuf, Reply<(), SnapshotError>),
    Attach(TerminalOpen, Channel),
    Packet(u64, Packet),
    Detach(u64),
    Wake,
}

pub(super) struct Proxy {
    queue: Sender<Request>,
    packets: SyncSender<()>,
    stop: SyncSender<Option<Reply<()>>>,
}

impl Proxy {
    pub fn start(
        source: Source,
        settings: Value,
        block: BlockCreate,
        context: Context,
    ) -> Result<Self, String> {
        let (queue, messages) = mpsc::channel();
        let (packets, room) = mpsc::sync_channel(PACKETS);
        let (stop, stops) = mpsc::sync_channel(1);
        let (ready, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("paneflow-lua-surface".into())
            .spawn(move || match Actor::new(source, settings, block, context) {
                Ok(mut actor) => {
                    if ready.send(Ok(())).is_ok() {
                        actor.run(&messages, &room, &stops);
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
        Ok(Self {
            queue,
            packets,
            stop,
        })
    }

    fn request<T, E: From<String>>(
        &self,
        build: impl FnOnce(Reply<T, E>) -> Request,
    ) -> Result<T, E> {
        let (reply, result) = mpsc::sync_channel(1);
        self.queue
            .send(build(reply))
            .map_err(|error| error.to_string())?;
        result
            .recv_timeout(REQUEST_WAIT)
            .map_err(|_| "the Lua surface did not answer".to_string())?
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.stop.try_send(None);
        let _ = self.queue.send(Request::Wake);
    }
}

impl Block for Proxy {
    fn call_with_scope(
        &self,
        method: &str,
        args: Map<String, Value>,
        caller: Option<Value>,
        scope: Option<CallScope>,
    ) -> Result<Value, String> {
        self.request(|reply| Request::Method(method.into(), args, caller, scope, reply))
    }

    fn receive(&self, event: Value, taken: Acknowledgement) {
        let _ = self.queue.send(Request::Event(event, taken));
    }

    fn snapshot(&self, directory: &Path) -> Result<(), SnapshotError> {
        self.request(|reply| Request::Save(directory.to_path_buf(), reply))
    }

    fn close(&self) -> Result<(), String> {
        let (reply, result) = mpsc::sync_channel(1);
        self.stop
            .try_send(Some(reply))
            .map_err(|error| error.to_string())?;
        let _ = self.queue.send(Request::Wake);
        result
            .recv_timeout(REQUEST_WAIT)
            .map_err(|_| "the Lua surface did not finish closing".to_string())?
    }

    fn terminal(&self, open: TerminalOpen, mut channel: Channel) -> io::Result<()> {
        let id = open.key.header.stream_id;
        self.queue
            .send(Request::Attach(open, channel.try_clone()?))
            .map_err(io::Error::other)?;
        let result = (|| {
            while let Some(packet) = channel.recv()? {
                self.packets.send(()).map_err(io::Error::other)?;
                self.queue
                    .send(Request::Packet(id, packet))
                    .map_err(io::Error::other)?;
            }
            Ok(())
        })();
        let _ = self.queue.send(Request::Detach(id));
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

#[derive(Clone)]
struct Timer {
    name: String,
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
    copy: Option<String>,
    prompt: Option<Prompt>,
    key_thread: Option<Thread>,
    timers: Vec<Timer>,
}

struct Prompt {
    title: String,
    field: Field,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Person,
    Block,
    Caller,
    Drawing,
}

impl Origin {
    fn of(event: &str) -> Self {
        match event {
            "key" | "mouse" | "paste" => Self::Person,
            _ => Self::Block,
        }
    }
}

struct Actor {
    vm: Vm,
    creator: String,
    block: String,
    spec: Table,
    this: Table,
    pending: Rc<RefCell<Pending>>,
    window: Option<Window>,
    context: Context,
    timeouts: BTreeMap<String, u8>,
    faulted: bool,
    failed: Option<Report>,
    undrawn: Option<Report>,
    waiting: Option<Thread>,
}

impl Actor {
    fn new(
        source: Source,
        settings: Value,
        block: BlockCreate,
        context: Context,
    ) -> Result<Self, String> {
        let vm = Vm::load(source, &settings, Some(context.clone()))?;
        let spec: Table = vm
            .surfaces
            .raw_get(block.creator.as_str())
            .map_err(|error| error.to_string())?;
        let this = vm.lua.create_table().map_err(|error| error.to_string())?;
        this.set("id", block.block_id.as_str())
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
            creator: block.creator,
            block: block.block_id,
            spec,
            this,
            pending,
            window: None,
            context,
            timeouts: BTreeMap::new(),
            faulted: false,
            failed: None,
            undrawn: None,
            waiting: None,
        };
        let starting =
            crate::json::to_lua(&actor.vm.lua, &json!({"restored": block.dir.is_some()}))
                .map_err(|error| error.to_string())?;
        let created = actor.callback("create", starting).inspect_err(|message| {
            let _ = actor.context.fault(message.clone());
        })?;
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

    fn run(
        &mut self,
        messages: &Receiver<Request>,
        room: &Receiver<()>,
        stops: &Receiver<Option<Reply<()>>>,
    ) {
        loop {
            if let Ok(reply) = stops.try_recv() {
                let result = self.finish();
                messages.try_iter().for_each(drop);
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                return;
            }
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
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.finish();
                    return;
                }
                Ok(request) => {
                    if matches!(request, Request::Packet(..)) {
                        let _ = room.try_recv();
                    }
                    self.handle(request);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        self.discard_prompt();
        let result = self.close_callback();
        self.window = None;
        result
    }

    fn close_callback(&self) -> Result<(), String> {
        if self.faulted {
            return Ok(());
        }
        let function: Option<Function> = self
            .spec
            .raw_get("close")
            .map_err(|error| error.to_string())?;
        if let Some(function) = function {
            self.vm
                .call("close", CALL, || {
                    function.call::<()>((self.this.clone(), LuaValue::Nil))
                })
                .map_err(|error| error.message)?;
        }
        Ok(())
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Method(name, args, caller, scope, reply) => {
                let result = self.method(&name, args, caller, scope);
                let _ = reply.send(result);
            }
            Request::Save(dir, reply) => {
                let _ = reply.send(self.save(&dir));
            }
            Request::Event(event, _taken) if !self.faulted => {
                if let Some(name) = event["type"].as_str() {
                    self.event(name, &event["payload"]);
                }
            }
            Request::Attach(open, channel) if !self.faulted => {
                self.discard_prompt();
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
                self.discard_prompt();
            }
            _ => {}
        }
    }

    fn discard_prompt(&mut self) {
        self.waiting = None;
        self.pending.borrow_mut().prompt = None;
    }

    fn complete<T>(
        &mut self,
        name: &str,
        origin: Origin,
        result: Result<T, Failure>,
    ) -> Result<T, String> {
        let failure = match result {
            Ok(value) => {
                self.timeouts.remove(name);
                match origin {
                    Origin::Person => self.failed = None,
                    Origin::Drawing => self.undrawn = None,
                    Origin::Block | Origin::Caller => {}
                }
                return Ok(value);
            }
            Err(failure) => failure,
        };
        let message = failure.message.clone();
        if failure.timed_out {
            let timeouts = self.timeouts.entry(name.to_owned()).or_default();
            *timeouts = timeouts.saturating_add(1);
            self.faulted = *timeouts >= MAX_TIMEOUTS;
        }
        let report = Report::new(name, failure);
        if origin != Origin::Drawing
            || self
                .undrawn
                .as_ref()
                .is_none_or(|known| known.message != report.message)
        {
            report.log(&self.creator, &self.block);
        }
        match origin {
            Origin::Drawing => self.undrawn = Some(report),
            Origin::Person | Origin::Block => {
                self.failed = Some(report);
                self.pending.borrow_mut().redraw = true;
            }
            Origin::Caller => {}
        }
        if self.faulted {
            let _ = self.context.fault(message.clone());
            if let Some(mut window) = self.window.take() {
                window.end(Some(message.clone()));
            }
        }
        Err(message)
    }

    fn callback(&mut self, name: &str, event: LuaValue) -> Result<LuaValue, String> {
        let function: Option<Function> =
            self.spec.raw_get(name).map_err(|error| error.to_string())?;
        match function {
            Some(function) => {
                let result = self
                    .vm
                    .call(name, CALL, || function.call((self.this.clone(), event)));
                self.complete(name, Origin::Block, result)
            }
            None => Ok(LuaValue::Nil),
        }
    }

    fn method(
        &mut self,
        name: &str,
        args: Map<String, Value>,
        caller: Option<Value>,
        scope: Option<CallScope>,
    ) -> Result<Value, String> {
        if self.faulted {
            return Err("the Lua surface stopped".into());
        }
        let methods: Table = self
            .spec
            .raw_get("methods")
            .map_err(|error| error.to_string())?;
        let function = declared_method(&methods, name)?;
        let args = crate::json::to_lua(&self.vm.lua, &Value::Object(args))
            .map_err(|error| error.to_string())?;
        let caller_value =
            crate::json::to_lua(&self.vm.lua, caller.as_ref().unwrap_or(&Value::Null))
                .map_err(|error| error.to_string())?;
        self.vm.set_server_call(scope.map(|scope| ServerCall {
            scope,
            context: self.context.clone(),
            methods,
            this: self.this.clone(),
            caller,
        }));
        let result = self.vm.call(name, CALL, || {
            function.call((self.this.clone(), args, caller_value))
        });
        self.vm.set_server_call(None);
        let payload = self.complete(name, Origin::Caller, result)?;
        self.changed();
        crate::json::to_json(&self.vm.lua, &payload)
    }

    fn save(&self, dir: &Path) -> Result<(), SnapshotError> {
        let state = self
            .this
            .raw_get::<LuaValue>("state")
            .map_err(|error| error.to_string())?;
        let state = crate::json::to_json(&self.vm.lua, &state)?;
        let bytes = serde_json::to_vec(&state).map_err(|error| error.to_string())?;
        Ok(std::fs::write(dir.join("state.json"), bytes)?)
    }

    fn event(&mut self, name: &str, payload: &Value) {
        if self.handle_prompt(name, payload) {
            return;
        }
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
        if name == "key" {
            let key = payload["key"].as_str().unwrap_or_default();
            let modifiers = payload["mods"].as_str().unwrap_or_default();
            let chord = if modifiers.is_empty() {
                key.to_owned()
            } else {
                format!("{modifiers}+{key}")
            };
            let binding = self
                .spec
                .raw_get::<Option<Table>>("keys")
                .ok()
                .flatten()
                .and_then(|keys| keys.raw_get::<Option<Function>>(chord).ok().flatten());
            let function = binding
                .or(function)
                .or_else(|| self.spec.raw_get("key").ok().flatten());
            if let Some(function) = function {
                let result = self.vm.lua.create_thread(function).map_err(Failure::from);
                if let Ok(thread) = self.complete(name, Origin::Block, result) {
                    self.resume_key(thread, (self.this.clone(), argument));
                }
            }
            return;
        }
        if let Some(function) = function {
            let result = self.vm.call(name, CALL, || {
                function.call::<()>((self.this.clone(), argument))
            });
            if self.complete(name, Origin::of(name), result).is_ok() {
                self.changed();
            }
        }
    }

    fn resume_key(&mut self, thread: Thread, args: impl mlua::IntoLuaMulti) {
        if self.window.is_some() {
            self.pending.borrow_mut().key_thread = Some(thread.clone());
        }
        let result = self.vm.call("key", CALL, || thread.resume::<()>(args));
        self.pending.borrow_mut().key_thread = None;
        if self.complete("key", Origin::Person, result).is_ok() {
            if thread.status() == LuaThreadStatus::Resumable
                && self.pending.borrow().prompt.is_some()
            {
                self.waiting = Some(thread);
            } else {
                self.pending.borrow_mut().prompt = None;
            }
            self.changed();
        } else {
            self.pending.borrow_mut().prompt = None;
        }
    }

    fn handle_prompt(&mut self, name: &str, payload: &Value) -> bool {
        let Some(thread) = self.waiting.take() else {
            return false;
        };
        let mut pending = self.pending.borrow_mut();
        let Some(prompt) = &mut pending.prompt else {
            return false;
        };
        let text = payload["text"].as_str();
        let answer = match name {
            "key" => match payload["key"].as_str() {
                Some("enter") => Some(Some(prompt.field.text().to_owned())),
                Some("escape") => Some(None),
                Some(key) => {
                    prompt.field.key(key, text);
                    None
                }
                None => None,
            },
            "paste" => {
                if let Some(text) = text {
                    prompt.field.insert(text);
                }
                None
            }
            _ => {
                self.waiting = Some(thread);
                return false;
            }
        };
        pending.redraw = true;
        if answer.is_some() {
            pending.prompt = None;
        }
        drop(pending);
        if let Some(answer) = answer {
            self.resume_key(thread, answer);
        } else {
            self.waiting = Some(thread);
        }
        true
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
        let due: Vec<Timer> = {
            let timers = &mut self.pending.borrow_mut().timers;
            timers.retain(|timer| !timer.stopped.get());
            timers
                .iter()
                .filter(|timer| timer.due <= now)
                .cloned()
                .collect()
        };
        for timer in due {
            if self.faulted {
                self.pending.borrow_mut().timers.clear();
                return;
            }
            if timer.stopped.get() {
                continue;
            }
            let kind = if timer.repeat.is_some() {
                "every"
            } else {
                "after"
            };
            let result = self
                .vm
                .call(kind, CALL, || timer.call.call::<()>(self.this.clone()));
            if self.complete(&timer.name, Origin::Block, result).is_ok() {
                self.changed();
            }
            match timer.repeat {
                Some(after) => {
                    let mut pending = self.pending.borrow_mut();
                    let same = |kept: &&mut Timer| Rc::ptr_eq(&kept.stopped, &timer.stopped);
                    if let Some(kept) = pending.timers.iter_mut().find(same) {
                        kept.due = Instant::now() + after;
                    }
                }
                None => timer.stopped.set(true),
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
        let Some(size) = self.window.as_ref().map(|window| window.size) else {
            return;
        };
        if !std::mem::take(&mut self.pending.borrow_mut().redraw) {
            return;
        }
        let mut frame = Frame::new(size, self.vm.dark.get());
        let result = self
            .spec
            .raw_get::<Option<Function>>("draw")
            .and_then(|draw| {
                draw.ok_or_else(|| mlua::Error::runtime("the surface does not declare draw"))
            });
        let rendered = result.map_err(Failure::from).and_then(|draw| {
            self.vm.call("draw", DRAW, || {
                draw.call::<()>((self.this.clone(), frame.clone()))
            })
        });
        let was_stopped = matches!(&rendered, Err(failure) if failure.timed_out);
        if self.complete("draw", Origin::Drawing, rendered).is_err() {
            if self.faulted {
                return;
            }
            self.pending.borrow_mut().redraw |= was_stopped;
        }
        if let Some(undrawn) = &self.undrawn {
            frame = Frame::new(size, self.vm.dark.get());
            frame.report_alone(self.failed.as_ref(), undrawn);
        } else if let Some(failed) = &self.failed {
            frame.report_below(failed);
        }
        if let Some(window) = self.window.as_mut() {
            if let Some(prompt) = &self.pending.borrow().prompt {
                frame.prompt(&prompt.title, prompt.field.text());
            }
            if let Some(copy) = self.pending.borrow_mut().copy.take() {
                let copy = base64::engine::general_purpose::STANDARD.encode(copy);
                let _ = window.bytes(format!("\x1b]52;c;{copy}\x1b\\").as_bytes());
            }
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
    let copy = Rc::clone(pending);
    this.set(
        "copy",
        vm.lua
            .create_function(move |_, (_, text): (Table, String)| {
                let mut copy = copy.borrow_mut();
                copy.copy = Some(text);
                copy.redraw = true;
                Ok(())
            })?,
    )?;
    let prompt = Rc::clone(pending);
    let prepare = vm
        .lua
        .create_function(move |lua, (_, spec): (Table, Table)| {
            let mut prompt = prompt.borrow_mut();
            let thread = lua.current_thread();
            if !prompt
                .key_thread
                .as_ref()
                .is_some_and(|allowed| allowed.to_pointer() == thread.to_pointer())
            {
                return Err(mlua::Error::runtime(
                    "input must run in a key callback of an attached surface",
                ));
            }
            let title = spec.raw_get::<Option<String>>("title")?.unwrap_or_default();
            let text = spec.raw_get::<Option<String>>("text")?.unwrap_or_default();
            prompt.prompt = Some(Prompt {
                title,
                field: Field::new(&text, usize::MAX),
            });
            Ok(())
        })?;
    let input: Function = vm.lua.load("local prepare, yield = ..., coroutine.yield; return function(self, spec) prepare(self, spec); return yield() end").call(prepare)?;
    this.set("input", input)?;
    for (name, repeat) in [("every", true), ("after", false)] {
        let pending = Rc::clone(pending);
        this.set(
            name,
            vm.lua
                .create_function(move |lua, (_, delay, call): (Table, f64, Function)| {
                    if !delay.is_finite() || !(0.001..=86_400.0).contains(&delay) {
                        return Err(mlua::Error::runtime(
                            "a timer needs a positive delay in seconds",
                        ));
                    }
                    let delay = Duration::from_secs_f64(delay);
                    let timers = &mut pending.borrow_mut().timers;
                    timers.retain(|timer| !timer.stopped.get());
                    if timers.len() >= MOST_TIMERS {
                        return Err(mlua::Error::runtime(format!(
                            "self:{name}: too many timers: a surface may have at most {MOST_TIMERS} at once"
                        )));
                    }
                    let stopped = Rc::new(Cell::new(false));
                    let place = crate::error::location(lua);
                    timers.push(Timer {
                        name: format!("timer made at {}", place.trim_end_matches(": ")),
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
    let mut pending = text.as_ref();
    let mut events = Vec::new();
    while let Some(first) = pending.chars().next() {
        if let Some(paste) = pending.strip_prefix("\x1b[200~") {
            let Some((paste, rest)) = paste.split_once("\x1b[201~") else {
                break;
            };
            events.push(("paste", json!({"text": paste})));
            pending = rest;
        } else if let Some(csi) = pending.strip_prefix("\x1b[") {
            let Some(end) = csi.bytes().position(|byte| (0x40..=0x7e).contains(&byte)) else {
                break;
            };
            let (sequence, rest) = csi.split_at(end + 1);
            events.extend(control_sequence(sequence));
            pending = rest;
        } else if let Some(ss3) = pending.strip_prefix("\x1bO") {
            let Some(code) = ss3.chars().next() else {
                break;
            };
            let (sequence, rest) = ss3.split_at(code.len_utf8());
            if code.is_ascii() {
                events.extend(control_sequence(sequence).filter(|(kind, _)| *kind == "key"));
            }
            pending = rest;
        } else if first == '\x1b'
            && let Some(ch) = pending[1..].chars().next().filter(|ch| !ch.is_control())
        {
            events.push((
                "key",
                json!({"key": ch.to_string(), "text": ch.to_string(), "mods": "alt"}),
            ));
            pending = &pending[1 + ch.len_utf8()..];
        } else {
            events.extend(character(first));
            pending = &pending[first.len_utf8()..];
        }
    }
    events
}

fn control_sequence(sequence: &str) -> Option<(&'static str, Value)> {
    if let Some(mouse) = sequence.strip_prefix('<')
        && let Some(coordinates) = mouse.strip_suffix('M').or_else(|| mouse.strip_suffix('m'))
    {
        let coordinates = coordinates
            .split(';')
            .map(str::parse::<u16>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if let [button, x, y] = coordinates.as_slice() {
            let (kind, dy) = if button & 64 != 0 {
                (
                    "wheel",
                    match button & 3 {
                        0 => -1,
                        1 => 1,
                        _ => 0,
                    },
                )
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
            let buttons = if button & 128 != 0 {
                ["eight", "nine", "ten", "eleven"]
            } else {
                ["left", "middle", "right", "none"]
            };
            let button = buttons[usize::from(button & 3)];
            return Some((
                "mouse",
                json!({"kind": kind, "button": button, "x": x, "y": y, "mods": modifiers.join("+"), "dy": dy}),
            ));
        }
    }
    if matches!(sequence, "I" | "O") {
        return Some(("focus", json!({"focused": sequence == "I"})));
    }
    let (params, command) = sequence.split_at(sequence.len().checked_sub(1)?);
    let (number, modifiers) = params.split_once(';').unwrap_or((params, "1"));
    let key = match (number, command) {
        (_, "A") => "up",
        (_, "B") => "down",
        (_, "C") => "right",
        (_, "D") => "left",
        (_, "H") | ("1" | "7", "~") => "home",
        (_, "F") | ("4" | "8", "~") => "end",
        ("2", "~") => "insert",
        ("3", "~") => "delete",
        ("5", "~") => "page_up",
        ("6", "~") => "page_down",
        _ => return None,
    };
    let mask = modifiers.parse::<u8>().ok()?.saturating_sub(1);
    let modifiers: Vec<_> = [(1, "shift"), (2, "alt"), (4, "control")]
        .into_iter()
        .filter_map(|(bit, name)| (mask & bit != 0).then_some(name))
        .collect();
    Some((
        "key",
        json!({"key": key, "text": "", "mods": modifiers.join("+")}),
    ))
}

fn character(ch: char) -> Option<(&'static str, Value)> {
    let (key, mods) = match ch {
        '\r' | '\n' => ("enter", ""),
        '\t' => ("tab", ""),
        '\u{7f}' => ("backspace", ""),
        '\x1b' => ("escape", ""),
        '\x01'..='\x1a' => {
            let key = char::from(b'a' + (ch as u8 - 1));
            return Some((
                "key",
                json!({"key": key.to_string(), "text": "", "mods": "control"}),
            ));
        }
        other if other.is_control() => return None,
        printable => {
            return Some((
                "key",
                json!({"key": printable.to_string(), "text": printable.to_string(), "mods": ""}),
            ));
        }
    };
    Some(("key", json!({"key": key, "text": "", "mods": mods})))
}
