use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use paneflow_api::history::History;
use paneflow_wire::data::{
    self, DATA_PATH, DataLimits, DataProvider, DataStream, Handshake, Opening, Pull, Reject,
    Served, StreamRead, StreamSource, TICKET_BYTES, Ticket, Welcome,
};
use paneflow_wire::link::{Link, LinkEvent, LinkHello};
use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf, is_timeout};
use paneflow_wire::{ControlLimits, Duplex, Endpoint, FrontDoorLimits, SilenceLimits};
use serde_json::json;

use crate::common::{self, TIMEOUT, endpoint, listen, serve_api, wait_until};

const SUBPROTOCOL: &str = "paneflow.data.test.v1";
const SLICE: Duration = Duration::from_millis(20);
const SERVER_PINGS_EVERY: Duration = Duration::from_millis(100);
const PING_FRAME: u8 = 0x89;

fn quick() -> SilenceLimits {
    SilenceLimits {
        ping_after: Duration::from_millis(200),
        probe_after: Duration::from_millis(500),
        path: Duration::from_millis(1500),
        control: Duration::from_secs(3),
        stream: Duration::from_secs(4),
        stall: Duration::from_secs(5),
        ..SilenceLimits::default()
    }
}

#[derive(Default)]
struct Network {
    silent: AtomicBool,
    trickle: AtomicBool,
    drops_new_control_links: AtomicBool,
    hides_client_pings: AtomicBool,
    delay_ms: AtomicU64,
    dialed: AtomicUsize,
    client_pings: AtomicUsize,
    server_pings: AtomicUsize,
    wires: Mutex<Vec<Arc<Wire>>>,
}

impl Network {
    fn to(self: &Arc<Self>, server: PathBuf, limits: SilenceLimits) -> Endpoint {
        let network = Arc::clone(self);
        Endpoint::remote("relay.example", move |timeout| {
            let (recv, send) = Duplex::connect(&server, timeout)?.split();
            network.dialed.fetch_add(1, Ordering::SeqCst);
            let wire = Arc::new(Wire {
                network: Arc::clone(&network),
                recv: Mutex::new(recv),
                send: Mutex::new(send),
                dead: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                on_its_way: Mutex::default(),
            });
            lock(&network.wires).push(Arc::clone(&wire));
            Ok(Held(wire))
        })
        .unwrap()
        .with_silence_limits(limits)
    }

    fn kill_every_open_wire(&self) {
        for wire in lock(&self.wires).iter() {
            wire.dead.store(true, Ordering::SeqCst);
        }
    }

    fn kill_the_wire(&self, index: usize) {
        self.wires.lock().unwrap()[index]
            .dead
            .store(true, Ordering::SeqCst);
    }
}

struct Wire {
    network: Arc<Network>,
    recv: Mutex<RecvHalf>,
    send: Mutex<SendHalf>,
    dead: AtomicBool,
    closed: AtomicBool,
    on_its_way: Mutex<Option<(Instant, Vec<u8>)>>,
}

impl Wire {
    fn is_dead(&self) -> bool {
        if self.network.silent.load(Ordering::SeqCst) {
            self.dead.store(true, Ordering::SeqCst);
        }
        self.dead.load(Ordering::SeqCst)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

struct Held(Arc<Wire>);

impl RemoteStream for Held {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.0.closed.load(Ordering::SeqCst) {
                return Ok(0);
            }
            let arrives = lock(&self.0.on_its_way).as_ref().map(|(at, _)| *at);
            if let Some(at) = arrives {
                let now = Instant::now();
                if now < at {
                    if now >= deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    std::thread::sleep(at.min(deadline) - now);
                    continue;
                }
                let (_, bytes) = lock(&self.0.on_its_way).take().unwrap();
                buffer[..bytes.len()].copy_from_slice(&bytes);
                return Ok(bytes.len());
            }
            let trickles = self.0.network.trickle.load(Ordering::SeqCst);
            let most = if trickles {
                std::thread::sleep(SLICE);
                buffer.len().min(1024)
            } else {
                buffer.len()
            };
            let slice = deadline.min(Instant::now() + SLICE);
            let read = lock(&self.0.recv).recv(&mut buffer[..most], slice);
            match read {
                Ok(count) if count > 0 && self.0.is_dead() => {}
                Err(error) if is_timeout(&error) && Instant::now() < deadline => {}
                Ok(count) => {
                    let delay = self.0.network.delay_ms.load(Ordering::SeqCst);
                    if count > 0 && buffer[0] == PING_FRAME {
                        self.0.network.server_pings.fetch_add(1, Ordering::SeqCst);
                    }
                    if count > 0 && delay > 0 {
                        let arrives = Instant::now() + Duration::from_millis(delay);
                        *lock(&self.0.on_its_way) = Some((arrives, buffer[..count].to_vec()));
                        continue;
                    }
                    return Ok(count);
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        if self.0.is_dead() {
            return Ok(());
        }
        if payload.starts_with(b"GET /api/control ")
            && self
                .0
                .network
                .drops_new_control_links
                .load(Ordering::SeqCst)
        {
            return Err(io::Error::other("the connection was reset"));
        }
        if payload.first() == Some(&PING_FRAME) {
            if self.0.network.hides_client_pings.load(Ordering::SeqCst) {
                return Ok(());
            }
            self.0.network.client_pings.fetch_add(1, Ordering::SeqCst);
        }
        lock(&self.0.send).send_all(payload, timeout)
    }

    fn break_off(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        if !self.0.is_dead() {
            lock(&self.0.recv).peer().break_off();
        }
    }
}

struct Quiet {
    each_pull: Duration,
}

impl StreamSource for Quiet {
    fn pull(&mut self, _: &mut Vec<u8>, _: usize, wait: Duration) -> Pull {
        std::thread::sleep(wait.min(SLICE).max(self.each_pull));
        Pull::Idle
    }

    fn delivered(&mut self, _: u64) {}

    fn disconnected(&mut self, _: bool) {}
}

struct QuietStreams {
    each_pull: Duration,
}

impl DataProvider for QuietStreams {
    fn open(&self, _: &paneflow_wire::Peer, _: &str, _: Handshake) -> Result<Served, Reject> {
        Ok(Opening {
            welcome: Welcome {
                token: Ticket([3; TICKET_BYTES]),
                resume_window_ms: 60_000,
                nonce: 7,
            },
            welcome_arrival: data::Arrival::default(),
            source: Box::new(Quiet {
                each_pull: self.each_pull,
            }),
        }
        .into())
    }
}

struct Server {
    _api: common::Server,
    endpoint: common::Endpoint,
}

fn server() -> Server {
    server_that_pings_every(SERVER_PINGS_EVERY)
}

fn server_that_pings_every(ping_interval: Duration) -> Server {
    server_whose_pulls_last(Duration::ZERO, ping_interval)
}

fn server_whose_pulls_last(each_pull: Duration, ping_interval: Duration) -> Server {
    let streams = QuietStreams { each_pull };
    let api = serve_api(ControlLimits::default(), History::shipped());
    let limits = DataLimits {
        ping_interval,
        pong_timeout: TIMEOUT,
        ..DataLimits::default()
    };
    let door = api.api.front_door(FrontDoorLimits::default()).websocket(
        DATA_PATH,
        SUBPROTOCOL,
        Arc::new(move |upgrade| data::serve(&streams, upgrade, limits)),
    );
    let endpoint = endpoint();
    listen(&endpoint.path, move |stream| {
        door.serve(Duplex::accepted(stream, Vec::new()).unwrap());
    });
    Server {
        _api: api,
        endpoint,
    }
}

impl Server {
    fn through(&self, network: &Arc<Network>, limits: SilenceLimits) -> Endpoint {
        network.to(self.endpoint.path.clone(), limits)
    }
}

fn stream_through(remote: &Endpoint) -> DataStream {
    DataStream::hello(remote, SUBPROTOCOL, Ticket([1; TICKET_BYTES]), TIMEOUT).unwrap()
}

fn read_until_it_ends(stream: &mut DataStream) -> StreamRead {
    let deadline = Instant::now() + TIMEOUT;
    let mut last = StreamRead::Idle;
    while last == StreamRead::Idle && Instant::now() < deadline {
        last = stream.read(SLICE);
    }
    last
}

fn link_through(remote: Endpoint) -> Link {
    Link::open(
        remote,
        LinkHello::new("app", "silence", "1"),
        |_, _: LinkEvent| {},
    )
    .unwrap()
}

const NEVER: Duration = Duration::from_secs(3600);

fn patient() -> SilenceLimits {
    SilenceLimits {
        ping_after: Duration::from_millis(200),
        probe_after: Duration::from_secs(3),
        path: Duration::from_secs(4),
        control: Duration::from_secs(4),
        stream: Duration::from_secs(4),
        stall: Duration::from_secs(5),
        ..SilenceLimits::default()
    }
}

#[test]
fn a_silent_path_drops_its_control_link_and_the_idle_streams_beside_it() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = SilenceLimits {
        control: NEVER,
        stream: NEVER,
        ..quick()
    };
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    let mut stream = stream_through(&remote);
    assert_eq!(stream.read(SLICE), StreamRead::Idle);

    network.silent.store(true, Ordering::SeqCst);
    assert_eq!(read_until_it_ends(&mut stream), StreamRead::Dropped);
    wait_until("the link noticed the silence", || !link.is_connected());

    network.silent.store(false, Ordering::SeqCst);
    wait_until("the link is back", || link.is_connected());
    assert_eq!(
        link.call("echo", json!({"back": true}), TIMEOUT).unwrap(),
        json!({"back": true})
    );
    assert_eq!(stream_through(&remote).read(SLICE), StreamRead::Idle);
    link.close();
}

#[test]
fn a_new_stream_can_lose_its_first_pong_and_still_notice_the_cut() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = SilenceLimits {
        unanswered: Duration::from_secs(1),
        path: NEVER,
        control: NEVER,
        stream: NEVER,
        ..quick()
    };
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    let mut stream = stream_through(&remote);
    network.kill_the_wire(1);

    assert_eq!(read_until_it_ends(&mut stream), StreamRead::Dropped);
    assert_eq!(
        link.call("echo", json!({"up": true}), TIMEOUT).unwrap(),
        json!({"up": true})
    );
    link.close();
}

#[test]
fn a_silent_path_drops_the_streams_opened_while_the_control_link_was_down() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = SilenceLimits {
        control: NEVER,
        stream: NEVER,
        ..quick()
    };
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    network
        .drops_new_control_links
        .store(true, Ordering::SeqCst);
    network.kill_the_wire(0);
    network.silent.store(true, Ordering::SeqCst);
    wait_until("the link noticed the silence", || !link.is_connected());
    for _ in 0..3 {
        network.silent.store(false, Ordering::SeqCst);
        let mut stream = stream_through(&remote);
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
        network.silent.store(true, Ordering::SeqCst);
        assert_eq!(read_until_it_ends(&mut stream), StreamRead::Dropped);
        assert!(!link.is_connected());
    }
    network.silent.store(false, Ordering::SeqCst);
    network
        .drops_new_control_links
        .store(false, Ordering::SeqCst);
    wait_until("the link is back", || link.is_connected());
    link.close();
}

#[test]
fn a_stream_is_watched_after_the_link_and_endpoint_that_opened_it_are_gone() {
    let server = server_that_pings_every(NEVER);
    let network = Arc::new(Network::default());
    network.hides_client_pings.store(true, Ordering::SeqCst);
    let limits = SilenceLimits {
        control: NEVER,
        stream: NEVER,
        ..quick()
    };
    let link = Link::open_once(
        server.through(&network, limits),
        LinkHello::new("app", "silence", "1"),
        |_, _: LinkEvent| {},
    )
    .unwrap();
    let mut stream = stream_through(&server.through(&network, limits));
    link.close();
    drop(link);
    let unreachable = Endpoint::remote("relay.example", |_| {
        Err::<Held, _>(io::Error::other("the network is down"))
    })
    .unwrap()
    .with_silence_limits(limits);
    assert!(
        DataStream::hello(
            &unreachable,
            SUBPROTOCOL,
            Ticket([1; TICKET_BYTES]),
            TIMEOUT
        )
        .is_err()
    );

    let opened = network.dialed.load(Ordering::SeqCst);
    let deadline = Instant::now() + 3 * TIMEOUT;
    while network.dialed.load(Ordering::SeqCst) < opened + 6 {
        assert!(Instant::now() < deadline, "the idle path was not probed");
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
    network.silent.store(true, Ordering::SeqCst);
    assert_eq!(read_until_it_ends(&mut stream), StreamRead::Dropped);
}

#[test]
fn a_connection_that_dies_alone_is_dropped_without_the_others() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = SilenceLimits {
        path: NEVER,
        ..quick()
    };
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    let mut dies = stream_through(&remote);
    let mut lives = stream_through(&remote);
    network.kill_the_wire(1);
    assert_eq!(read_until_it_ends(&mut dies), StreamRead::Dropped);
    assert_eq!(link.connections(), 1);
    assert_eq!(lives.read(SLICE), StreamRead::Idle);

    network.kill_the_wire(0);
    wait_until("the control link was opened again", || {
        link.connections() == 2
    });
    assert_eq!(lives.read(SLICE), StreamRead::Idle);
    link.close();
}

fn noticed_only_by_unanswered_pings() -> SilenceLimits {
    SilenceLimits {
        path: NEVER,
        unanswered: Duration::from_millis(600),
        control: NEVER,
        stream: NEVER,
        ..quick()
    }
}

#[test]
fn a_cut_that_only_kills_open_connections_is_noticed_by_each_of_them() {
    let server = server_that_pings_every(NEVER);
    let network = Arc::new(Network::default());
    let remote = server.through(&network, noticed_only_by_unanswered_pings());
    let link = link_through(remote.clone());
    let mut streams = [(); 3].map(|()| stream_through(&remote));
    for stream in &mut streams {
        assert_eq!(stream.read(5 * SLICE), StreamRead::Idle);
    }

    network.kill_every_open_wire();
    let mut fresh = stream_through(&remote);
    for stream in &mut streams {
        assert_eq!(read_until_it_ends(stream), StreamRead::Dropped);
    }
    wait_until("the control link was opened again", || {
        link.connections() == 2
    });
    assert_eq!(fresh.read(SLICE), StreamRead::Idle);
    link.close();
}

#[test]
fn answers_slower_than_the_patience_keep_a_healthy_connection() {
    let server = server_that_pings_every(NEVER);
    let network = Arc::new(Network::default());
    let limits = noticed_only_by_unanswered_pings();
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    let mut stream = stream_through(&remote);
    assert_eq!(stream.read(5 * SLICE), StreamRead::Idle);
    let slower = 3 * limits.unanswered;
    network
        .delay_ms
        .store(slower.as_millis() as u64, Ordering::SeqCst);
    let deadline = Instant::now() + 6 * TIMEOUT;
    while network.client_pings.load(Ordering::SeqCst) < 12 {
        assert!(Instant::now() < deadline, "the pings stopped");
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
    assert_eq!(link.connections(), 1);
    link.close();
}

#[test]
fn a_server_busy_with_a_terminal_still_answers_its_pings() {
    let limits = noticed_only_by_unanswered_pings();
    let server = server_whose_pulls_last(4 * limits.unanswered, NEVER);
    let network = Arc::new(Network::default());
    let mut stream = stream_through(&server.through(&network, limits));
    let deadline = Instant::now() + 3 * TIMEOUT;
    while network.client_pings.load(Ordering::SeqCst) < 20 {
        assert!(Instant::now() < deadline, "the pings stopped");
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
}

#[test]
fn a_byte_stream_resumes_after_a_cut_that_only_killed_its_connection() {
    use paneflow_wire::bytes::{self, BYTES_SUBPROTOCOL};

    let server = crate::bytes::server(crate::bytes::echo);
    let network = Arc::new(Network::default());
    let limits = noticed_only_by_unanswered_pings();
    let remote = network.to(server.endpoint.path.clone(), limits);
    let ticket = Ticket([1; TICKET_BYTES]);
    let stream = bytes::open(remote, BYTES_SUBPROTOCOL, ticket, TIMEOUT).unwrap();
    let comes_back = |sent: &[u8]| {
        let mut back = vec![0; sent.len()];
        std::io::Read::read_exact(&mut &stream, &mut back).unwrap();
        assert_eq!(back, sent);
    };
    stream.write_all(b"before").unwrap();
    comes_back(b"before");
    wait_until("the idle stream is asked several times", || {
        network.client_pings.load(Ordering::SeqCst) >= 8
    });
    assert_eq!(
        network.dialed.load(Ordering::SeqCst),
        1,
        "a healthy stream was opened again"
    );
    network.kill_every_open_wire();
    stream.write_all(b"during the cut").unwrap();
    wait_until("the stream resumed", || server.resumed() == 1);
    comes_back(b"during the cut");
}

#[test]
fn an_older_server_that_answers_no_ping_keeps_its_idle_streams() {
    let server = server();
    let network = Arc::new(Network::default());
    network.hides_client_pings.store(true, Ordering::SeqCst);
    let remote = server.through(&network, noticed_only_by_unanswered_pings());
    let mut stream = stream_through(&remote);
    let deadline = Instant::now() + 3 * TIMEOUT;
    while network.server_pings.load(Ordering::SeqCst) < 40 {
        assert!(Instant::now() < deadline, "the pings stopped");
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
}

#[test]
fn an_idle_healthy_connection_is_never_dropped() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = patient();
    let remote = server.through(&network, limits);
    let link = link_through(remote.clone());
    let mut stream = stream_through(&remote);
    let several_limits = 2 * limits.stream.as_millis() / SERVER_PINGS_EVERY.as_millis();
    let deadline = Instant::now() + 3 * TIMEOUT;
    while (network.server_pings.load(Ordering::SeqCst) as u128) < several_limits
        || network.client_pings.load(Ordering::SeqCst) < 20
    {
        assert!(Instant::now() < deadline, "the pings stopped");
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
    assert_eq!(link.connections(), 1);
    assert_eq!(
        network.dialed.load(Ordering::SeqCst),
        2,
        "a healthy path is never probed"
    );
    link.close();
}

#[test]
fn a_client_too_busy_to_read_keeps_its_stream() {
    let server = server();
    let network = Arc::new(Network::default());
    let limits = SilenceLimits {
        stream: Duration::from_millis(400),
        ..quick()
    };
    let remote = server.through(&network, limits);
    let mut stream = stream_through(&remote);
    for _ in 0..3 {
        std::thread::sleep(2 * limits.stream);
        assert_eq!(stream.read(SLICE), StreamRead::Idle);
    }
}

#[test]
fn a_long_answer_over_a_slow_link_keeps_the_connection() {
    let server = server();
    let network = Arc::new(Network::default());
    let link = link_through(server.through(&network, patient()));
    network.trickle.store(true, Ordering::SeqCst);
    let size = 64 * 1024;
    let answer = link
        .call("big", json!({"size": size}), 3 * TIMEOUT)
        .unwrap();
    assert_eq!(answer["fill"].as_str().map(str::len), Some(size));
    assert_eq!(link.connections(), 1);
    link.close();
}

const UPLINK_BYTES_PER_SECOND: usize = 100 * 1024;
const UPLINK_CHUNK: usize = 1024;

type Delivery = Box<dyn FnOnce() + Send>;

struct SharedLogin {
    uplink: SyncSender<(usize, Delivery)>,
    discarded: AtomicUsize,
    opens: AtomicUsize,
    deaf: AtomicBool,
}

impl SharedLogin {
    fn queue(&self, bytes: usize, delivery: Delivery) {
        self.uplink.send((bytes, delivery)).unwrap();
    }

    fn start() -> Arc<Self> {
        let (uplink, queued) = sync_channel::<(usize, Delivery)>(1 << 16);
        std::thread::spawn(move || {
            for (bytes, deliver) in queued {
                std::thread::sleep(Duration::from_secs_f64(
                    bytes as f64 / UPLINK_BYTES_PER_SECOND as f64,
                ));
                deliver();
            }
        });
        Arc::new(Self {
            uplink,
            discarded: AtomicUsize::new(0),
            opens: AtomicUsize::new(0),
            deaf: AtomicBool::new(false),
        })
    }

    fn endpoint(self: &Arc<Self>, server: PathBuf, limits: SilenceLimits) -> Endpoint {
        let login = Arc::clone(self);
        Endpoint::remote("one-queue.example", move |timeout| {
            let (opened, answer) = sync_channel(1);
            login.opens.fetch_add(1, Ordering::SeqCst);
            login
                .uplink
                .send((
                    64,
                    Box::new(move || {
                        let _ = opened.try_send(());
                    }),
                ))
                .unwrap();
            if answer.recv_timeout(timeout).is_err() {
                login.discarded.fetch_add(1, Ordering::SeqCst);
                return Err(io::ErrorKind::TimedOut.into());
            }
            let (recv, send) = Duplex::connect(&server, TIMEOUT)?.split();
            Ok(QueuedStream {
                login: Arc::clone(&login),
                recv: Mutex::new(recv),
                send: Arc::new(Mutex::new(send)),
            })
        })
        .unwrap()
        .with_silence_limits(limits)
    }
}

struct QueuedStream {
    login: Arc<SharedLogin>,
    recv: Mutex<RecvHalf>,
    send: Arc<Mutex<SendHalf>>,
}

impl RemoteStream for QueuedStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if self.login.deaf.load(Ordering::SeqCst) {
            std::thread::sleep(timeout.min(SLICE));
            return Err(io::ErrorKind::TimedOut.into());
        }
        lock(&self.recv).recv(buffer, Instant::now() + timeout)
    }

    fn send_all(&self, payload: &[u8], _: Duration) -> io::Result<()> {
        for chunk in payload.chunks(UPLINK_CHUNK) {
            let (send, chunk) = (Arc::clone(&self.send), chunk.to_vec());
            let deliver = move || drop(lock(&send).send_all(&chunk, TIMEOUT));
            self.login.queue(UPLINK_CHUNK, Box::new(deliver));
        }
        Ok(())
    }

    fn break_off(&self) {
        lock(&self.send).peer().break_off();
    }
}

fn sixty_four_kib_times(count: usize) -> String {
    "x".repeat(count * 64 * 1024)
}

#[test]
fn an_upload_that_fills_a_shared_login_is_not_taken_for_silence() {
    let server = server();
    let login = SharedLogin::start();
    let limits = SilenceLimits {
        path: Duration::from_millis(1500),
        control: Duration::from_secs(2),
        slowest_upload: 64 * 1024,
        ..quick()
    };
    let link = link_through(login.endpoint(server.endpoint.path.clone(), limits));
    let image = sixty_four_kib_times(6);
    let answer = link.call("echo", json!({"image": image}), TIMEOUT).unwrap();
    assert_eq!(answer["image"].as_str(), Some(image.as_str()));
    assert_eq!(link.connections(), 1);
    assert_eq!(login.discarded.load(Ordering::SeqCst), 0);
    link.close();
}

#[test]
fn a_probe_that_waits_behind_an_upload_never_discards_the_login() {
    let server = server();
    let login = SharedLogin::start();
    let limits = SilenceLimits {
        path: Duration::from_secs(2),
        control: NEVER,
        slowest_upload: u32::MAX,
        ..quick()
    };
    let remote = login.endpoint(server.endpoint.path.clone(), limits);
    let link = link_through(remote.clone());
    let mut stream = stream_through(&remote);
    std::thread::scope(|scope| {
        login.deaf.store(true, Ordering::SeqCst);
        let upload = scope.spawn(|| {
            let image = sixty_four_kib_times(8);
            link.call("echo", json!({"image": image}), TIMEOUT)
        });
        wait_until("the probe is waiting", || {
            login.opens.load(Ordering::SeqCst) == 3
        });
        login.deaf.store(false, Ordering::SeqCst);
        while !upload.is_finished() {
            assert_eq!(stream.read(SLICE), StreamRead::Idle);
        }
        upload.join().unwrap().unwrap();
    });
    assert_eq!(link.connections(), 1);
    assert_eq!(login.discarded.load(Ordering::SeqCst), 0);
    link.close();
}
