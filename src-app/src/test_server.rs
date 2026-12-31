use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_host::SessionHost;
use paneflow_host::server::ServerHandle;
use paneflow_wire::SilenceLimits;
use paneflow_wire::link::{Link, LinkHello};
use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf, is_timeout};
use serde_json::{Value, json};

const OPEN_PATIENCE: Duration = Duration::from_secs(30);

pub(crate) fn listen_until_a_line_comes() -> String {
    let program = std::env::current_exe().expect("the test binary");
    format!(
        "\"{}\" --exact test_server::tests::a_program_that_listens --ignored --nocapture\r",
        program.display()
    )
}

const LAST_EMPTY_BLOCK: [u8; 9] = [0x00, 0x00, 0xff, 0xff, 0x01, 0x00, 0x00, 0xff, 0xff];

pub(crate) struct WireFrame {
    pub(crate) is_text: bool,
    pub(crate) content_at: usize,
    pub(crate) end: usize,
    pub(crate) content: Vec<u8>,
}

pub(crate) fn first_frame(bytes: &[u8]) -> Option<WireFrame> {
    let (&kind, &length) = (bytes.first()?, bytes.get(1)?);
    if kind & 0x80 == 0 {
        return None;
    }
    let (length, header): (usize, usize) = match length & 0x7f {
        126 => (
            usize::from(u16::from_be_bytes(bytes.get(2..4)?.try_into().ok()?)),
            4,
        ),
        127 => (
            usize::try_from(u64::from_be_bytes(bytes.get(2..10)?.try_into().ok()?)).ok()?,
            10,
        ),
        short => (usize::from(short), 2),
    };
    let masked = bytes[1] & 0x80 != 0;
    let content_at = if masked { header + 4 } else { header };
    let end = content_at.checked_add(length)?;
    let mut content = bytes.get(content_at..end)?.to_vec();
    if masked {
        for (index, byte) in content.iter_mut().enumerate() {
            *byte ^= bytes[header + index % 4];
        }
    }
    if kind & 0x40 != 0 {
        content.extend_from_slice(&LAST_EMPTY_BLOCK);
        let mut inflated = Vec::new();
        io::Read::read_to_end(
            &mut flate2::read::DeflateDecoder::new(content.as_slice()),
            &mut inflated,
        )
        .expect("a compressed frame inflates");
        content = inflated;
    }
    Some(WireFrame {
        is_text: kind & 0x0f == 1,
        content_at,
        end,
        content,
    })
}

pub(crate) fn frame_content(sent: &[u8]) -> (usize, Vec<u8>) {
    first_frame(sent).map_or_else(Default::default, |frame| (frame.content_at, frame.content))
}

enum Serving {
    Local(ServerHandle),
    WithListeners {
        stop: std::sync::mpsc::Sender<()>,
        stopping: std::thread::JoinHandle<()>,
        served: std::thread::JoinHandle<io::Result<()>>,
    },
}

impl Serving {
    fn with_listeners(host: &Arc<SessionHost>, endpoint: &Path) -> Self {
        use paneflow_host::server::{ServeOptions, end_once, serve_with};

        let shutdown = Arc::new(AtomicBool::new(false));
        let (stop, asked) = std::sync::mpsc::channel();
        let stopping = end_once(Arc::clone(host), Arc::clone(&shutdown), move || {
            let _ = asked.recv();
        })
        .expect("a thread that stops the server");
        let (ready, answers) = std::sync::mpsc::channel();
        let (host, endpoint) = (Arc::clone(host), endpoint.to_path_buf());
        let served = std::thread::spawn(move || {
            serve_with(host, &endpoint, shutdown, ServeOptions::default(), || {
                ready.send(()).map_err(io::Error::other)
            })
        });
        answers
            .recv_timeout(OPEN_PATIENCE)
            .expect("the server answers");
        Self::WithListeners {
            stop,
            stopping,
            served,
        }
    }

    fn stop(self) {
        match self {
            Self::Local(handle) => {
                let _ = handle.stop();
            }
            Self::WithListeners {
                stop,
                stopping,
                served,
            } => {
                let _ = stop.send(());
                let _ = stopping.join();
                let _ = served.join();
            }
        }
    }
}

pub(crate) struct TestServer {
    pub(crate) endpoint: PathBuf,
    host: Arc<SessionHost>,
    serving: Option<Serving>,
    worker: Option<paneflow_serve::worker::RunningWorker>,
}

impl TestServer {
    pub(crate) fn start(home: &Path) -> Self {
        Self::start_after(home, |_| {})
    }

    pub(crate) fn start_with_its_listeners(home: &Path) -> Self {
        Self::start_serving(home, |_| {}, Serving::with_listeners)
    }

    pub(crate) fn start_after(home: &Path, before_it_answers: impl FnOnce(&SessionHost)) -> Self {
        Self::start_serving(home, before_it_answers, |host, endpoint| {
            let deadline = Instant::now() + OPEN_PATIENCE;
            loop {
                match ServerHandle::spawn(Arc::clone(host), endpoint.to_path_buf()) {
                    Ok(handle) => break Serving::Local(handle),
                    Err(error)
                        if cfg!(windows)
                            && error.kind() == std::io::ErrorKind::AddrInUse
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => panic!("the server could not listen: {error}"),
                }
            }
        })
    }

    fn start_serving(
        home: &Path,
        before_it_answers: impl FnOnce(&SessionHost),
        serve: impl FnOnce(&Arc<SessionHost>, &Path) -> Serving,
    ) -> Self {
        let endpoint = paneflow_home::host_endpoint_path(home);
        let deadline = Instant::now() + OPEN_PATIENCE;
        let host = loop {
            match SessionHost::open(home, &endpoint, paneflow_host::HostTimings::default()) {
                Ok(host) => break host,
                Err(error) => {
                    assert!(
                        Instant::now() < deadline,
                        "the server's host part never opened: {error}"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        let launching = paneflow_serve::Launching {
            first_load_wait: OPEN_PATIENCE,
            ..paneflow_serve::Launching::default()
        };
        let worker = paneflow_serve::open_with(&host, launching).expect("the worker part opens");
        host.serve_worker_lane(worker.control_lane());
        before_it_answers(&host);
        let serving = serve(&host, &endpoint);
        Self {
            endpoint,
            host,
            serving: Some(serving),
            worker: Some(worker),
        }
    }

    pub(crate) fn host(&self) -> &SessionHost {
        &self.host
    }

    pub(crate) fn worker(&self) -> &Arc<paneflow_serve::server::Worker> {
        self.worker.as_ref().expect("the worker runs").worker()
    }

    pub(crate) fn restore_every_terminal(&self) {
        if let Some(worker) = &self.worker {
            worker
                .worker()
                .restore_sessions(paneflow_serve::surface_types::Restored::Everything, || ());
        }
    }

    pub(crate) fn stop(mut self) {
        self.shut();
    }

    fn shut(&mut self) {
        let Some(serving) = self.serving.take() else {
            return;
        };
        serving.stop();
        crate::control_link::forget(&self.endpoint);
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        self.host.retire();
        self.host.wake_followers();
        let deadline = Instant::now() + OPEN_PATIENCE;
        let mut owners = Arc::strong_count(&self.host);
        while owners > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            owners = Arc::strong_count(&self.host);
        }
        if !std::thread::panicking() {
            assert_eq!(
                owners, 1,
                "a test server still shares its host after it stopped"
            );
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shut();
    }
}

pub(crate) struct Withheld {
    file: PathBuf,
    #[cfg(windows)]
    held: std::fs::File,
    #[cfg(unix)]
    aside: PathBuf,
}

#[cfg(windows)]
impl Withheld {
    pub(crate) fn new(file: PathBuf, _: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_DELETE)
            .open(&file)
            .unwrap();
        Self { file, held }
    }

    pub(crate) fn give_back(self) {
        assert!(self.file.exists());
        drop(self.held);
    }
}

#[cfg(unix)]
impl Withheld {
    pub(crate) fn new(file: PathBuf, home: &Path) -> Self {
        let aside = home.join("record.aside");
        std::fs::hard_link(&file, &aside).unwrap();
        let folder = home.join("record.folder");
        std::os::unix::fs::symlink(home, &folder).unwrap();
        std::fs::rename(&folder, &file).unwrap();
        Self { file, aside }
    }

    pub(crate) fn give_back(self) {
        std::fs::rename(&self.aside, &self.file).unwrap();
    }
}

pub(crate) fn call(endpoint: &Path, method: &str, params: Value, patience: Duration) -> Value {
    try_call(endpoint, method, params, patience).unwrap_or_else(|error| panic!("{method}: {error}"))
}

pub(crate) fn try_call(
    endpoint: &Path,
    method: &str,
    params: Value,
    patience: Duration,
) -> Result<Value, String> {
    let link = Link::open(
        endpoint,
        LinkHello::new("cli", "paneflow-test", "test"),
        |_, _| {},
    )
    .unwrap_or_else(|error| panic!("the server answers: {error}"));
    let answered = link.call_once_placed(method, params, patience);
    link.close();
    answered.map_err(|error| error.to_string())
}

pub(crate) struct Network {
    server: std::net::SocketAddr,
    address: std::net::SocketAddr,
    up: Arc<AtomicBool>,
    silent: Arc<AtomicBool>,
    dials: Arc<AtomicUsize>,
    open: Arc<Mutex<Vec<TcpStream>>>,
    dead: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl Network {
    pub(crate) fn to(server: std::net::SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let network = Self {
            server,
            address: listener.local_addr().unwrap(),
            up: Arc::new(AtomicBool::new(true)),
            silent: Arc::default(),
            dials: Arc::default(),
            open: Arc::default(),
            dead: Arc::default(),
        };
        let (reached, all_dead) = (network.address.to_string(), Arc::clone(&network.dead));
        let (up, silent, dials, open) = (
            Arc::clone(&network.up),
            Arc::clone(&network.silent),
            Arc::clone(&network.dials),
            Arc::clone(&network.open),
        );
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { return };
                dials.fetch_add(1, Ordering::AcqRel);
                if !up.load(Ordering::Acquire) {
                    continue;
                }
                let Ok(server) = TcpStream::connect(server) else {
                    continue;
                };
                let dead = Arc::new(AtomicBool::new(false));
                all_dead.lock().unwrap().push(Arc::clone(&dead));
                let names = [reached.clone(), server.peer_addr().unwrap().to_string()];
                for (from, to) in [(&client, &server), (&server, &client)] {
                    let (from, to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    let (silent, dead) = (Arc::clone(&silent), Arc::clone(&dead));
                    let names = names.clone();
                    std::thread::spawn(move || carry(from, to, &names, &silent, &dead));
                }
                open.lock().unwrap().extend([client, server]);
            }
        });
        network
    }

    pub(crate) fn another_way(&self) -> Self {
        Self::to(self.server)
    }

    pub(crate) fn cut(&self) {
        self.up.store(false, Ordering::Release);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(crate) fn kill_open_connections_silently(&self) {
        for dead in self.dead.lock().unwrap().drain(..) {
            dead.store(true, Ordering::Release);
        }
    }

    pub(crate) fn go_silent(&self) {
        self.silent.store(true, Ordering::Release);
    }

    pub(crate) fn speak_again(&self) {
        self.silent.store(false, Ordering::Release);
    }

    pub(crate) fn restore(&self) {
        self.up.store(true, Ordering::Release);
    }

    pub(crate) fn saved_as_a_host(
        &self,
        entry: &paneflow_host::pairing::Entry,
    ) -> paneflow_api::methods::hosts::Host {
        paneflow_api::methods::hosts::Host {
            endpoints: vec![format!("wss://{}", self.address)],
            ..self.saved_as_a_direct_address(&format!(
                "{}{}",
                paneflow_api::methods::hosts::PAIRED_PREFIX,
                entry.fingerprint()
            ))
        }
    }

    pub(crate) fn saved_as_a_direct_address(&self, id: &str) -> paneflow_api::methods::hosts::Host {
        paneflow_api::methods::hosts::Host {
            id: id.into(),
            label: "Studio".into(),
            endpoints: vec![format!("ws://{}", self.address)],
            ..Default::default()
        }
    }

    pub(crate) fn dials(&self) -> usize {
        self.dials.load(Ordering::Acquire)
    }
}

fn naming_the_server(first: &[u8], names: &[String; 2]) -> Vec<u8> {
    if !first.starts_with(b"GET ") {
        return first.to_vec();
    }
    let [relay, server] = names;
    String::from_utf8_lossy(first)
        .replacen(relay.as_str(), server, 1)
        .into_bytes()
}

fn carry(
    mut from: TcpStream,
    mut to: TcpStream,
    names: &[String; 2],
    silent: &AtomicBool,
    dead: &AtomicBool,
) {
    use std::io::{Read, Write};
    let mut bytes = [0; 16 * 1024];
    let is_dead = || {
        if silent.load(Ordering::Acquire) {
            dead.store(true, Ordering::Release);
        }
        dead.load(Ordering::Acquire)
    };
    loop {
        let read = from.read(&mut bytes);
        if is_dead() {
            if matches!(read, Ok(0) | Err(_)) {
                return;
            }
            continue;
        }
        let Ok(count @ 1..) = read else { break };
        if to
            .write_all(&naming_the_server(&bytes[..count], names))
            .is_err()
        {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

pub(crate) fn pairing_address() -> std::net::SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

pub(crate) fn pair_through(
    network: &Network,
    server: &TestServer,
    device_home: &Path,
) -> (paneflow_host::pairing::Entry, Value) {
    let ask = |method: &str, params| call(&server.endpoint, method, params, OPEN_PATIENCE);
    let opened = ask("server.pairing.open", json!({"name": "Studio"}));
    let invitation = opened["link"]
        .as_str()
        .unwrap()
        .replace(&network.server.to_string(), &network.address.to_string());
    let pending = paneflow_host::pairing::Device::generate()
        .unwrap()
        .begin(&invitation, "Laptop")
        .unwrap();
    let device = json!({"device_id": pending.request.device_id});
    ask("server.pairing.confirm", device.clone());
    (pending.wait(device_home).unwrap(), device)
}

pub(crate) struct AnswerCuts {
    asks: fn(&[u8]) -> bool,
    planned: Mutex<std::collections::VecDeque<usize>>,
    refuses: AtomicBool,
    made: AtomicUsize,
    last_to_ask: Mutex<Option<paneflow_wire::Peer>>,
}

impl AnswerCuts {
    pub(crate) fn to_what(asks: fn(&[u8]) -> bool) -> Arc<Self> {
        Arc::new(Self {
            asks,
            planned: Mutex::default(),
            refuses: AtomicBool::new(false),
            made: AtomicUsize::new(0),
            last_to_ask: Mutex::default(),
        })
    }

    pub(crate) fn plan(&self, bytes_let_through: &[usize]) {
        self.planned.lock().unwrap().extend(bytes_let_through);
    }

    pub(crate) fn is_plan_done(&self) -> bool {
        self.planned.lock().unwrap().is_empty()
    }

    pub(crate) fn made(&self) -> usize {
        self.made.load(Ordering::Acquire)
    }

    pub(crate) fn refuse_past_the_plan(&self, refuses: bool) {
        self.refuses.store(refuses, Ordering::Release);
    }

    pub(crate) fn cut_the_last_to_ask(&self) {
        if let Some(peer) = &*self.last_to_ask.lock().unwrap() {
            peer.break_off();
        }
    }

    pub(crate) fn endpoint(self: &Arc<Self>, server: &Path) -> paneflow_wire::Endpoint {
        let (cuts, server) = (Arc::clone(self), server.to_path_buf());
        paneflow_wire::Endpoint::remote("lab", move |timeout| {
            let duplex = paneflow_wire::Duplex::connect(&server, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            Ok(AnswerCutWire {
                cuts: Arc::clone(&cuts),
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                left: Mutex::new(None),
            })
        })
        .unwrap()
    }
}

struct AnswerCutWire {
    cuts: Arc<AnswerCuts>,
    peer: paneflow_wire::Peer,
    reader: Mutex<RecvHalf>,
    writer: Mutex<SendHalf>,
    left: Mutex<Option<usize>>,
}

impl AnswerCutWire {
    fn cut(&self) -> io::Error {
        self.cuts.made.fetch_add(1, Ordering::AcqRel);
        self.peer.break_off();
        io::ErrorKind::ConnectionReset.into()
    }
}

impl RemoteStream for AnswerCutWire {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if *self.left.lock().unwrap() == Some(0) {
            return Err(self.cut());
        }
        let count = self
            .reader
            .lock()
            .unwrap()
            .recv(buffer, Instant::now() + timeout)?;
        let mut left = self.left.lock().unwrap();
        let Some(left) = left.as_mut() else {
            return Ok(count);
        };
        if *left == 0 {
            return Err(self.cut());
        }
        let through = count.min(*left);
        *left -= through;
        Ok(through)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        if (self.cuts.asks)(payload) {
            let planned = self.cuts.planned.lock().unwrap().pop_front();
            if planned.is_none() && self.cuts.refuses.load(Ordering::Acquire) {
                self.peer.break_off();
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            *self.left.lock().unwrap() = planned;
            *self.cuts.last_to_ask.lock().unwrap() = Some(self.peer.clone());
        }
        self.writer.lock().unwrap().send_all(payload, timeout)
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}

#[derive(Default)]
pub(crate) struct OldServer {
    answered: Mutex<usize>,
}

impl RemoteStream for OldServer {
    fn recv(&self, buffer: &mut [u8], _: Duration) -> io::Result<usize> {
        const ANSWER: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700}}\n";
        let mut answered = self.answered.lock().unwrap();
        let left = &ANSWER[*answered..];
        let count = left.len().min(buffer.len());
        buffer[..count].copy_from_slice(&left[..count]);
        *answered += count;
        Ok(count)
    }

    fn send_all(&self, _: &[u8], _: Duration) -> io::Result<()> {
        Ok(())
    }

    fn break_off(&self) {}
}

#[derive(Default)]
pub(crate) struct Relay {
    pub(crate) offline: AtomicBool,
    pub(crate) mute: AtomicBool,
    pub(crate) server_refuses_a_held_stream: AtomicBool,
    pub(crate) drops_new_control_links: AtomicBool,
    pub(crate) ignores_new_control_links: AtomicBool,
    pub(crate) dialed: AtomicUsize,
    pub(crate) lag_ms: AtomicU64,
    pub(crate) speaks: AtomicU32,
    wires: Mutex<Vec<Arc<Wire>>>,
}

impl Relay {
    pub(crate) fn to(
        self: &Arc<Self>,
        name: &str,
        server: &Path,
        limits: SilenceLimits,
    ) -> paneflow_wire::Endpoint {
        let (relay, server) = (Arc::clone(self), server.to_path_buf());
        paneflow_wire::Endpoint::remote(name, move |timeout| {
            if relay.offline.load(Ordering::Acquire) {
                return Err(io::Error::other("the network is down"));
            }
            let duplex = paneflow_wire::Duplex::connect(&server, timeout)?;
            relay.dialed.fetch_add(1, Ordering::AcqRel);
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            let wire = Arc::new(Wire {
                relay: Arc::clone(&relay),
                peer,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                mute: AtomicBool::new(false),
                hung_up: AtomicBool::new(false),
                refusal: Mutex::default(),
            });
            relay.wires.lock().unwrap().push(Arc::clone(&wire));
            Ok(HeldWire(wire))
        })
        .unwrap()
        .with_silence_limits(limits)
    }

    pub(crate) fn silence_every_open_wire(&self) {
        self.silence_wires_from(0);
    }

    pub(crate) fn silence_every_wire_but_the_first(&self) {
        self.silence_wires_from(1);
    }

    fn silence_wires_from(&self, first: usize) {
        for wire in &self.wires.lock().unwrap()[first..] {
            wire.mute.store(true, Ordering::Release);
        }
    }

    pub(crate) fn tell_the_server_who_hung_up(&self) {
        self.server_refuses_a_held_stream
            .store(false, Ordering::Release);
        self.wires.lock().unwrap().retain(|wire| {
            let mute = wire.is_mute();
            if mute {
                wire.peer.break_off();
            }
            !mute
        });
    }
}

struct Wire {
    relay: Arc<Relay>,
    peer: paneflow_wire::Peer,
    reader: Mutex<RecvHalf>,
    writer: Mutex<SendHalf>,
    mute: AtomicBool,
    hung_up: AtomicBool,
    refusal: Mutex<Vec<u8>>,
}

impl Wire {
    fn is_mute(&self) -> bool {
        if self.relay.mute.load(Ordering::Acquire) {
            self.mute.store(true, Ordering::Release);
        }
        self.mute.load(Ordering::Acquire)
    }
}

fn opens_a_control_link(payload: &[u8]) -> bool {
    payload.starts_with(b"GET /api/control ")
}

fn claiming_revision(payload: &[u8], older: u32) -> Vec<u8> {
    const COMPRESSED: u8 = 0x40;
    let mut payload = payload.to_vec();
    let Some(frame) = first_frame(&payload)
        .filter(|frame| older != 0 && frame.is_text && payload[0] & COMPRESSED == 0)
    else {
        return payload;
    };
    let text = String::from_utf8_lossy(&frame.content);
    let named = format!("\"api_revision\":{}", paneflow_api::history::API_REVISION);
    if let Some(at) = text.find(&named) {
        let older = format!("\"api_revision\":{older:>2}");
        for (index, (was, is)) in named.bytes().zip(older.bytes()).enumerate() {
            payload[frame.content_at + at + index] ^= was ^ is;
        }
    }
    payload
}

fn is_a_resume(payload: &[u8]) -> bool {
    const MASKED_BINARY: u8 = 0x82;
    const MASKED: u8 = 0x80;
    let &[MASKED_BINARY, length, key, _, _, _, first, ..] = payload else {
        return false;
    };
    length & MASKED != 0
        && usize::from(length & !MASKED) == paneflow_wire::data::RESUME_BYTES
        && first ^ key == paneflow_wire::data::RESUME
}

struct HeldWire(Arc<Wire>);

impl RemoteStream for HeldWire {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let wire = &self.0;
        let deadline = Instant::now() + timeout;
        loop {
            if wire.hung_up.load(Ordering::Acquire) {
                return Ok(0);
            }
            let refusal = std::mem::take(&mut *wire.refusal.lock().unwrap());
            if !refusal.is_empty() {
                buffer[..refusal.len()].copy_from_slice(&refusal);
                return Ok(refusal.len());
            }
            let slice = deadline.min(Instant::now() + Duration::from_millis(20));
            let read = wire.reader.lock().unwrap().recv(buffer, slice);
            match read {
                Ok(count) if count > 0 && wire.is_mute() => {}
                Err(error) if is_timeout(&error) && Instant::now() < deadline => {}
                read => return read,
            }
        }
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        let wire = &self.0;
        if opens_a_control_link(payload) {
            let relay = &wire.relay;
            if relay.drops_new_control_links.load(Ordering::Acquire) {
                return Err(io::Error::other("the connection was reset"));
            }
            if relay.ignores_new_control_links.load(Ordering::Acquire) {
                wire.mute.store(true, Ordering::Release);
            }
        }
        if wire.is_mute() {
            return Ok(());
        }
        if wire
            .relay
            .server_refuses_a_held_stream
            .load(Ordering::Acquire)
            && is_a_resume(payload)
        {
            use paneflow_wire::data::{REJECT, Reject};
            *wire.refusal.lock().unwrap() = vec![0x82, 2, REJECT, Reject::AlreadyConnected as u8];
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(
            wire.relay.lag_ms.load(Ordering::Acquire),
        ));
        let payload = claiming_revision(payload, wire.relay.speaks.load(Ordering::Acquire));
        wire.writer.lock().unwrap().send_all(&payload, timeout)
    }

    fn break_off(&self) {
        self.0.hung_up.store(true, Ordering::Release);
        if !self.0.is_mute() {
            self.0.peer.break_off();
        }
    }
}

impl Drop for HeldWire {
    fn drop(&mut self) {
        self.break_off();
        if !self.0.is_mute() {
            let mut wires = self.0.relay.wires.lock().unwrap();
            wires.retain(|wire| !Arc::ptr_eq(wire, &self.0));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "typed in a terminal by the tests that watch its ports"]
    fn a_program_that_listens() {
        let _held = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
