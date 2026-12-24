use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::transport::{Duplex, RemoteStream, SignsOfLife, is_timeout};

pub const PREFACE: &[u8] = b"\npaneflow-dial-stdio/1\n";
const NOISE_LIMIT: usize = 1024 * 1024;
const WINDOW: usize = 256 * 1024;
const FRAME_LIMIT: usize = 32 * 1024;
const HEADER: usize = 9;
const PUMP_SLICE: Duration = Duration::from_secs(30);

const OPEN: u8 = 1;
const OPENED: u8 = 2;
const DATA: u8 = 3;
const CREDIT: u8 = 4;
const END: u8 = 5;
const PING: u8 = 6;
const PONG: u8 = 7;

const SLOWEST_UPLOAD: f64 = 16.0 * 1024.0;
const LONGEST_UPLOAD_IN_TRANSIT: Duration = Duration::from_secs(90);
const PEER_MADE_ROOM: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Liveness {
    asked: Option<Instant>,
    uploading_since_asked: Duration,
    upload_arrives: Option<Instant>,
}

impl Liveness {
    fn ask(&mut self, now: Instant) {
        self.asked = Some(now);
        self.uploading_since_asked = self.still_uploading(now);
    }

    fn still_uploading(&self, now: Instant) -> Duration {
        self.upload_arrives.map_or(Duration::ZERO, |arrives| {
            arrives.saturating_duration_since(now)
        })
    }

    fn sent(&mut self, bytes: usize, waited: Duration, now: Instant) {
        let transit = Duration::from_secs_f64(bytes as f64 / SLOWEST_UPLOAD);
        let before = self.still_uploading(now);
        let after = (before + transit).min(LONGEST_UPLOAD_IN_TRANSIT);
        self.upload_arrives = Some(now + after);
        self.uploading_since_asked += after.saturating_sub(before);
        if waited >= PEER_MADE_ROOM && self.asked.is_some() {
            self.ask(now);
        }
    }

    fn silence(&self, now: Instant) -> Duration {
        self.asked.map_or(Duration::ZERO, |asked| {
            let uploaded = self
                .uploading_since_asked
                .saturating_sub(self.still_uploading(now));
            now.saturating_duration_since(asked)
                .saturating_sub(uploaded)
        })
    }
}

#[derive(Default)]
struct ChannelState {
    opened: bool,
    ended: bool,
    input: VecDeque<u8>,
    credit: usize,
    unacknowledged: usize,
}

#[derive(Default)]
struct Channel {
    state: Mutex<ChannelState>,
    changed: Condvar,
}

impl Channel {
    fn update(&self, change: impl FnOnce(&mut ChannelState)) {
        change(&mut lock(&self.state));
        self.changed.notify_all();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Greeting,
    Ready,
    Ended(String),
}

struct Shared {
    channels: Mutex<HashMap<u32, Arc<Channel>>>,
    progress: Mutex<Progress>,
    advanced: Condvar,
    liveness: Arc<Mutex<Liveness>>,
    pong_waits: Arc<AtomicBool>,
    frames: Sender<Vec<u8>>,
    next: AtomicU32,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn frame(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + payload.len());
    bytes.push(kind);
    bytes.extend(stream.to_be_bytes());
    bytes.extend(
        u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    bytes.extend(payload);
    bytes
}

fn violation(detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the two sides of the tunnel disagree: {detail}"),
    )
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the remote server did not answer in time",
    )
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the remote stream is closed")
}

impl Shared {
    fn new(writer: impl Write + Send + 'static) -> io::Result<Arc<Self>> {
        let (frames, queued) = channel::<Vec<u8>>();
        let liveness = Arc::new(Mutex::new(Liveness::default()));
        let uploading = Arc::clone(&liveness);
        let pong_waits = Arc::new(AtomicBool::new(false));
        let pong_leaves = Arc::clone(&pong_waits);
        std::thread::Builder::new()
            .name("paneflow-tunnel-write".into())
            .spawn(move || {
                let mut writer = writer;
                for bytes in queued {
                    if bytes.first() == Some(&PONG) {
                        pong_leaves.store(false, Ordering::Release);
                    }
                    let started = Instant::now();
                    if bytes.is_empty()
                        || writer
                            .write_all(&bytes)
                            .and_then(|()| writer.flush())
                            .is_err()
                    {
                        return;
                    }
                    lock(&uploading).sent(bytes.len(), started.elapsed(), Instant::now());
                }
            })?;
        Ok(Arc::new(Self {
            channels: Mutex::default(),
            progress: Mutex::new(Progress::Greeting),
            advanced: Condvar::new(),
            liveness,
            pong_waits,
            frames,
            next: AtomicU32::new(1),
        }))
    }

    fn send(&self, kind: u8, stream: u32, payload: &[u8]) -> io::Result<()> {
        self.frames
            .send(frame(kind, stream, payload))
            .map_err(|_| self.ended_error())
    }

    fn ask_for_a_sign_of_life(&self) -> io::Result<()> {
        let mut liveness = lock(&self.liveness);
        if liveness.asked.is_none() {
            self.send(PING, 0, &[])?;
            liveness.ask(Instant::now());
        }
        Ok(())
    }

    fn ended_error(&self) -> io::Error {
        match &*lock(&self.progress) {
            Progress::Ended(reason) => {
                io::Error::new(io::ErrorKind::ConnectionAborted, reason.clone())
            }
            _ => closed(),
        }
    }

    fn has_ended(&self) -> bool {
        matches!(*lock(&self.progress), Progress::Ended(_))
    }

    fn advance(&self, progress: Progress) {
        *lock(&self.progress) = progress;
        self.advanced.notify_all();
    }

    fn end(&self, reason: String) {
        self.advance(Progress::Ended(reason));
        let _ = self.frames.send(Vec::new());
        for channel in lock(&self.channels).values() {
            channel.update(|state| state.ended = true);
        }
    }

    fn insert(&self, stream: u32, channel: &Arc<Channel>) -> bool {
        let mut channels = lock(&self.channels);
        if self.has_ended() || channels.contains_key(&stream) {
            return false;
        }
        channels.insert(stream, Arc::clone(channel));
        true
    }

    fn find(&self, stream: u32) -> Option<Arc<Channel>> {
        lock(&self.channels).get(&stream).cloned()
    }

    fn receive_frames(
        self: &Arc<Self>,
        reader: &mut impl Read,
        accept: Option<&dyn Fn(MuxStream)>,
    ) -> io::Result<()> {
        let mut header = [0; HEADER];
        let mut payload = vec![0; FRAME_LIMIT];
        loop {
            match reader.read_exact(&mut header) {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                read => read?,
            }
            let [kind, a, b, c, d, e, f, g, h] = header;
            let stream = u32::from_be_bytes([a, b, c, d]);
            let length = u32::from_be_bytes([e, f, g, h]) as usize;
            let payload = payload
                .get_mut(..length)
                .ok_or_else(|| violation("a frame is too large"))?;
            reader.read_exact(payload)?;
            lock(&self.liveness).asked = None;
            if kind == OPEN {
                let accept = accept.ok_or_else(|| violation("an unexpected stream"))?;
                let channel = Arc::new(Channel::default());
                channel.update(|state| {
                    state.opened = true;
                    state.credit = WINDOW;
                });
                if !self.insert(stream, &channel) {
                    return Err(violation("a stream was opened twice"));
                }
                accept(MuxStream {
                    shared: Arc::clone(self),
                    channel,
                    id: stream,
                });
                continue;
            }
            if kind == PING || kind == PONG {
                if kind == PING && accept.is_none() {
                    return Err(violation("an unexpected ping"));
                }
                if kind == PING && !self.pong_waits.swap(true, Ordering::AcqRel) {
                    let _ = self.send(PONG, 0, &[]);
                }
                continue;
            }
            let Some(channel) = self.find(stream) else {
                continue;
            };
            match kind {
                OPENED => channel.update(|state| state.opened = true),
                DATA => {
                    let mut state = lock(&channel.state);
                    if state.input.len() + payload.len() > WINDOW {
                        return Err(violation("a stream sent more than its window"));
                    }
                    state.input.extend(&*payload);
                    drop(state);
                    channel.changed.notify_all();
                }
                CREDIT => {
                    let granted = <[u8; 4]>::try_from(&*payload)
                        .map_err(|_| violation("a malformed credit"))?;
                    channel.update(|state| {
                        state.credit = state
                            .credit
                            .saturating_add(u32::from_be_bytes(granted) as usize);
                    });
                }
                END => {
                    lock(&self.channels).remove(&stream);
                    channel.update(|state| state.ended = true);
                }
                _ => return Err(violation("an unknown frame")),
            }
        }
    }
}

fn skip_noise(reader: &mut impl Read) -> io::Result<bool> {
    let mut last = VecDeque::with_capacity(PREFACE.len());
    let mut byte = [0];
    for _ in 0..NOISE_LIMIT {
        if reader.read(&mut byte)? == 0 {
            return Ok(false);
        }
        if last.len() == PREFACE.len() {
            last.pop_front();
        }
        last.push_back(byte[0]);
        if last.iter().eq(PREFACE) {
            return Ok(true);
        }
    }
    Err(violation("the host printed too much before Paneflow"))
}

pub struct Mux(Arc<Shared>);

impl Mux {
    pub fn dial(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        epitaph: impl FnOnce() -> String + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Shared::new(writer)?;
        let receiving = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("paneflow-tunnel-read".into())
            .spawn(move || {
                let mut reader = io::BufReader::with_capacity(64 * 1024, reader);
                let received = match skip_noise(&mut reader) {
                    Ok(true) => {
                        receiving.advance(Progress::Ready);
                        receiving.receive_frames(&mut reader, None)
                    }
                    Ok(false) => Ok(()),
                    Err(error) => Err(error),
                };
                drop(reader);
                receiving.end(match received {
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => error.to_string(),
                    _ => epitaph(),
                });
            })?;
        Ok(Self(shared))
    }

    pub fn progress(&self, wait: Duration) -> Progress {
        let progress = lock(&self.0.progress);
        let (progress, _) = self
            .0
            .advanced
            .wait_timeout_while(progress, wait, |progress| *progress == Progress::Greeting)
            .unwrap_or_else(PoisonError::into_inner);
        progress.clone()
    }

    pub fn silence(&self) -> Duration {
        lock(&self.0.liveness).silence(Instant::now())
    }

    pub fn give_up(&self, reason: &str) {
        if !self.0.has_ended() {
            self.0.end(reason.to_owned());
        }
    }

    pub fn open(&self, wait: Duration) -> io::Result<MuxStream> {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let channel = Arc::new(Channel::default());
        channel.update(|state| state.credit = WINDOW);
        if !self.0.insert(id, &channel) {
            return Err(self.0.ended_error());
        }
        let stream = MuxStream {
            shared: Arc::clone(&self.0),
            channel,
            id,
        };
        self.0.send(OPEN, id, &[])?;
        self.0.ask_for_a_sign_of_life()?;
        let state = lock(&stream.channel.state);
        let (state, _) = stream
            .channel
            .changed
            .wait_timeout_while(state, wait, |state| !state.opened && !state.ended)
            .unwrap_or_else(PoisonError::into_inner);
        let (opened, ended) = (state.opened, state.ended);
        drop(state);
        match (opened, ended) {
            (true, _) => Ok(stream),
            (false, false) => Err(timed_out()),
            (false, true) if self.0.has_ended() => Err(self.0.ended_error()),
            (false, true) => Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "the Paneflow server of the host is not reachable",
            )),
        }
    }
}

pub struct MuxStream {
    shared: Arc<Shared>,
    channel: Arc<Channel>,
    id: u32,
}

impl MuxStream {
    fn accept(&self) -> io::Result<()> {
        self.shared.send(OPENED, self.id, &[])
    }
}

impl RemoteStream for MuxStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let state = lock(&self.channel.state);
        let (mut state, _) = self
            .channel
            .changed
            .wait_timeout_while(state, timeout, |state| {
                state.input.is_empty() && !state.ended
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.input.is_empty() {
            let ended = state.ended;
            drop(state);
            return match ended {
                false => Err(timed_out()),
                true if self.shared.has_ended() => Err(self.shared.ended_error()),
                true => Ok(0),
            };
        }
        let count = state.input.read(buffer)?;
        state.unacknowledged += count;
        let granted = (state.unacknowledged >= WINDOW / 2 && !state.ended)
            .then(|| std::mem::take(&mut state.unacknowledged));
        drop(state);
        if let Some(granted) = granted.and_then(|granted| u32::try_from(granted).ok()) {
            let _ = self.shared.send(CREDIT, self.id, &granted.to_be_bytes());
        }
        Ok(count)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.send_while(payload, timeout, &|| None)
    }

    fn send_while(
        &self,
        payload: &[u8],
        timeout: Duration,
        waits_longer: &dyn Fn() -> Option<Duration>,
    ) -> io::Result<()> {
        let mut deadline = Instant::now() + timeout;
        let mut left = payload;
        while !left.is_empty() {
            let state = lock(&self.channel.state);
            let (mut state, _) = self
                .channel
                .changed
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |state| state.credit == 0 && !state.ended,
                )
                .unwrap_or_else(PoisonError::into_inner);
            if state.ended {
                drop(state);
                return Err(if self.shared.has_ended() {
                    self.shared.ended_error()
                } else {
                    closed()
                });
            }
            if state.credit == 0 {
                drop(state);
                if let Some(longer) = waits_longer() {
                    deadline = Instant::now() + longer;
                    continue;
                }
                self.break_off();
                return Err(timed_out());
            }
            let (now, later) = left.split_at(left.len().min(state.credit).min(FRAME_LIMIT));
            state.credit -= now.len();
            self.shared.send(DATA, self.id, now)?;
            drop(state);
            left = later;
        }
        Ok(())
    }

    fn break_off(&self) {
        if lock(&self.shared.channels).remove(&self.id).is_some() {
            let _ = self.shared.send(END, self.id, &[]);
        }
        self.channel.update(|state| {
            state.ended = true;
            state.input.clear();
        });
    }
}

impl Drop for MuxStream {
    fn drop(&mut self) {
        self.break_off();
    }
}

fn relay(stream: MuxStream, local: Duplex, silent_after: Duration) {
    if stream.accept().is_err() {
        return;
    }
    let stream = Arc::new(stream);
    let (mut recv, mut send) = local.split();
    let incoming = Arc::clone(&stream);
    let far = SignsOfLife::default();
    let near = SignsOfLife::default();
    let (far_heard, near_signs) = (far.clone(), near.clone());
    let to_local = std::thread::Builder::new()
        .name("paneflow-tunnel-in".into())
        .spawn(move || {
            let mut bytes = vec![0; FRAME_LIMIT];
            loop {
                match incoming.recv(&mut bytes, silent_after) {
                    Ok(0) => break,
                    Ok(count) => {
                        far_heard.heard();
                        let sent = send.send_while(
                            &bytes[..count],
                            silent_after,
                            &near_signs.extend_by(silent_after),
                        );
                        if sent.is_err() {
                            break;
                        }
                    }
                    Err(error) if is_timeout(&error) => {}
                    Err(_) => break,
                }
            }
            send.peer().break_off();
        });
    if to_local.is_err() {
        return;
    }
    let mut bytes = vec![0; FRAME_LIMIT];
    loop {
        match recv.recv(&mut bytes, Instant::now() + silent_after) {
            Ok(0) => break,
            Ok(count) => {
                near.heard();
                let sent =
                    stream.send_while(&bytes[..count], silent_after, &far.extend_by(silent_after));
                if sent.is_err() {
                    break;
                }
            }
            Err(error) if is_timeout(&error) => {}
            Err(_) => break,
        }
    }
    stream.break_off();
}

pub fn serve(
    reader: impl Read,
    writer: impl Write + Send + 'static,
    connect: impl Fn() -> io::Result<Duplex> + Send + Sync + 'static,
) -> io::Result<()> {
    serve_until_silent(reader, writer, PUMP_SLICE, connect)
}

pub fn serve_until_silent(
    mut reader: impl Read,
    mut writer: impl Write + Send + 'static,
    silent_after: Duration,
    connect: impl Fn() -> io::Result<Duplex> + Send + Sync + 'static,
) -> io::Result<()> {
    writer.write_all(PREFACE)?;
    writer.flush()?;
    let shared = Shared::new(writer)?;
    let connect = Arc::new(connect);
    let accept = move |stream: MuxStream| {
        let connect = Arc::clone(&connect);
        let relayed = std::thread::Builder::new()
            .name("paneflow-tunnel-out".into())
            .spawn(move || {
                if let Ok(local) = connect() {
                    relay(stream, local, silent_after);
                }
            });
        if let Err(error) = relayed {
            log::warn!("paneflow-wire: cannot relay a remote stream: {error}");
        }
    };
    let received = shared.receive_frames(&mut reader, Some(&accept));
    shared.end("the other side closed the tunnel".into());
    received
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unanswered_question_counts_as_silence_once_the_upload_has_left() {
        let second = Duration::from_secs(1);
        let start = Instant::now();
        let mut line = Liveness::default();
        assert_eq!(line.silence(start + second * 3600), Duration::ZERO);

        line.ask(start);
        assert_eq!(line.silence(start + second * 30), second * 30);

        line.ask(start);
        line.sent(20 * 16 * 1024, Duration::ZERO, start);
        assert_eq!(line.silence(start + second * 20), Duration::ZERO);
        assert_eq!(line.silence(start + second * 30), second * 10);

        line.sent(16 * 1024, Duration::ZERO, start + second * 30);
        assert_eq!(
            line.silence(start + second * 41),
            second * 20,
            "what is sent while the host is silent only buys its own time"
        );

        line.sent(1, second * 2, start + second * 41);
        assert_eq!(line.silence(start + second * 41), Duration::ZERO);

        line.sent(usize::MAX >> 16, Duration::ZERO, start + second * 42);
        assert!(line.silence(start + second * 142) >= second * 10);
    }
}
