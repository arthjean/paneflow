use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use crate::transport::{Duplex, RemoteStream};

const LONGEST_SLICE: Duration = Duration::from_secs(1);
const SLICES_BEFORE_A_PING: u32 = 4;
const PROBE_REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: paneflow\r\n\r\n";
const PROBE_OPENS_WITHIN: Duration = Duration::from_secs(180);
const UPLOAD_CHUNK: usize = 64 * 1024;
const PEER_MADE_ROOM: Duration = Duration::from_secs(1);
const LONGEST_UPLOAD_IN_TRANSIT: Duration = Duration::from_secs(90);
const PROBE_PAUSE: Duration = Duration::from_secs(1);
const PROOFS_IN_ONE_PATIENCE: u32 = 3;
const PROOFS_AT_ONCE: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SilenceLimits {
    pub ping_after: Duration,
    pub probe_after: Duration,
    pub path: Duration,
    pub unanswered: Duration,
    pub control: Duration,
    pub stream: Duration,
    pub stall: Duration,
    pub slowest_upload: u32,
}

impl Default for SilenceLimits {
    fn default() -> Self {
        Self {
            ping_after: Duration::from_secs(10),
            probe_after: Duration::from_secs(15),
            path: Duration::from_secs(25),
            unanswered: Duration::from_secs(30),
            control: Duration::from_secs(60),
            stream: Duration::from_secs(180),
            stall: Duration::from_secs(5),
            slowest_upload: 16 * 1024,
        }
    }
}

impl SilenceLimits {
    pub(crate) fn slice(&self) -> Duration {
        LONGEST_SLICE.min(self.ping_after / SLICES_BEFORE_A_PING)
    }

    fn transit(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(bytes as f64 / f64::from(self.slowest_upload.max(1)))
    }
}

pub(crate) type Dial = dyn Fn(Duration) -> io::Result<Box<dyn RemoteStream>> + Send + Sync;

struct OpenConnection {
    id: u64,
    dial: Arc<Dial>,
}

pub(crate) struct NetworkPath {
    limits: SilenceLimits,
    receptions: AtomicU64,
    silences: AtomicU64,
    uploading_until: Mutex<Option<Instant>>,
    open: Mutex<Vec<OpenConnection>>,
    next_connection: AtomicU64,
    watched: AtomicBool,
    answered_a_question_of: Mutex<Option<Instant>>,
    last_proof_asked: Mutex<Option<Instant>>,
    proofs_awaited: AtomicUsize,
}

#[derive(Clone)]
pub(crate) struct Route {
    pub(crate) path: Arc<NetworkPath>,
    pub(crate) dial: Arc<Dial>,
}

type SharedPaths = Mutex<HashMap<(String, SilenceLimits), Weak<NetworkPath>>>;

static PATHS: LazyLock<SharedPaths> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl NetworkPath {
    fn new(limits: SilenceLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            receptions: AtomicU64::new(0),
            silences: AtomicU64::new(0),
            uploading_until: Mutex::new(None),
            open: Mutex::default(),
            next_connection: AtomicU64::new(0),
            watched: AtomicBool::new(false),
            answered_a_question_of: Mutex::new(None),
            last_proof_asked: Mutex::new(None),
            proofs_awaited: AtomicUsize::new(0),
        })
    }

    pub(crate) fn to(destination: &str, limits: SilenceLimits) -> Arc<Self> {
        let mut paths = lock(&PATHS);
        paths.retain(|_, path| path.strong_count() > 0);
        let known = paths.entry((destination.to_owned(), limits)).or_default();
        known.upgrade().unwrap_or_else(|| {
            let path = Self::new(limits);
            *known = Arc::downgrade(&path);
            path
        })
    }

    pub(crate) fn connect(
        self: &Arc<Self>,
        dial: &Arc<Dial>,
        timeout: Duration,
    ) -> io::Result<Duplex> {
        let stream = dial(timeout)?;
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed);
        lock(&self.open).push(OpenConnection {
            id,
            dial: Arc::clone(dial),
        });
        self.watch();
        Ok(Duplex::remote(HeardStream {
            stream,
            path: Arc::clone(self),
            id,
        }))
    }

    fn hung_up(&self, id: u64) {
        let closed = {
            let mut open = lock(&self.open);
            open.iter()
                .position(|connection| connection.id == id)
                .map(|at| open.swap_remove(at))
        };
        drop(closed);
    }

    fn is_unused(&self) -> bool {
        lock(&self.open).is_empty()
    }

    fn dials_in_use(&self) -> Vec<Arc<Dial>> {
        let mut dials: Vec<Arc<Dial>> = Vec::new();
        for connection in lock(&self.open).iter() {
            if !dials.iter().any(|dial| Arc::ptr_eq(dial, &connection.dial)) {
                dials.push(Arc::clone(&connection.dial));
            }
        }
        dials
    }

    fn watch(self: &Arc<Self>) {
        if self.watched.swap(true, Ordering::AcqRel) {
            return;
        }
        let slice = self.limits.slice();
        let mut watch = PathWatch::new(self);
        let watched = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("paneflow-path-watch".into())
            .spawn(move || {
                loop {
                    let listening = Listening::during(slice);
                    std::thread::sleep(slice);
                    let Some(path) = watched.upgrade() else {
                        return;
                    };
                    if watch.needs_a_probe_after(&path, path.silence_during(&listening)) {
                        for dial in path.dials_in_use() {
                            probe(dial, Arc::clone(&path));
                        }
                    }
                }
            });
        if spawned.is_err() {
            self.watched.store(false, Ordering::Release);
        }
    }

    pub(crate) fn limits(&self) -> &SilenceLimits {
        &self.limits
    }

    fn sent(&self, bytes: usize, waited: Duration) {
        let now = Instant::now();
        let transit = self.limits.transit(bytes);
        let mut until = self
            .uploading_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let from = until.map_or(now, |until| until.max(now));
        *until = Some((from + transit).min(now + LONGEST_UPLOAD_IN_TRANSIT));
        drop(until);
        if waited >= PEER_MADE_ROOM {
            self.receptions.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn is_uploading(&self) -> bool {
        self.uploading_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| Instant::now() < until)
    }

    fn receptions(&self) -> u64 {
        self.receptions.load(Ordering::Acquire)
    }

    fn silences(&self) -> u64 {
        self.silences.load(Ordering::Acquire)
    }

    fn silence_during(&self, listening: &Listening) -> Option<Duration> {
        let silence = listening.heard_nothing_for(self.limits.stall)?;
        Some(if self.is_uploading() {
            Duration::ZERO
        } else {
            silence
        })
    }
}

impl Route {
    fn ask_a_new_connection(&self) {
        let (path, dial) = (Arc::clone(&self.path), Arc::clone(&self.dial));
        let every = path.limits.unanswered / PROOFS_IN_ONE_PATIENCE;
        {
            let mut last = lock(&path.last_proof_asked);
            if last.is_some_and(|last| last.elapsed() < every)
                || path.proofs_awaited.load(Ordering::Acquire) >= PROOFS_AT_ONCE
            {
                return;
            }
            *last = Some(Instant::now());
            path.proofs_awaited.fetch_add(1, Ordering::AcqRel);
        }
        let asking = Arc::clone(&path);
        let spawned = std::thread::Builder::new()
            .name("paneflow-path-proof".into())
            .spawn(move || {
                let deadline = Instant::now() + asking.limits.stream;
                ask_for_a_sign_of_life(&dial, &asking, deadline);
                asking.proofs_awaited.fetch_sub(1, Ordering::AcqRel);
            });
        if spawned.is_err() {
            path.proofs_awaited.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

struct Question {
    asked_at: Instant,
    waited: Duration,
    patience: Duration,
}

impl Question {
    fn behind(bytes_in_transit: usize, limits: &SilenceLimits) -> Self {
        Self {
            asked_at: Instant::now(),
            waited: Duration::ZERO,
            patience: limits.unanswered + limits.transit(bytes_in_transit),
        }
    }

    fn is_overtaken(&self, route: &Route) -> bool {
        if self.waited < self.patience / 2 {
            return false;
        }
        let overtaken = lock(&route.path.answered_a_question_of)
            .is_some_and(|answered| answered >= self.asked_at);
        if !overtaken {
            route.ask_a_new_connection();
        }
        overtaken && self.waited >= self.patience
    }
}

struct HeardStream {
    stream: Box<dyn RemoteStream>,
    path: Arc<NetworkPath>,
    id: u64,
}

impl Drop for HeardStream {
    fn drop(&mut self) {
        self.path.hung_up(self.id);
    }
}

impl RemoteStream for HeardStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let count = self.stream.recv(buffer, timeout)?;
        if count > 0 {
            self.path.receptions.fetch_add(1, Ordering::AcqRel);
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
        for chunk in payload.chunks(UPLOAD_CHUNK) {
            let started = Instant::now();
            self.stream.send_while(chunk, timeout, waits_longer)?;
            self.path.sent(chunk.len(), started.elapsed());
        }
        Ok(())
    }

    fn break_off(&self) {
        self.stream.break_off();
        self.path.hung_up(self.id);
    }
}

pub(crate) struct Listening {
    asked: Duration,
    started: Instant,
    started_on_the_wall: SystemTime,
}

impl Listening {
    pub(crate) fn during(asked: Duration) -> Self {
        Self {
            asked,
            started: Instant::now(),
            started_on_the_wall: SystemTime::now(),
        }
    }

    fn heard_nothing_for(&self, stall: Duration) -> Option<Duration> {
        let on_the_wall = self.started_on_the_wall.elapsed().unwrap_or_default();
        silence_heard(
            self.asked,
            self.started.elapsed().max(on_the_wall),
            self.asked.saturating_add(stall),
        )
    }
}

fn silence_heard(asked: Duration, spent: Duration, stalled_after: Duration) -> Option<Duration> {
    (spent <= stalled_after).then(|| spent.min(asked))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WatchStep {
    Listen,
    Ping,
    Lost,
}

struct PathWatch {
    receptions: u64,
    quiet: Duration,
    probed: bool,
    declared_silent: bool,
}

impl PathWatch {
    fn new(path: &Arc<NetworkPath>) -> Self {
        Self {
            receptions: path.receptions(),
            quiet: Duration::ZERO,
            probed: false,
            declared_silent: false,
        }
    }

    fn needs_a_probe_after(&mut self, path: &NetworkPath, silence: Option<Duration>) -> bool {
        let limits = path.limits;
        let receptions = path.receptions();
        if std::mem::replace(&mut self.receptions, receptions) != receptions {
            self.declared_silent = false;
            self.quiet = Duration::ZERO;
            self.probed = false;
            return false;
        }
        let Some(silence) = silence.filter(|_| !path.is_unused()) else {
            self.quiet = Duration::ZERO;
            self.probed = false;
            return false;
        };
        if self.declared_silent {
            return false;
        }
        self.quiet += silence;
        if self.quiet >= limits.path {
            self.declared_silent = true;
            path.silences.fetch_add(1, Ordering::AcqRel);
            return false;
        }
        self.quiet >= limits.probe_after && !std::mem::replace(&mut self.probed, true)
    }
}

pub(crate) struct ControlWatch {
    route: Route,
    silences: u64,
    received: u64,
    quiet: Duration,
    awaiting_pong: Option<Question>,
}

impl ControlWatch {
    pub(crate) fn new(route: Route) -> Self {
        Self {
            silences: route.path.silences(),
            received: 0,
            route,
            quiet: Duration::ZERO,
            awaiting_pong: None,
        }
    }

    pub(crate) fn pinged(&mut self) {
        self.awaiting_pong = Some(Question::behind(0, &self.route.path.limits));
    }

    pub(crate) fn after_idle(&mut self, received: u64, listening: &Listening) -> WatchStep {
        self.after_silence(received, self.route.path.silence_during(listening))
    }

    fn after_silence(&mut self, received: u64, silence: Option<Duration>) -> WatchStep {
        let limits = self.route.path.limits;
        let heard = std::mem::replace(&mut self.received, received) != received;
        match silence {
            Some(silence) if !heard => {
                self.quiet += silence;
                if let Some(question) = &mut self.awaiting_pong {
                    question.waited += silence;
                }
            }
            _ => {
                self.quiet = Duration::ZERO;
                self.awaiting_pong = None;
            }
        }
        if self.route.path.silences() != self.silences {
            return WatchStep::Lost;
        }
        if self.awaiting_pong.as_ref().is_some_and(|question| {
            question.waited >= limits.control.saturating_sub(limits.ping_after)
                || question.is_overtaken(&self.route)
        }) {
            return WatchStep::Lost;
        }
        if self.quiet >= limits.ping_after && self.awaiting_pong.is_none() {
            return WatchStep::Ping;
        }
        WatchStep::Listen
    }
}

pub(crate) struct StreamWatch {
    route: Route,
    silences: u64,
    received: u64,
    quiet: Duration,
    answers_pings: bool,
    awaiting_pong: Option<Question>,
}

impl StreamWatch {
    pub(crate) fn new(route: Route) -> Self {
        Self {
            silences: route.path.silences(),
            route,
            received: 0,
            quiet: Duration::ZERO,
            answers_pings: false,
            awaiting_pong: None,
        }
    }

    pub(crate) fn slice(&self) -> Duration {
        self.route.path.limits.slice()
    }

    pub(crate) fn answers_pings(&mut self) {
        self.answers_pings = true;
    }

    pub(crate) fn pinged_behind(&mut self, bytes_in_transit: usize) {
        self.awaiting_pong = Some(Question::behind(bytes_in_transit, &self.route.path.limits));
    }

    pub(crate) fn after_idle(&mut self, received: u64, listening: &Listening) -> WatchStep {
        let silence = listening.heard_nothing_for(self.route.path.limits.stall);
        self.after_silence(received, silence)
    }

    fn after_silence(&mut self, received: u64, silence: Option<Duration>) -> WatchStep {
        let limits = self.route.path.limits;
        let heard = std::mem::replace(&mut self.received, received) != received;
        match silence {
            Some(silence) if !heard => {
                self.quiet += silence;
                if let Some(question) = &mut self.awaiting_pong {
                    question.waited += silence;
                }
            }
            _ => {
                self.quiet = Duration::ZERO;
                self.awaiting_pong = None;
            }
        }
        if self.route.path.silences() != self.silences || self.quiet >= limits.stream {
            return WatchStep::Lost;
        }
        if !self.answers_pings {
            return WatchStep::Listen;
        }
        match &self.awaiting_pong {
            Some(question) if question.is_overtaken(&self.route) => WatchStep::Lost,
            None if self.quiet >= limits.ping_after => WatchStep::Ping,
            _ => WatchStep::Listen,
        }
    }
}

fn ask_for_a_sign_of_life(dial: &Arc<Dial>, path: &Arc<NetworkPath>, deadline: Instant) {
    let started = Instant::now();
    let left = || deadline.saturating_duration_since(Instant::now());
    let Ok(duplex) = path.connect(dial, PROBE_OPENS_WITHIN) else {
        return;
    };
    let (mut recv, mut send) = duplex.split();
    if !left().is_zero()
        && send.send_all(PROBE_REQUEST, left()).is_ok()
        && matches!(recv.recv(&mut [0; 256], deadline), Ok(1..))
    {
        let mut answered = lock(&path.answered_a_question_of);
        *answered = (*answered).max(Some(started));
    }
    recv.peer().break_off();
}

fn probe(dial: Arc<Dial>, path: Arc<NetworkPath>) {
    let patience = path.limits.path.saturating_sub(path.limits.probe_after);
    let deadline = Instant::now() + patience;
    let receptions = path.receptions();
    let _ = std::thread::Builder::new()
        .name("paneflow-path-probe".into())
        .spawn(move || {
            while path.receptions() == receptions {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return;
                }
                ask_for_a_sign_of_life(&dial, &path, deadline);
                std::thread::sleep(
                    PROBE_PAUSE.min(deadline.saturating_duration_since(Instant::now())),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Option<Duration> = Some(Duration::from_secs(1));

    fn path_in_use() -> Arc<NetworkPath> {
        let path = NetworkPath::new(SilenceLimits::default());
        lock(&path.open).push(OpenConnection {
            id: 0,
            dial: Arc::new(|_| Err(io::Error::other("the network is down"))),
        });
        path
    }

    fn route_of(path: &Arc<NetworkPath>) -> Route {
        Route {
            path: Arc::clone(path),
            dial: Arc::new(|_| Err(io::Error::other("the network is down"))),
        }
    }

    fn gives_up(stream: &mut StreamWatch, received: u64, silence: Option<Duration>) -> bool {
        stream.after_silence(received, silence) == WatchStep::Lost
    }

    fn a_newer_connection_gets_an_answer(path: &NetworkPath, asked_at: Instant) {
        *lock(&path.answered_a_question_of) = Some(asked_at);
    }

    struct Heartbeat {
        second: u32,
        pings: Vec<u32>,
        lost: Option<u32>,
    }

    impl Heartbeat {
        fn listen(
            limit: u32,
            mut step: impl FnMut(u32) -> WatchStep,
            mut each: impl FnMut(u32),
        ) -> Self {
            let mut heartbeat = Self {
                second: 0,
                pings: Vec::new(),
                lost: None,
            };
            while heartbeat.second < limit && heartbeat.lost.is_none() {
                heartbeat.second += 1;
                match step(heartbeat.second) {
                    WatchStep::Listen => {}
                    WatchStep::Ping => heartbeat.pings.push(heartbeat.second),
                    WatchStep::Lost => heartbeat.lost = Some(heartbeat.second),
                }
                each(heartbeat.second);
            }
            heartbeat
        }
    }

    fn hear_something(path: &NetworkPath) {
        path.receptions.fetch_add(1, Ordering::AcqRel);
    }

    fn seconds_until(limit: u32, mut done: impl FnMut() -> bool) -> u32 {
        (1..=limit)
            .find(|_| done())
            .expect("the silence was never noticed")
    }

    #[test]
    fn shipped_limits_notice_a_dead_path_in_thirty_seconds_and_a_dead_stream_in_two_hundred() {
        let path = path_in_use();
        let slack = path.limits().slice() * 2;
        assert!(path.limits().path + slack < Duration::from_secs(30));
        assert!(path.limits().stream + slack < Duration::from_secs(200));
        let server = crate::data::DataLimits::default();
        assert!(
            path.limits().stream >= server.ping_interval + Duration::from_secs(60),
            "a healthy idle stream hears a server ping well before its limit"
        );

        let upload = Duration::from_secs(45);
        path.sent(upload.as_secs() as usize * 20 * 1024, Duration::ZERO);
        let until = path.uploading_until.lock().unwrap().take().unwrap();
        assert!(
            until > Instant::now() + upload,
            "an upload at 20 KB/s has the time to leave"
        );

        let mut watch = PathWatch::new(&path);
        let mut control = ControlWatch::new(route_of(&path));
        let mut stream = StreamWatch::new(route_of(&path));
        let mut second = 0;
        let (mut pings, mut probes) = (Vec::new(), Vec::new());
        let lost_after = seconds_until(60, || {
            second += 1;
            if watch.needs_a_probe_after(&path, SECOND) {
                probes.push(second);
            }
            let step = control.after_silence(0, SECOND);
            if step == WatchStep::Ping {
                control.pinged();
                pings.push(second);
            }
            let lost = step == WatchStep::Lost;
            assert_eq!(gives_up(&mut stream, 0, SECOND), lost);
            lost
        });
        assert_eq!((lost_after, pings, probes), (25, vec![10], vec![15]));

        let mut alone = StreamWatch::new(route_of(&path));
        assert_eq!(seconds_until(300, || gives_up(&mut alone, 0, SECOND)), 180);
    }

    #[test]
    fn an_upload_waits_as_long_as_its_sender_allows_for_a_peer_that_reads_late() {
        use std::io::Read;
        const PAYLOAD: usize = 32 * 1024 * 1024;
        const EXTENSIONS: u32 = 3;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let dial: Arc<Dial> = Arc::new(move |timeout| {
            let stream = std::net::TcpStream::connect_timeout(&address, timeout)?;
            Ok(Box::new(crate::transport::TcpLink::new(stream)?))
        });
        let path = NetworkPath::new(SilenceLimits::default());
        let (_, mut send) = path
            .connect(&dial, Duration::from_secs(10))
            .unwrap()
            .split();
        let (mut far, _) = listener.accept().unwrap();
        let (waited, start_reading) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for _ in 0..EXTENSIONS {
                if start_reading.recv().is_err() {
                    return 0;
                }
            }
            let mut read = 0;
            let mut scratch = vec![0; 1024 * 1024];
            while read < PAYLOAD {
                read += far.read(&mut scratch).unwrap();
            }
            read
        });
        let sent = send.send_while(&vec![7; PAYLOAD], Duration::from_millis(200), &|| {
            let _ = waited.send(());
            Some(Duration::from_secs(2))
        });
        drop(waited);
        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(reader.join().unwrap(), PAYLOAD);
    }

    #[test]
    fn a_silent_control_connection_on_a_living_path_is_the_only_one_lost() {
        let path = path_in_use();
        let mut watch = PathWatch::new(&path);
        let mut control = ControlWatch::new(route_of(&path));
        let mut stream = StreamWatch::new(route_of(&path));
        let mut received = 0;
        let lost_after = seconds_until(100, || {
            received += 1;
            hear_something(&path);
            assert!(!gives_up(&mut stream, received, SECOND));
            assert!(
                !watch.needs_a_probe_after(&path, SECOND),
                "a path that carries bytes needs no probe"
            );
            let step = control.after_silence(0, SECOND);
            if step == WatchStep::Ping {
                control.pinged();
            }
            step == WatchStep::Lost
        });
        assert_eq!(lost_after, 60);
        assert!(!gives_up(&mut stream, received, SECOND));
    }

    #[test]
    fn a_silent_path_is_declared_once_until_it_carries_bytes_again() {
        let path = path_in_use();
        let mut watch = PathWatch::new(&path);
        let mut lost_in = |stream: &mut StreamWatch, limit| {
            (1..=limit).find(|_| {
                watch.needs_a_probe_after(&path, SECOND);
                gives_up(stream, 0, SECOND)
            })
        };
        assert_eq!(
            lost_in(&mut StreamWatch::new(route_of(&path)), 60),
            Some(25)
        );
        let mut opened_since = StreamWatch::new(route_of(&path));
        assert_eq!(lost_in(&mut opened_since, 100), None);
        hear_something(&path);
        assert_eq!(lost_in(&mut opened_since, 60), Some(26));
    }

    #[test]
    fn a_returning_control_connection_does_not_vouch_for_a_silent_stream() {
        let path = path_in_use();
        let mut control = ControlWatch::new(route_of(&path));
        let mut stream = StreamWatch::new(route_of(&path));
        let mut pongs = 0;
        let lost_after = seconds_until(300, || {
            if control.after_silence(pongs, SECOND) == WatchStep::Ping {
                control.pinged();
                pongs += 1;
                hear_something(&path);
            }
            gives_up(&mut stream, 0, SECOND)
        });
        assert_eq!(lost_after, 180);
    }

    #[test]
    fn a_computer_that_slept_or_froze_starts_listening_again_from_zero() {
        let limits = SilenceLimits::default();
        let path = NetworkPath::new(limits);
        let mut control = ControlWatch::new(route_of(&path));
        let mut stream = StreamWatch::new(route_of(&path));
        for _ in 0..24 {
            if control.after_silence(0, SECOND) == WatchStep::Ping {
                control.pinged();
            }
        }
        for _ in 0..179 {
            assert!(!gives_up(&mut stream, 0, SECOND));
        }
        let slice = Duration::from_secs(1);
        let slept = silence_heard(slice, Duration::from_secs(3600), slice + limits.stall);
        assert_eq!(slept, None);
        assert_eq!(control.after_silence(0, slept), WatchStep::Listen);
        assert!(!gives_up(&mut stream, 0, slept));
        let next = seconds_until(60, || control.after_silence(0, SECOND) != WatchStep::Listen);
        assert_eq!(next, 10, "it asks again before it gives up");
        assert_eq!(seconds_until(300, || gives_up(&mut stream, 0, SECOND)), 180);
        assert_eq!(
            silence_heard(slice, Duration::from_secs(4), slice + limits.stall),
            SECOND,
            "a busy computer that wakes the reader late listened no longer than asked"
        );
    }

    fn stream_after(
        seconds: u32,
        in_transit: usize,
        path: &Arc<NetworkPath>,
        each: impl FnMut(u32),
    ) -> Heartbeat {
        let mut stream = StreamWatch::new(route_of(path));
        stream.answers_pings();
        Heartbeat::listen(
            seconds,
            |_| {
                let step = stream.after_silence(0, SECOND);
                if step == WatchStep::Ping {
                    stream.pinged_behind(in_transit);
                }
                step
            },
            each,
        )
    }

    #[test]
    fn a_connection_overtaken_by_a_newer_one_is_given_up_in_forty_seconds() {
        let path = path_in_use();
        let overtaken = |second| {
            if second == 25 {
                a_newer_connection_gets_an_answer(&path, Instant::now());
            }
        };
        let stream = stream_after(60, 0, &path, overtaken);
        assert_eq!((stream.pings, stream.lost), (vec![10], Some(40)));

        *lock(&path.answered_a_question_of) = None;
        let mut control = ControlWatch::new(route_of(&path));
        let control = Heartbeat::listen(
            60,
            |_| {
                let step = control.after_silence(0, SECOND);
                if step == WatchStep::Ping {
                    control.pinged();
                }
                step
            },
            overtaken,
        );
        assert_eq!((control.pings, control.lost), (vec![10], Some(40)));
    }

    #[test]
    fn a_late_answer_is_waited_for_until_a_newer_connection_got_one() {
        let path = path_in_use();
        let slow = stream_after(300, 0, &path, |_| {});
        assert_eq!((slow.pings, slow.lost), (vec![10], Some(180)));

        let before_the_ping = Instant::now();
        let outdated = stream_after(300, 0, &path, |_| {
            a_newer_connection_gets_an_answer(&path, before_the_ping);
        });
        assert_eq!(outdated.lost, Some(180));

        let behind_an_upload = stream_after(300, 20 * 16 * 1024, &path, |_| {
            a_newer_connection_gets_an_answer(&path, Instant::now());
        });
        assert_eq!(
            behind_an_upload.lost,
            Some(60),
            "the ping first has to leave behind twenty seconds of upload"
        );
    }

    #[test]
    fn a_stream_that_never_answered_a_ping_is_not_judged_by_its_pings() {
        let path = path_in_use();
        let mut stream = StreamWatch::new(route_of(&path));
        stream.pinged_behind(0);
        let older = Heartbeat::listen(
            300,
            |_| stream.after_silence(0, SECOND),
            |_| a_newer_connection_gets_an_answer(&path, Instant::now()),
        );
        assert_eq!((older.pings, older.lost), (Vec::new(), Some(180)));
    }

    #[test]
    fn a_question_asked_before_a_sleep_is_asked_again_after_it() {
        let path = path_in_use();
        let mut stream = StreamWatch::new(route_of(&path));
        stream.answers_pings();
        let slept_at = 39;
        let slept = Heartbeat::listen(
            300,
            |second| {
                let silence = SECOND.filter(|_| second != slept_at);
                let step = stream.after_silence(0, silence);
                if step == WatchStep::Ping {
                    stream.pinged_behind(0);
                }
                step
            },
            |_| a_newer_connection_gets_an_answer(&path, Instant::now()),
        );
        assert_eq!(slept.pings, [10, slept_at + 10]);
        assert_eq!(slept.lost, Some(slept_at + 40));
    }
}
