use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::Endpoint;
use crate::data::{
    CLOSE_FAILED, CLOSE_GOING_AWAY, CLOSE_RECONNECT, CLOSE_STREAM_ENDED, CLOSE_SURFACE_CLOSED,
    CLOSE_UNAVAILABLE, DataLimits, Handshake, KEEPALIVE_TIMEOUT, LINGER_BYTES, MAX_STREAM_MESSAGE,
    OpenError, PROVIDER_CANCELED, PROVIDER_FAILED, RECONNECT_REQUIRED, RESUMED_ELSEWHERE, Reject,
    STILL_THERE, SURFACE_CLOSED, Ticket, Token, WELCOME_BYTES, Welcome, shake_hands,
};
use crate::silence::{Listening, StreamWatch, WatchStep};
use crate::transport::Peer;
use crate::ws::{Message, MessageRead, MessageReader, MessageWriter, WsError};

pub const BYTES_SUBPROTOCOL: &str = "paneflow.data.bytes.v1";
pub const SMALLEST_WINDOW: usize = 64 * 1024;
pub const LARGEST_WINDOW: usize = 1024 * 1024;
pub const SHARED_WINDOWS: usize = 64 * 1024 * 1024;
pub const CLOSE_POLICY: u16 = 4006;
pub const CLOSE_RESOURCE_EXHAUSTED: u16 = 4008;
const RECEIVED_BYTES: usize = 8;
const BLOCK: usize = 16 * 1024;
const UNPROVEN_TOKENS: usize = 8;
const WORTH_TELLING: u64 = 4 * 1024;
const FIRST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndCode {
    Ok,
    Aborted,
    SurfaceClosed,
    RefNotFound,
    SubprotocolNotSupported,
    ReconnectRequired,
    Policy,
    Internal,
    ResourceExhausted,
}

impl EndCode {
    pub const ALL: [Self; 9] = [
        Self::Ok,
        Self::Aborted,
        Self::SurfaceClosed,
        Self::RefNotFound,
        Self::SubprotocolNotSupported,
        Self::ReconnectRequired,
        Self::Policy,
        Self::Internal,
        Self::ResourceExhausted,
    ];

    pub const fn close_frame(self) -> (u16, &'static str) {
        match self {
            Self::Ok => (CLOSE_STREAM_ENDED, ""),
            Self::Aborted => (CLOSE_GOING_AWAY, PROVIDER_CANCELED),
            Self::SurfaceClosed => (CLOSE_SURFACE_CLOSED, SURFACE_CLOSED),
            Self::RefNotFound => (CLOSE_UNAVAILABLE, "data ref not found"),
            Self::SubprotocolNotSupported => (CLOSE_UNAVAILABLE, "data subprotocol not supported"),
            Self::ReconnectRequired => (CLOSE_RECONNECT, RECONNECT_REQUIRED),
            Self::Policy => (CLOSE_POLICY, "data stream broke a rule"),
            Self::Internal => (CLOSE_FAILED, PROVIDER_FAILED),
            Self::ResourceExhausted => (CLOSE_RESOURCE_EXHAUSTED, "data provider out of resources"),
        }
    }

    pub const fn meaning(self) -> &'static str {
        match self {
            Self::Ok => "The stream finished as intended.",
            Self::Aborted => "The stream was canceled before it finished.",
            Self::SurfaceClosed => "The surface closed. Do not open the stream again.",
            Self::RefNotFound => "The surface has no stream with this ref.",
            Self::SubprotocolNotSupported => {
                "The surface does not serve this ref with this subprotocol."
            }
            Self::ReconnectRequired => {
                "The stream cannot continue. Ask for a new ticket to start over."
            }
            Self::Policy => "The client broke a rule of the stream.",
            Self::Internal => "The server failed. Treat a code you do not know the same way.",
            Self::ResourceExhausted => {
                "The server ran out of something the stream needs, such as disk space."
            }
        }
    }

    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|name| name.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    fn of_close_frame(code: u16, reason: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|end| end.close_frame() == (code, reason))
            .or_else(|| {
                Self::ALL
                    .into_iter()
                    .find(|end| end.close_frame().0 == code)
            })
            .unwrap_or(Self::Internal)
    }
}

pub struct StreamMemory {
    limit: usize,
    granted: AtomicUsize,
}

impl Default for StreamMemory {
    fn default() -> Self {
        Self {
            limit: SHARED_WINDOWS,
            granted: AtomicUsize::new(0),
        }
    }
}

impl StreamMemory {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            granted: AtomicUsize::new(0),
        })
    }

    pub fn granted(&self) -> usize {
        self.granted.load(Ordering::Acquire)
    }

    fn take_up_to(&self, wanted: usize) -> usize {
        let mut taken = 0;
        let _ = self
            .granted
            .try_update(Ordering::AcqRel, Ordering::Acquire, |granted| {
                taken = wanted.min(self.limit.saturating_sub(granted));
                Some(granted + taken)
            });
        taken
    }

    fn give_back(&self, bytes: usize) {
        self.granted.fetch_sub(bytes, Ordering::AcqRel);
    }
}

pub struct ResumeTokens {
    issued: VecDeque<Token>,
}

impl ResumeTokens {
    pub fn starting_with(token: Token) -> Self {
        Self {
            issued: VecDeque::from([token]),
        }
    }

    pub fn accept(&self, token: &Token, newest_arrived: bool) -> bool {
        if newest_arrived {
            self.issued.back() == Some(token)
        } else {
            self.issued.contains(token)
        }
    }

    pub fn renew(&mut self, held_by_the_client: &Token) -> Token {
        while self
            .issued
            .front()
            .is_some_and(|token| token != held_by_the_client)
        {
            self.issued.pop_front();
        }
        if self.issued.len() == UNPROVEN_TOKENS {
            self.issued.remove(1);
        }
        let token = Token::random();
        self.issued.push_back(token);
        token
    }
}

#[derive(Default)]
struct Held {
    blocks: VecDeque<Vec<u8>>,
    skipped: usize,
    len: usize,
}

impl Held {
    fn append(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len();
        while !bytes.is_empty() {
            let room = match self.blocks.back() {
                Some(last) if last.len() < BLOCK => BLOCK - last.len(),
                _ => {
                    self.blocks.push_back(Vec::with_capacity(BLOCK));
                    BLOCK
                }
            };
            let (now, later) = bytes.split_at(room.min(bytes.len()));
            if let Some(last) = self.blocks.back_mut() {
                last.extend_from_slice(now);
            }
            bytes = later;
        }
    }

    fn discard(&mut self, count: usize) {
        self.len -= count;
        self.skipped += count;
        if self.len == 0 {
            *self = Self::default();
            return;
        }
        while self.skipped >= BLOCK {
            self.blocks.pop_front();
            self.skipped -= BLOCK;
        }
    }

    fn copy(&self, start: usize, count: usize, mut each: impl FnMut(&[u8])) {
        let mut position = self.skipped + start;
        let end = position + count;
        while position < end {
            let from = position % BLOCK;
            let to = BLOCK.min(from + end - position);
            each(&self.blocks[position / BLOCK][from..to]);
            position += to - from;
        }
    }

    fn take(&mut self, into: &mut [u8]) -> usize {
        let count = into.len().min(self.len);
        let mut filled = 0;
        self.copy(0, count, |piece| {
            into[filled..filled + piece.len()].copy_from_slice(piece);
            filled += piece.len();
        });
        self.discard(count);
        count
    }
}

fn small(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Flow {
    taken: u64,
    until: u64,
}

struct Input {
    held: Held,
    received: u64,
    promised: Flow,
    told: Option<Flow>,
    extra: usize,
    ended: bool,
    unwanted: bool,
}

struct Output {
    held: Held,
    taken: u64,
    position: u64,
    furthest: u64,
    limit: u64,
    extra: usize,
    ended: bool,
    told_end: bool,
}

impl Output {
    fn written(&self) -> u64 {
        self.taken + self.held.len as u64
    }
}

#[derive(Debug, Clone, Copy)]
struct End {
    code: EndCode,
    by_peer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnPing {
    NotDue,
    Due,
    SentBehind(usize),
}

struct State {
    epoch: u64,
    connected: bool,
    confirmed: bool,
    lost: Option<Instant>,
    reader_left: bool,
    pong: Option<Vec<u8>>,
    ping: OwnPing,
    heard: Instant,
    input: Input,
    output: Output,
    end: Option<End>,
    told_close: bool,
    owed_close: Option<u16>,
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Server,
    Client,
}

struct Core {
    side: Side,
    window: Duration,
    memory: Arc<StreamMemory>,
    state: Mutex<State>,
    changed: Condvar,
}

struct BrokenRule;

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Superseded,
    ReaderLeft,
    Pong(Vec<u8>),
    Ping,
    Flow(Flow),
    Bytes,
    OutputEnd,
    Close(u16, &'static str),
    Echo(u16),
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attached {
    pub epoch: u64,
    pub received: u64,
}

impl Core {
    fn new(side: Side, window: Duration, memory: &Arc<StreamMemory>) -> Arc<Self> {
        Arc::new(Self {
            side,
            window,
            memory: Arc::clone(memory),
            changed: Condvar::new(),
            state: Mutex::new(State {
                epoch: 0,
                connected: false,
                confirmed: false,
                lost: Some(Instant::now()),
                reader_left: false,
                pong: None,
                ping: OwnPing::NotDue,
                heard: Instant::now(),
                input: Input {
                    held: Held::default(),
                    received: 0,
                    promised: Flow {
                        taken: 0,
                        until: SMALLEST_WINDOW as u64,
                    },
                    told: None,
                    extra: 0,
                    ended: false,
                    unwanted: false,
                },
                output: Output {
                    held: Held::default(),
                    taken: 0,
                    position: 0,
                    furthest: 0,
                    limit: SMALLEST_WINDOW as u64,
                    extra: 0,
                    ended: false,
                    told_end: false,
                },
                end: None,
                told_close: false,
                owed_close: None,
                finished: false,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let Some(lost) = state.lost else {
            return self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        };
        let left = self.window.saturating_sub(lost.elapsed());
        if left.is_zero() {
            let mut state = state;
            self.expire(&mut state);
            return state;
        }
        self.changed
            .wait_timeout(state, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    fn expire(&self, state: &mut State) {
        state.finished = true;
        self.settle_end(state, EndCode::Aborted, true);
        self.changed.notify_all();
    }

    fn settle_end(&self, state: &mut State, code: EndCode, by_peer: bool) {
        if state.end.is_none() {
            state.end = Some(End { code, by_peer });
            if code == EndCode::Ok && !by_peer {
                state.output.ended = true;
            }
            if code == EndCode::Ok && by_peer {
                state.input.ended = true;
            }
            if !by_peer {
                self.refuse_input(state);
            }
        }
        if by_peer || state.end.is_some_and(|end| end.code != EndCode::Ok) {
            self.drop_output(state);
        }
        self.shrink_input(state);
    }

    fn cut_short(&self, code: EndCode) {
        let mut state = self.state();
        if state.finished {
            return;
        }
        state.end = Some(End {
            code,
            by_peer: false,
        });
        self.refuse_input(&mut state);
        self.drop_output(&mut state);
        drop(state);
        self.changed.notify_all();
    }

    fn drop_output(&self, state: &mut State) {
        let output = &mut state.output;
        output.taken = output.written();
        output.held = Held::default();
        self.memory.give_back(std::mem::take(&mut output.extra));
    }

    fn refuse_input(&self, state: &mut State) {
        let input = &mut state.input;
        input.unwanted = true;
        let dropped = input.held.len;
        input.held = Held::default();
        self.input_taken(state, dropped);
    }

    fn shrink_input(&self, state: &mut State) {
        let input = &mut state.input;
        if input.ended || input.unwanted || state.end.is_some() {
            let kept = input
                .extra
                .min(input.held.len.saturating_sub(SMALLEST_WINDOW));
            self.memory
                .give_back(std::mem::replace(&mut input.extra, kept) - kept);
        }
    }

    fn input_taken(&self, state: &mut State, count: usize) {
        let input = &mut state.input;
        input.promised.taken += count as u64;
        if input.ended || input.unwanted || state.end.is_some() {
            input.promised.until = input
                .promised
                .until
                .max(input.promised.taken + SMALLEST_WINDOW as u64);
            self.shrink_input(state);
            return;
        }
        let room = LARGEST_WINDOW - SMALLEST_WINDOW - input.extra;
        input.extra += self.memory.take_up_to(count.min(room));
        input.promised.until = input.promised.taken + (SMALLEST_WINDOW + input.extra) as u64;
    }

    fn ended_error(end: End) -> io::Error {
        io::Error::new(io::ErrorKind::ConnectionAborted, end.code.meaning())
    }

    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut state = self.state();
        loop {
            if let Some(end) = state.end.filter(|end| !end.by_peer) {
                return Err(Self::ended_error(end));
            }
            if state.input.held.len > 0 {
                let count = state.input.held.take(buffer);
                self.input_taken(&mut state, count);
                drop(state);
                self.changed.notify_all();
                return Ok(count);
            }
            if state.input.ended || state.input.unwanted {
                return Ok(0);
            }
            if let Some(end) = state.end {
                return Err(Self::ended_error(end));
            }
            state = self.wait(state);
        }
    }

    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let mut state = self.state();
        loop {
            if let Some(end) = state.end {
                return Err(Self::ended_error(end));
            }
            if state.output.ended {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "this side of the stream is already closed",
                ));
            }
            let output = &mut state.output;
            let allowed = SMALLEST_WINDOW + output.extra;
            let mut room = allowed - output.held.len;
            if room < bytes.len() {
                let more = (bytes.len() - room).min(LARGEST_WINDOW - allowed);
                let granted = self.memory.take_up_to(more);
                output.extra += granted;
                room += granted;
            }
            if room > 0 {
                let count = room.min(bytes.len());
                output.held.append(&bytes[..count]);
                drop(state);
                self.changed.notify_all();
                return Ok(count);
            }
            state = self.wait(state);
        }
    }

    fn finish_output(&self) {
        self.state().output.ended = true;
        self.changed.notify_all();
    }

    fn stop_reading(&self) {
        self.refuse_input(&mut self.state());
        self.changed.notify_all();
    }

    fn end(&self, code: EndCode) {
        self.settle_end(&mut self.state(), code, false);
        self.changed.notify_all();
    }

    fn attach(&self, peer_received: u64) -> Result<Attached, Reject> {
        let mut state = self.state();
        if state.finished {
            return Err(Reject::Unknown);
        }
        if state
            .lost
            .is_some_and(|lost| state.epoch > 0 && lost.elapsed() > self.window)
        {
            self.expire(&mut state);
            return Err(Reject::Unknown);
        }
        let is_live = state.end.is_none_or(|end| end.code == EndCode::Ok);
        let output = &mut state.output;
        if peer_received > output.furthest {
            return Err(Reject::Malformed);
        }
        if is_live {
            if peer_received < output.taken {
                return Err(Reject::Unavailable);
            }
            output.position = peer_received;
        }
        output.told_end = false;
        state.epoch += 1;
        state.connected = true;
        state.confirmed = false;
        state.lost = None;
        state.reader_left = false;
        state.pong = None;
        state.ping = OwnPing::NotDue;
        state.heard = Instant::now();
        state.input.told = None;
        state.told_close = false;
        state.owed_close = None;
        let attached = Attached {
            epoch: state.epoch,
            received: state.input.received,
        };
        drop(state);
        self.changed.notify_all();
        Ok(attached)
    }

    fn detach(&self, epoch: u64) -> bool {
        let mut state = self.state();
        if state.epoch != epoch {
            return false;
        }
        if state.connected {
            state.connected = false;
            state.lost = Some(Instant::now());
        }
        drop(state);
        self.changed.notify_all();
        true
    }

    fn hear(&self, epoch: u64, message: Message) -> Result<(), BrokenRule> {
        let mut state = self.state();
        if state.epoch != epoch || !state.connected {
            return Ok(());
        }
        if !state.told_close {
            state.heard = Instant::now();
        }
        state.confirmed = true;
        match message {
            Message::Ping(payload) => state.pong = Some(payload),
            Message::Binary(bytes) if bytes.is_empty() => {
                state.input.ended = true;
                self.shrink_input(&mut state);
            }
            Message::Binary(bytes) => {
                if state
                    .end
                    .is_some_and(|end| end.by_peer || end.code != EndCode::Ok)
                {
                    return Ok(());
                }
                let input = &mut state.input;
                let received = input.received + bytes.len() as u64;
                if input.ended || received > input.promised.until {
                    return Err(BrokenRule);
                }
                input.received = received;
                if input.unwanted {
                    self.input_taken(&mut state, bytes.len());
                } else {
                    input.held.append(&bytes);
                }
            }
            Message::Text(text) => {
                let Ok(flow) = serde_json::from_str::<Flow>(&text) else {
                    return Ok(());
                };
                let aborted = state.end.is_some_and(|end| end.code != EndCode::Ok);
                let output = &mut state.output;
                if flow.taken > output.furthest {
                    return Err(BrokenRule);
                }
                output.limit = output.limit.max(flow.until);
                if !aborted && flow.taken > output.taken {
                    output.held.discard(small(flow.taken - output.taken));
                    output.taken = flow.taken;
                    output.position = output.position.max(flow.taken);
                    let kept = output
                        .extra
                        .min(output.held.len.saturating_sub(SMALLEST_WINDOW));
                    self.memory
                        .give_back(std::mem::replace(&mut output.extra, kept) - kept);
                }
            }
            Message::Pong(_) | Message::Close(_) => {}
        }
        drop(state);
        self.changed.notify_all();
        Ok(())
    }

    fn closed_by_peer(&self, epoch: u64, reason: Option<(u16, String)>) -> bool {
        let mut state = self.state();
        if state.epoch != epoch {
            return false;
        }
        state.confirmed = true;
        let (code, reason) = reason.unwrap_or((CLOSE_STREAM_ENDED, String::new()));
        let ends = match self.side {
            Side::Server if state.told_close => {
                state.finished = true;
                self.drop_output(&mut state);
                None
            }
            Side::Server => (code == CLOSE_STREAM_ENDED).then_some(EndCode::Aborted),
            Side::Client if code == CLOSE_GOING_AWAY && reason != PROVIDER_CANCELED => None,
            Side::Client => Some(EndCode::of_close_frame(code, &reason)),
        };
        if let Some(end) = ends {
            state.finished = true;
            self.settle_end(&mut state, end, true);
        }
        let owes_an_echo = !state.told_close;
        if owes_an_echo {
            state.owed_close = Some(code);
        }
        drop(state);
        self.changed.notify_all();
        owes_an_echo
    }

    fn ping_soon(&self, epoch: u64) {
        let mut state = self.state();
        if state.epoch == epoch && state.ping == OwnPing::NotDue {
            state.ping = OwnPing::Due;
            drop(state);
            self.changed.notify_all();
        }
    }

    fn ping_sent_behind(&self, epoch: u64) -> Option<usize> {
        let mut state = self.state();
        let OwnPing::SentBehind(bytes) = state.ping else {
            return None;
        };
        if state.epoch != epoch {
            return None;
        }
        state.ping = OwnPing::NotDue;
        Some(bytes)
    }

    fn reader_left(&self, epoch: u64) {
        let mut state = self.state();
        if state.epoch == epoch {
            state.reader_left = true;
            drop(state);
            self.changed.notify_all();
        }
    }

    fn next(&self, epoch: u64, buffer: &mut Vec<u8>, wait: Duration) -> Step {
        let deadline = Instant::now() + wait;
        let mut state = self.state();
        loop {
            if state.epoch != epoch {
                return Step::Superseded;
            }
            if let Some(step) = self.ready(&mut state, buffer) {
                return step;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Step::Idle;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn ready(&self, state: &mut State, buffer: &mut Vec<u8>) -> Option<Step> {
        if let Some(code) = state.owed_close.take() {
            return Some(Step::Echo(code));
        }
        let own_end = state.end.filter(|end| !end.by_peer).map(|end| end.code);
        let aborts = own_end.is_some_and(|end| end != EndCode::Ok || self.side == Side::Client);
        if state.reader_left && (state.told_close || !aborts) {
            return Some(Step::ReaderLeft);
        }
        if state.told_close {
            return None;
        }
        if let Some(payload) = state.pong.take() {
            return Some(Step::Pong(payload));
        }
        if state.ping == OwnPing::Due {
            let in_transit = state.output.position.saturating_sub(state.output.taken);
            state.ping = OwnPing::SentBehind(small(in_transit));
            return Some(Step::Ping);
        }
        if !aborts {
            if let Some(flow) = flow_to_tell(&state.input) {
                state.input.told = Some(flow);
                return Some(Step::Flow(flow));
            }
            let output = &mut state.output;
            let next = output.position.max(output.taken);
            let sendable = output.written().min(output.limit).saturating_sub(next);
            if sendable > 0 {
                let count = small(sendable).min(MAX_STREAM_MESSAGE);
                buffer.clear();
                output
                    .held
                    .copy(small(next - output.taken), count, |piece| {
                        buffer.extend_from_slice(piece);
                    });
                output.position = next + count as u64;
                output.furthest = output.furthest.max(output.position);
                return Some(Step::Bytes);
            }
            if output.written() > next {
                return None;
            }
            if output.ended && !output.told_end {
                output.told_end = true;
                return Some(Step::OutputEnd);
            }
        }
        let code = own_end?;
        state.told_close = true;
        state.heard = Instant::now();
        let (code, reason) = match self.side {
            Side::Server => code.close_frame(),
            Side::Client => EndCode::Ok.close_frame(),
        };
        Some(Step::Close(code, reason))
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        self.memory
            .give_back(state.input.extra + state.output.extra);
    }
}

fn flow_to_tell(input: &Input) -> Option<Flow> {
    let now = input.promised;
    let Some(told) = input.told else {
        return Some(now);
    };
    let window = now.until - now.taken;
    let took = now.taken - told.taken;
    if input.ended {
        let drained = input.held.len == 0 && took > 0;
        return (drained || took >= SMALLEST_WINDOW as u64 / 2).then_some(now);
    }
    let worth_it = now.until.saturating_sub(told.until) >= window / 2
        || (input.held.len == 0 && took >= WORTH_TELLING);
    worth_it.then_some(now)
}

pub struct ByteStream(Arc<Core>);

impl ByteStream {
    pub fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    pub fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let written = self.0.write(bytes)?;
            bytes = &bytes[written..];
        }
        Ok(())
    }

    pub fn finish_writing(&self) {
        self.0.finish_output();
    }

    pub fn stop_reading(&self) {
        self.0.stop_reading();
    }

    pub fn end(&self, code: EndCode) {
        self.0.end(code);
    }

    pub fn ended(&self) -> Option<EndCode> {
        self.0.state().end.map(|end| end.code)
    }

    pub fn wait_for_the_end(&self) -> EndCode {
        let mut state = self.0.state();
        loop {
            if let Some(end) = state.end {
                return end.code;
            }
            state = self.0.wait(state);
        }
    }
}

impl io::Read for &ByteStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl io::Write for &ByteStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ByteStream {
    fn drop(&mut self) {
        self.0.end(if std::thread::panicking() {
            EndCode::Internal
        } else {
            EndCode::Aborted
        });
    }
}

#[derive(Clone)]
pub struct StreamLink(Arc<Core>);

impl StreamLink {
    pub fn open(window: Duration, memory: &Arc<StreamMemory>) -> (Self, ByteStream) {
        let core = Core::new(Side::Server, window, memory);
        (Self(Arc::clone(&core)), ByteStream(core))
    }

    pub fn attach(&self, peer_received: u64) -> Result<Attached, Reject> {
        self.0.attach(peer_received)
    }

    pub fn detach(&self, epoch: u64) -> bool {
        self.0.detach(epoch)
    }

    pub fn end(&self, code: EndCode) {
        self.0.end(code);
    }

    pub fn cut_short(&self, code: EndCode) {
        self.0.cut_short(code);
    }

    pub fn is_newest_welcome_proven(&self) -> bool {
        self.0.state().confirmed
    }

    pub fn is_confirmed(&self) -> bool {
        let state = self.0.state();
        state.connected && state.confirmed
    }

    pub fn is_connected(&self) -> bool {
        self.0.state().connected
    }

    pub fn received(&self) -> u64 {
        self.0.state().input.received
    }

    pub fn held(&self) -> usize {
        let state = self.0.state();
        state.input.held.len + state.output.held.len
    }

    pub fn is_finished(&self) -> bool {
        let mut state = self.0.state();
        if state
            .lost
            .is_some_and(|lost| !state.finished && lost.elapsed() > self.0.window)
        {
            self.0.expire(&mut state);
        }
        state.finished
    }
}

pub trait Keeper: Send {
    fn must_end(&mut self) -> Option<EndCode>;

    fn left(&mut self, finished: bool);
}

pub struct BytesOpening {
    pub welcome: Welcome,
    pub link: StreamLink,
    pub attached: Attached,
    pub keeper: Box<dyn Keeper>,
}

struct Carrier<'a> {
    core: &'a Arc<Core>,
    epoch: u64,
    peer: &'a Peer,
    limits: &'a DataLimits,
}

impl Carrier<'_> {
    fn carry(
        &self,
        reader: MessageReader,
        writer: &mut MessageWriter,
        watch: Option<StreamWatch>,
        must_end: &mut dyn FnMut() -> Option<EndCode>,
    ) -> bool {
        let core = Arc::clone(self.core);
        let (epoch, limits) = (self.epoch, *self.limits);
        let read = std::thread::Builder::new()
            .name("paneflow-bytes-read".into())
            .spawn(move || {
                let mut reader = reader;
                let peer_may_still_send = receive(&core, epoch, &mut reader, watch, &limits);
                core.reader_left(epoch);
                if peer_may_still_send {
                    reader.discard(Instant::now() + limits.close_linger, LINGER_BYTES);
                }
            });
        writer.frames().keep_reader_after_failed_send();
        let lingers = read.is_ok() && self.pump(writer, must_end);
        if !lingers {
            self.peer.break_off();
        }
        if let Ok(read) = read {
            let _ = read.join();
        }
        self.peer.break_off();
        self.core.detach(self.epoch);
        self.core.state().finished
    }

    fn pump(
        &self,
        writer: &mut MessageWriter,
        must_end: &mut dyn FnMut() -> Option<EndCode>,
    ) -> bool {
        let limits = self.limits;
        let deadline = limits.write_deadline;
        let pings = self.core.side == Side::Server;
        let mut buffer = Vec::with_capacity(MAX_STREAM_MESSAGE);
        let mut next_ping = Instant::now() + limits.ping_interval;
        loop {
            if let Some(code) = must_end() {
                self.core.cut_short(code);
            }
            let (heard, told_close) = {
                let state = self.core.state();
                (state.heard, state.told_close)
            };
            let patience = if told_close {
                limits.pong_timeout
            } else {
                limits.ping_interval + limits.pong_timeout
            };
            if (pings || told_close) && heard.elapsed() > patience {
                if !told_close {
                    let _ = writer.close(CLOSE_GOING_AWAY, KEEPALIVE_TIMEOUT, deadline);
                }
                return false;
            }
            let now = Instant::now();
            if pings && !told_close && now >= next_ping {
                if writer.ping(b"paneflow", deadline).is_err() {
                    return false;
                }
                next_ping = now + limits.ping_interval;
            }
            let wait = if pings && !told_close {
                next_ping
                    .saturating_duration_since(now)
                    .min(limits.read_slice)
            } else {
                limits.read_slice
            };
            let sent = match self.core.next(self.epoch, &mut buffer, wait) {
                Step::Superseded => {
                    let _ = writer.close(CLOSE_GOING_AWAY, RESUMED_ELSEWHERE, deadline);
                    return false;
                }
                Step::ReaderLeft => return self.core.state().told_close,
                Step::Echo(code) => {
                    return writer.close(code, "", deadline).is_ok();
                }
                Step::Pong(payload) => writer.pong(&payload, deadline),
                Step::Ping => writer.ping(STILL_THERE, deadline),
                Step::Flow(flow) => serde_json::to_string(&flow)
                    .map_err(io::Error::from)
                    .and_then(|flow| writer.text(&flow, deadline)),
                Step::Bytes => {
                    if let Some(code) = must_end() {
                        self.core.cut_short(code);
                        continue;
                    }
                    writer.binary(&buffer, deadline)
                }
                Step::OutputEnd => writer.binary(&[], deadline),
                Step::Close(code, reason) => writer.close(code, reason, deadline),
                Step::Idle => Ok(()),
            };
            if sent.is_err() {
                return false;
            }
        }
    }
}

fn receive(
    core: &Core,
    epoch: u64,
    reader: &mut MessageReader,
    mut watch: Option<StreamWatch>,
    limits: &DataLimits,
) -> bool {
    loop {
        let slice = watch.as_ref().map_or(limits.read_slice, |watch| {
            limits.read_slice.min(watch.slice())
        });
        let listening = Listening::during(slice);
        match reader.read(MAX_STREAM_MESSAGE, Instant::now() + slice) {
            Ok(MessageRead::Message(Message::Close(reason))) => {
                return core.closed_by_peer(epoch, reason);
            }
            Ok(MessageRead::Message(message)) => {
                if core.hear(epoch, message).is_err() {
                    core.cut_short(EndCode::Policy);
                }
            }
            Ok(MessageRead::Idle) => {
                if core.state().epoch != epoch {
                    return false;
                }
                let received = reader.received_bytes();
                if let Some(watch) = &mut watch {
                    if let Some(in_transit) = core.ping_sent_behind(epoch) {
                        watch.pinged_behind(in_transit);
                    }
                    match watch.after_idle(received, &listening) {
                        WatchStep::Listen => {}
                        WatchStep::Ping => core.ping_soon(epoch),
                        WatchStep::Lost => return false,
                    }
                }
            }
            Ok(MessageRead::Eof) | Err(WsError::Io(_) | WsError::Truncated) => return false,
            Err(_) => {
                core.cut_short(EndCode::Policy);
                return true;
            }
        }
    }
}

pub(crate) fn serve(
    opening: BytesOpening,
    reader: MessageReader,
    mut writer: MessageWriter,
    peer: &Peer,
    limits: &DataLimits,
) {
    let BytesOpening {
        welcome,
        link,
        attached,
        mut keeper,
    } = opening;
    let mut greeting = welcome.encode().to_vec();
    greeting.extend_from_slice(&attached.received.to_le_bytes());
    let finished = if writer.binary(&greeting, limits.write_deadline).is_ok() {
        Carrier {
            core: &link.0,
            epoch: attached.epoch,
            peer,
            limits,
        }
        .carry(reader, &mut writer, None, &mut || keeper.must_end())
    } else {
        peer.break_off();
        link.detach(attached.epoch);
        false
    };
    keeper.left(finished);
}

static CLIENT_MEMORY: LazyLock<Arc<StreamMemory>> = LazyLock::new(Arc::default);

struct Client {
    core: Arc<Core>,
    endpoint: Endpoint,
    subprotocol: String,
    timeout: Duration,
    limits: DataLimits,
}

struct Greeted {
    socket: crate::client::Socket,
    token: Token,
    received: u64,
    window: Duration,
}

fn greet(
    endpoint: &Endpoint,
    subprotocol: &str,
    handshake: Handshake,
    timeout: Duration,
) -> Result<Greeted, OpenError> {
    let (socket, greeting) = shake_hands(endpoint, subprotocol, handshake, timeout)?;
    let malformed = || OpenError::Malformed(format!("{} byte WELCOME", greeting.len()));
    let (welcome, received) = greeting
        .split_at_checked(WELCOME_BYTES)
        .ok_or_else(malformed)?;
    let welcome = Welcome::decode(welcome).ok_or_else(malformed)?;
    let received = received
        .get(..RECEIVED_BYTES)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(malformed)?;
    Ok(Greeted {
        socket,
        token: welcome.token,
        received,
        window: Duration::from_millis(welcome.resume_window_ms.into()),
    })
}

pub fn open(
    endpoint: impl Into<Endpoint>,
    subprotocol: &str,
    ticket: Ticket,
    timeout: Duration,
) -> Result<ByteStream, OpenError> {
    let endpoint = endpoint.into();
    let hello = Handshake::Hello {
        ticket,
        behind: None,
    };
    let greeted = greet(&endpoint, subprotocol, hello, timeout)?;
    let core = Core::new(Side::Client, greeted.window, &CLIENT_MEMORY);
    let client = Client {
        core: Arc::clone(&core),
        endpoint,
        subprotocol: subprotocol.to_owned(),
        timeout,
        limits: DataLimits::default(),
    };
    let stream = ByteStream(core);
    std::thread::Builder::new()
        .name("paneflow-bytes".into())
        .spawn(move || client.drive(greeted))
        .map_err(OpenError::Io)?;
    Ok(stream)
}

impl Client {
    fn drive(self, mut greeted: Greeted) {
        loop {
            let attached = match self.core.attach(greeted.received) {
                Ok(attached) => attached,
                Err(_) => return self.give_up(),
            };
            let token = greeted.token;
            let (reader, mut writer, peer) = greeted.socket.into_parts();
            let finished = Carrier {
                core: &self.core,
                epoch: attached.epoch,
                peer: &peer,
                limits: &self.limits,
            }
            .carry(
                reader,
                &mut writer,
                self.endpoint.route().map(|route| {
                    let mut watch = StreamWatch::new(route);
                    watch.answers_pings();
                    watch
                }),
                &mut || None,
            );
            if finished {
                return;
            }
            match self.resume(token) {
                Some(resumed) => greeted = resumed,
                None => return self.give_up(),
            }
        }
    }

    fn give_up(&self) {
        let mut state = self.core.state();
        state.finished = true;
        self.core
            .settle_end(&mut state, EndCode::ReconnectRequired, true);
        drop(state);
        self.core.changed.notify_all();
    }

    fn resume(&self, token: Token) -> Option<Greeted> {
        let mut pause = FIRST_PAUSE;
        loop {
            let count = {
                let state = self.core.state();
                let expired = state
                    .lost
                    .is_none_or(|lost| lost.elapsed() > self.core.window);
                let left = state.end.is_some_and(|end| !end.by_peer);
                if state.finished || expired || left {
                    return None;
                }
                state.input.received
            };
            let handshake = Handshake::Resume { token, count };
            match greet(&self.endpoint, &self.subprotocol, handshake, self.timeout) {
                Ok(greeted) => return Some(greeted),
                Err(OpenError::Rejected(reason, _))
                    if !matches!(reason, Reject::Undecided | Reject::Limit) =>
                {
                    return None;
                }
                Err(_) => {}
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}
