use std::io::Read as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_wire::bytes::{
    self, BYTES_SUBPROTOCOL, ByteStream, BytesOpening, CLOSE_POLICY, EndCode, Keeper,
    LARGEST_WINDOW, ResumeTokens, SHARED_WINDOWS, SMALLEST_WINDOW, StreamLink, StreamMemory,
};
use paneflow_wire::client::Socket;
use paneflow_wire::data::{
    self, CLOSE_STREAM_ENDED, DATA_PATH, DataLimits, DataProvider, DataStream, Handshake,
    MAX_STREAM_MESSAGE, Reject, Served, Ticket, Token, WELCOME_BYTES, Welcome,
};
use paneflow_wire::ws::{Message, MessageRead};
use paneflow_wire::{Duplex, FrontDoor, FrontDoorLimits, Peer};

use crate::common::{self, TIMEOUT, endpoint, listen, wait_until};
use crate::cutting_link::{Cut, Cuts};
use crate::memory::LIVE;

const HUNDRED_MIB: u64 = 100 * 1024 * 1024;
const TICKET: Ticket = Ticket([5; 16]);

type Serve = Arc<dyn Fn(ByteStream) + Send + Sync>;

struct Streams {
    serve: Serve,
    memory: Arc<StreamMemory>,
    window: Duration,
    links: Mutex<Vec<(StreamLink, ResumeTokens)>>,
    opened: Mutex<Vec<StreamLink>>,
    resumed: AtomicUsize,
}

struct NoKeeper;

impl Keeper for NoKeeper {
    fn must_end(&mut self) -> Option<EndCode> {
        None
    }

    fn left(&mut self, _finished: bool) {}
}

impl DataProvider for Streams {
    fn open(&self, _: &Peer, _: &str, handshake: Handshake) -> Result<Served, Reject> {
        let mut links = self.links.lock().unwrap();
        let (link, token, count) = match handshake {
            Handshake::Hello { .. } => {
                let (link, stream) = StreamLink::open(self.window, &self.memory);
                let serve = Arc::clone(&self.serve);
                std::thread::spawn(move || serve(stream));
                self.opened.lock().unwrap().push(link.clone());
                let token = Token::random();
                links.push((link.clone(), ResumeTokens::starting_with(token)));
                (link, token, 0)
            }
            Handshake::Resume { token, count } => {
                let (link, tokens) = links
                    .iter_mut()
                    .find(|(link, tokens)| tokens.accept(&token, link.is_newest_welcome_proven()))
                    .ok_or(Reject::Unknown)?;
                self.resumed.fetch_add(1, Ordering::SeqCst);
                (link.clone(), tokens.renew(&token), count)
            }
        };
        let attached = link.attach(count)?;
        Ok(Served::Bytes(BytesOpening {
            welcome: Welcome {
                token,
                resume_window_ms: u32::try_from(self.window.as_millis()).unwrap(),
                nonce: 7,
            },
            link,
            attached,
            keeper: Box::new(NoKeeper),
        }))
    }
}

pub(crate) struct Server {
    pub(crate) endpoint: common::Endpoint,
    streams: Arc<Streams>,
}

fn server_with(
    window: Duration,
    memory: usize,
    serve: impl Fn(ByteStream) + Send + Sync + 'static,
) -> Server {
    let streams = Arc::new(Streams {
        serve: Arc::new(serve),
        memory: StreamMemory::new(memory),
        window,
        links: Mutex::default(),
        opened: Mutex::default(),
        resumed: AtomicUsize::new(0),
    });
    let provider = Arc::clone(&streams);
    let door = FrontDoor::new(FrontDoorLimits::default()).websocket(
        DATA_PATH,
        BYTES_SUBPROTOCOL,
        Arc::new(move |upgrade| data::serve(&*provider, upgrade, DataLimits::default())),
    );
    let endpoint = endpoint();
    listen(&endpoint.path, move |stream| {
        door.serve(Duplex::accepted(stream, Vec::new()).unwrap());
    });
    Server { endpoint, streams }
}

pub(crate) fn server(serve: impl Fn(ByteStream) + Send + Sync + 'static) -> Server {
    server_with(Duration::from_secs(60), SHARED_WINDOWS, serve)
}

impl Server {
    pub(crate) fn resumed(&self) -> usize {
        self.streams.resumed.load(Ordering::SeqCst)
    }

    fn open(&self) -> ByteStream {
        bytes::open(&*self.endpoint.path, BYTES_SUBPROTOCOL, TICKET, TIMEOUT).unwrap()
    }

    fn raw(&self) -> Socket {
        self.raw_with(&Handshake::Hello {
            ticket: TICKET,
            behind: None,
        })
        .0
    }

    fn raw_with(&self, handshake: &Handshake) -> (Socket, Welcome, u64) {
        let mut socket = DataStream::open_raw(
            &*self.endpoint.path,
            BYTES_SUBPROTOCOL,
            &handshake.encode(),
            TIMEOUT,
        )
        .unwrap();
        let Message::Binary(greeting) = next(&mut socket) else {
            panic!("no WELCOME");
        };
        let welcome = Welcome::decode(&greeting[..WELCOME_BYTES]).unwrap();
        let received = u64::from_le_bytes(greeting[WELCOME_BYTES..].try_into().unwrap());
        (socket, welcome, received)
    }
}

fn next(socket: &mut Socket) -> Message {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match socket.reader().read(MAX_STREAM_MESSAGE, deadline).unwrap() {
            MessageRead::Message(message) => return message,
            MessageRead::Idle => assert!(Instant::now() < deadline, "nothing arrived"),
            MessageRead::Eof => panic!("the server hung up"),
        }
    }
}

fn next_close(socket: &mut Socket) -> (u16, String) {
    loop {
        if let Message::Close(reason) = next(socket) {
            return reason.unwrap();
        }
    }
}

fn pattern(position: u64) -> u8 {
    let block = position / 8;
    let mixed = (block ^ (block >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    mixed.to_le_bytes()[usize::try_from(position % 8).unwrap()]
}

fn send_pattern(stream: &ByteStream, from: u64, count: u64) {
    let mut position = from;
    while position < from + count {
        let size = (from + count - position).min(100_003);
        let chunk: Vec<u8> = (position..position + size).map(pattern).collect();
        stream.write_all(&chunk).unwrap();
        position += size;
    }
}

fn read_pattern(stream: &ByteStream) -> u64 {
    let mut buffer = vec![0; 128 * 1024];
    let mut position = 0;
    loop {
        let count = stream.read(&mut buffer).unwrap();
        if count == 0 {
            return position;
        }
        for byte in &buffer[..count] {
            assert_eq!(*byte, pattern(position), "at {position}");
            position += 1;
        }
    }
}

pub(crate) fn echo(stream: ByteStream) {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => stream.write_all(&buffer[..count]).unwrap(),
            Err(_) => return,
        }
    }
    stream.end(EndCode::Ok);
}

#[test]
fn a_hundred_mebibytes_come_back_intact_across_cuts_in_the_middle_of_a_frame_each_way() {
    let server = server(echo);
    let cuts = Cuts::planned(&[
        Cut::AfterSending(50_001),
        Cut::AfterReceiving(70_003),
        Cut::AfterSending(31 * 1024 * 1024 + 77),
        Cut::AfterReceiving(23 * 1024 * 1024 + 4_099),
    ]);
    let wire = cuts.endpoint("echo", &server.endpoint.path);
    let stream = bytes::open(wire, BYTES_SUBPROTOCOL, TICKET, TIMEOUT).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            send_pattern(&stream, 0, HUNDRED_MIB);
            stream.finish_writing();
        });
        assert_eq!(read_pattern(&stream), HUNDRED_MIB);
    });
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    assert_eq!(cuts.made(), 4);
    assert_eq!(server.streams.resumed.load(Ordering::SeqCst), 4);
    drop(stream);
    wait_until("the server gives back every window", || {
        server.streams.memory.granted() == 0
    });
}

#[test]
fn closing_one_direction_leaves_the_other_running_to_its_own_end() {
    const REPLY: u64 = 3 * 1024 * 1024;
    let server = server(|stream| {
        let asked = read_pattern(&stream);
        send_pattern(&stream, 0, asked + REPLY);
        stream.end(EndCode::Ok);
    });
    let stream = server.open();
    send_pattern(&stream, 0, 1000);
    stream.finish_writing();
    assert!(stream.write_all(b"late").is_err());
    assert_eq!(read_pattern(&stream), 1000 + REPLY);
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);

    let taken = Arc::new(AtomicU64::new(0));
    let total = Arc::clone(&taken);
    let server = self::server(move |stream| {
        stream.finish_writing();
        total.store(read_pattern(&stream), Ordering::SeqCst);
        stream.end(EndCode::Ok);
    });
    let stream = server.open();
    assert_eq!(stream.read(&mut [0; 10]).unwrap(), 0);
    assert_eq!(stream.ended(), None, "only one direction is closed");
    send_pattern(&stream, 0, REPLY);
    stream.finish_writing();
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
    assert_eq!(taken.load(Ordering::SeqCst), REPLY);
}

#[test]
fn a_reader_that_waits_holds_the_sender_back_and_loses_nothing() {
    const TOTAL: u64 = 8 * 1024 * 1024;
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let waits = Arc::clone(&gate);
    let server = server(move |stream| {
        let mut open = waits.0.lock().unwrap();
        while !*open {
            open = waits.1.wait(open).unwrap();
        }
        drop(open);
        assert_eq!(read_pattern(&stream), TOTAL);
        stream.end(EndCode::Ok);
    });
    let stream = server.open();
    let written = AtomicU64::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut position = 0;
            while position < TOTAL {
                send_pattern(&stream, position, 4096);
                position += 4096;
                written.store(position, Ordering::SeqCst);
            }
            stream.finish_writing();
        });
        wait_until("the sender fills its window", || {
            written.load(Ordering::SeqCst) == LARGEST_WINDOW as u64
        });
        let link = server.streams.opened.lock().unwrap()[0].clone();
        wait_until("the server receives what it allowed", || {
            link.received() == SMALLEST_WINDOW as u64
        });
        assert_eq!(server.streams.memory.granted(), 0);
        assert_eq!(written.load(Ordering::SeqCst), LARGEST_WINDOW as u64);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    });
    assert_eq!(stream.wait_for_the_end(), EndCode::Ok);
}

#[test]
fn a_peer_that_never_reads_costs_no_more_than_the_shared_windows() {
    const SHARED: usize = 512 * 1024;
    let server = server_with(Duration::from_secs(60), SHARED, |stream| {
        while stream.write(&[7; 50_000]).is_ok() {}
    });
    let sockets: Vec<_> = (0..12).map(|_| server.raw()).collect();
    wait_until("every stream stops writing", || {
        let opened = server.streams.opened.lock().unwrap();
        opened.len() == sockets.len()
            && opened.iter().map(StreamLink::held).sum::<usize>()
                == SHARED + sockets.len() * SMALLEST_WINDOW
    });
    assert_eq!(server.streams.memory.granted(), SHARED);
    for link in &*server.streams.opened.lock().unwrap() {
        link.end(EndCode::Internal);
    }
    wait_until("the windows are given back", || {
        server.streams.memory.granted() == 0
    });
}

fn told_flow(socket: &mut Socket) -> serde_json::Value {
    loop {
        if let Message::Text(text) = next(socket) {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

#[test]
fn a_client_that_breaks_a_rule_is_told_and_its_extra_bytes_never_reach_the_surface() {
    type Break = fn(&mut Socket);
    let breaks: [(&str, Break); 4] = [
        ("more than allowed", |socket| {
            for _ in 0..2 {
                let _ = socket.writer().binary(&[1; 40_000], TIMEOUT);
            }
        }),
        ("bytes after the end", |socket| {
            let _ = socket.writer().binary(&[], TIMEOUT);
            let _ = socket.writer().binary(&[1; 8], TIMEOUT);
        }),
        ("an acknowledgement of bytes never sent", |socket| {
            let _ = socket
                .writer()
                .text(r#"{"taken":1,"until":65536}"#, TIMEOUT);
        }),
        ("a message past the size limit", |socket| {
            let _ = socket
                .writer()
                .binary(&vec![1; MAX_STREAM_MESSAGE + 1], TIMEOUT);
        }),
    ];
    for (name, break_a_rule) in breaks {
        let ended = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&ended);
        let server = server(move |stream| {
            let end = stream.wait_for_the_end();
            assert!(stream.read(&mut [0; 16]).is_err());
            *seen.lock().unwrap() = Some(end);
        });
        let mut socket = server.raw();
        assert_eq!(
            told_flow(&mut socket),
            serde_json::json!({"taken": 0, "until": SMALLEST_WINDOW}),
        );
        break_a_rule(&mut socket);
        assert_eq!(
            next_close(&mut socket),
            (CLOSE_POLICY, "data stream broke a rule".to_owned()),
            "{name}"
        );
        wait_until("the surface learns why", || {
            *ended.lock().unwrap() == Some(EndCode::Policy)
        });
    }
}

#[test]
fn every_end_reason_reaches_the_client_as_itself() {
    for code in EndCode::ALL {
        let server = server(move |stream| {
            stream.end(code);
        });
        assert_eq!(server.open().wait_for_the_end(), code);
    }
    let server = server(|_dropped| {});
    assert_eq!(server.open().wait_for_the_end(), EndCode::Aborted);
}

#[test]
fn an_end_lost_with_its_connection_is_told_again() {
    let server = server(|stream| {
        send_pattern(&stream, 0, 300_000);
        stream.end(EndCode::Ok);
    });
    let hello = Handshake::Hello {
        ticket: TICKET,
        behind: None,
    };
    let (mut socket, welcome, _) = server.raw_with(&hello);
    socket
        .writer()
        .text(r#"{"taken":0,"until":1000000}"#, TIMEOUT)
        .unwrap();
    assert_eq!(next_close(&mut socket).0, CLOSE_STREAM_ENDED);
    socket.drop_without_close();
    let resume = Handshake::Resume {
        token: welcome.token,
        count: 250_000,
    };
    let (mut socket, _, _) = server.raw_with(&resume);
    socket
        .writer()
        .text(r#"{"taken":250000,"until":1000000}"#, TIMEOUT)
        .unwrap();
    let mut rest = Vec::new();
    let mut half_closes = 0;
    let closed = loop {
        match next(&mut socket) {
            Message::Binary(bytes) if bytes.is_empty() => half_closes += 1,
            Message::Binary(bytes) => rest.extend(bytes),
            Message::Close(reason) => break reason.unwrap(),
            _ => {}
        }
    };
    let expected: Vec<u8> = (250_000..300_000).map(pattern).collect();
    assert!(
        rest == expected,
        "{} bytes came after the resume",
        rest.len()
    );
    assert_eq!((half_closes, closed.0), (1, CLOSE_STREAM_ENDED));
}

#[test]
fn a_resume_that_claims_the_impossible_is_refused() {
    let (link, stream) = StreamLink::open(Duration::from_secs(60), &StreamMemory::new(0));
    link.attach(0).unwrap();
    stream.write_all(b"never sent").unwrap();
    assert_eq!(link.attach(4), Err(Reject::Malformed));
}

#[test]
fn a_client_that_never_returns_ends_the_stream_after_the_resume_window() {
    let ended = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&ended);
    let server = server_with(Duration::from_millis(300), SHARED_WINDOWS, move |stream| {
        let failed = (&stream).read_to_end(&mut Vec::new()).is_err();
        *seen.lock().unwrap() = Some((failed, stream.ended()));
    });
    server.raw().drop_without_close();
    wait_until("the surface learns the client is gone", || {
        *ended.lock().unwrap() == Some((true, Some(EndCode::Aborted)))
    });
    assert!(server.streams.opened.lock().unwrap()[0].is_finished());
}

#[test]
fn a_client_that_leaves_ends_the_stream_at_once() {
    let ended = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&ended);
    let server = server(move |stream| {
        *seen.lock().unwrap() = Some(stream.wait_for_the_end());
    });
    drop(server.open());
    wait_until("the surface learns the client left", || {
        *ended.lock().unwrap() == Some(EndCode::Aborted)
    });
}

#[test]
fn bytes_the_peer_took_leave_the_memory_of_the_server() {
    const STREAMS: usize = 40;
    let server = server(|stream| {
        stream.write_all(&vec![7; LARGEST_WINDOW]).unwrap();
        stream.wait_for_the_end();
    });
    let mut sockets: Vec<_> = (0..STREAMS).map(|_| server.raw()).collect();
    let held = || {
        let opened = server.streams.opened.lock().unwrap();
        opened.iter().map(StreamLink::held).sum::<usize>()
    };
    wait_until("every stream is full", || {
        held() == STREAMS * LARGEST_WINDOW
    });
    let full = LIVE.load(Ordering::SeqCst);
    for socket in &mut sockets {
        let everything = LARGEST_WINDOW;
        let flow = |taken: usize| format!(r#"{{"taken":{taken},"until":{everything}}}"#);
        socket.writer().text(&flow(0), TIMEOUT).unwrap();
        let mut got = 0;
        while got < everything {
            if let Message::Binary(bytes) = next(socket) {
                got += bytes.len();
            }
        }
        socket.writer().text(&flow(everything), TIMEOUT).unwrap();
    }
    wait_until("every byte is acknowledged", || held() == 0);
    assert_eq!(server.streams.memory.granted(), 0);
    wait_until("the memory itself is free", || {
        LIVE.load(Ordering::SeqCst) + STREAMS * LARGEST_WINDOW * 3 / 4 < full
    });
}

#[test]
fn a_half_closed_stream_is_still_acknowledged_to_its_last_byte() {
    let server = server(|stream| {
        send_pattern(&stream, 0, LARGEST_WINDOW as u64);
        stream.finish_writing();
        stream.wait_for_the_end();
    });
    let stream = server.open();
    assert_eq!(read_pattern(&stream), LARGEST_WINDOW as u64);
    let link = server.streams.opened.lock().unwrap()[0].clone();
    wait_until("the sender lets go of what was read", || link.held() == 0);
    assert_eq!(server.streams.memory.granted(), 0);
    assert_eq!(stream.ended(), None);
}

#[test]
fn what_is_read_after_the_peer_closed_its_side_is_acknowledged() {
    let (go, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let server = server(move |stream| {
        wait.lock().unwrap().recv().unwrap();
        assert_eq!(read_pattern(&stream), 40_000);
        stream.wait_for_the_end();
    });
    let mut socket = server.raw();
    let bytes: Vec<u8> = (0..40_000).map(pattern).collect();
    socket.writer().binary(&bytes, TIMEOUT).unwrap();
    socket.writer().binary(&[], TIMEOUT).unwrap();
    socket.writer().ping(b"heard", TIMEOUT).unwrap();
    while !matches!(next(&mut socket), Message::Pong(_)) {}
    go.send(()).unwrap();
    while told_flow(&mut socket)["taken"] != 40_000 {}
}

#[test]
fn a_stream_told_to_stop_drops_what_a_finished_surface_left_to_send() {
    let (link, stream) = StreamLink::open(Duration::from_secs(60), &StreamMemory::new(0));
    link.attach(0).unwrap();
    stream.write_all(&[7; 1000]).unwrap();
    stream.end(EndCode::Ok);
    link.end(EndCode::Aborted);
    assert_eq!((stream.ended(), link.held()), (Some(EndCode::Ok), 1000));
    link.cut_short(EndCode::Policy);
    assert_eq!((stream.ended(), link.held()), (Some(EndCode::Policy), 0));
}

#[test]
fn a_late_repeat_of_a_resume_leaves_every_token_the_client_may_hold() {
    let (link, _stream) = StreamLink::open(Duration::from_secs(60), &StreamMemory::new(0));
    let first = Token::random();
    let mut tokens = ResumeTokens::starting_with(first);
    let answered = tokens.renew(&first);
    let answered_late = tokens.renew(&first);
    for token in [first, answered, answered_late] {
        assert!(tokens.accept(&token, link.is_newest_welcome_proven()));
    }
    let newest = tokens.renew(&answered);
    assert!(
        !tokens.accept(&first, link.is_newest_welcome_proven()),
        "the client moved past it"
    );
    assert!(tokens.accept(&newest, link.is_newest_welcome_proven()));
    for _ in 0..100 {
        tokens.renew(&answered);
    }
    assert!(
        !tokens.accept(&newest, link.is_newest_welcome_proven()),
        "only so many are kept"
    );
    assert!(tokens.accept(&answered, link.is_newest_welcome_proven()));
}

#[test]
fn random_transfers_survive_random_cuts_even_inside_the_handshakes() {
    let seed = u64::from_le_bytes(Token::random().0[..8].try_into().unwrap()) | 1;
    let mut state = seed;
    let mut random = move |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    for round in 0..25 {
        let (up, down) = (random(2_000_000), random(2_000_000));
        let closes_early = random(2) == 0;
        let took = Arc::new(AtomicU64::new(u64::MAX));
        let total = Arc::clone(&took);
        let server = server(move |stream| {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    send_pattern(&stream, 0, down);
                    if closes_early {
                        stream.finish_writing();
                    }
                });
                total.store(read_pattern(&stream), Ordering::SeqCst);
            });
            stream.end(EndCode::Ok);
        });
        let cuts: Vec<_> = (0..random(10))
            .map(|index| {
                let at = if index > 0 && random(2) == 0 {
                    100 + random(150)
                } else {
                    1500 + random(300_000)
                };
                let at = usize::try_from(at).unwrap();
                if random(2) == 0 {
                    Cut::AfterSending(at)
                } else {
                    Cut::AfterReceiving(at)
                }
            })
            .collect();
        let wire = Cuts::planned(&cuts).endpoint(&format!("random{round}"), &server.endpoint.path);
        let stream = bytes::open(wire, BYTES_SUBPROTOCOL, TICKET, TIMEOUT).unwrap();
        let sender = Arc::new(stream);
        let sending = Arc::clone(&sender);
        let sent = std::thread::spawn(move || {
            send_pattern(&sending, 0, up);
            sending.finish_writing();
        });
        let story = format!("seed {seed}, round {round}");
        assert_eq!(read_pattern(&sender), down, "{story}");
        sent.join().expect(&story);
        assert_eq!(sender.wait_for_the_end(), EndCode::Ok, "{story}");
        assert_eq!(took.load(Ordering::SeqCst), up, "{story}");
        drop(sender);
        wait_until(&story, || server.streams.memory.granted() == 0);
    }
}
