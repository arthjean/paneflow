use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use paneflow_wire::Duplex;
use paneflow_wire::mux::{Mux, MuxStream, PREFACE, Progress, serve, serve_until_silent};
use paneflow_wire::transport::RemoteStream;

use crate::common::{Endpoint, TIMEOUT, endpoint, listen, wait_until};

const CONNECTIONS: usize = 20;
const LARGE: usize = 3 * 1024 * 1024;

struct Tunnel {
    mux: Arc<Mux>,
    down: Arc<AtomicBool>,
    _echo: Endpoint,
}

fn tunnel(noise: &'static [u8]) -> Tunnel {
    let echo = endpoint();
    listen(&echo.path, |mut stream| {
        let mut bytes = [0; 8192];
        while let Ok(count) = stream.read(&mut bytes) {
            if count == 0 || stream.write_all(&bytes[..count]).is_err() {
                return;
            }
        }
    });
    let (to_host, mut from_client) = io::pipe().map(|(read, write)| (write, read)).unwrap();
    let (from_host, mut to_client) = io::pipe().unwrap();
    let down = Arc::new(AtomicBool::new(false));
    let (path, refused) = (echo.path.clone(), down.clone());
    std::thread::spawn(move || {
        to_client.write_all(noise).unwrap();
        serve(&mut from_client, to_client, move || {
            if refused.load(Ordering::Acquire) {
                return Err(io::ErrorKind::NotFound.into());
            }
            Duplex::connect(&path, TIMEOUT)
        })
    });
    let mux = Mux::dial(from_host, to_host, || "ssh said goodbye".into()).unwrap();
    assert_eq!(mux.progress(TIMEOUT), Progress::Ready);
    Tunnel {
        mux: Arc::new(mux),
        down,
        _echo: echo,
    }
}

fn read_exactly(stream: &MuxStream, wanted: usize) -> Vec<u8> {
    let mut received = Vec::with_capacity(wanted);
    let mut bytes = vec![0; 10_000];
    while received.len() < wanted {
        let count = stream.recv(&mut bytes, TIMEOUT).unwrap();
        assert!(count > 0, "the stream ended after {} bytes", received.len());
        received.extend(&bytes[..count]);
    }
    received
}

fn pattern(seed: usize, length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| u8::try_from((index * 31 + seed) % 251).unwrap())
        .collect()
}

#[test]
fn twenty_connections_share_one_tunnel_and_keep_their_bytes_apart() {
    let tunnel = tunnel(b"Welcome to the lab\r\npaneflow-dial-stdio/");
    let connections: Vec<_> = (0..CONNECTIONS)
        .map(|seed| {
            let mux = tunnel.mux.clone();
            std::thread::spawn(move || {
                let stream = mux.open(TIMEOUT).unwrap();
                let sent = pattern(seed, 300_000);
                std::thread::scope(|scope| {
                    scope.spawn(|| stream.send_all(&sent, TIMEOUT).unwrap());
                    assert!(read_exactly(&stream, sent.len()) == sent, "stream {seed}");
                });
            })
        })
        .collect();
    for connection in connections {
        connection.join().unwrap();
    }
}

#[test]
fn a_stream_nobody_reads_does_not_hold_the_others() {
    let tunnel = tunnel(b"");
    let stuck = tunnel.mux.open(TIMEOUT).unwrap();
    let sent = pattern(7, LARGE);
    std::thread::scope(|scope| {
        scope.spawn(|| stuck.send_all(&sent, TIMEOUT).unwrap());
        let lively = tunnel.mux.open(TIMEOUT).unwrap();
        for _ in 0..50 {
            lively.send_all(b"key", TIMEOUT).unwrap();
            assert_eq!(read_exactly(&lively, 3), b"key");
        }
        assert!(read_exactly(&stuck, sent.len()) == sent);
    });
}

#[test]
fn an_unreachable_server_refuses_one_stream_and_leaves_the_tunnel_open() {
    let tunnel = tunnel(b"");
    tunnel.down.store(true, Ordering::Release);
    let refused = tunnel.mux.open(TIMEOUT).map(drop).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
    tunnel.down.store(false, Ordering::Release);
    let stream = tunnel.mux.open(TIMEOUT).unwrap();
    stream.send_all(b"back", TIMEOUT).unwrap();
    assert_eq!(read_exactly(&stream, 4), b"back");
}

#[test]
fn a_host_that_answers_no_stream_is_told_from_one_that_answers_nothing() {
    let (from_client, to_host) = io::pipe().unwrap();
    let (from_host, to_client) = io::pipe().unwrap();
    let (stuck, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    std::thread::spawn(move || {
        serve(from_client, to_client, move || {
            let _ = held.lock().unwrap().recv();
            Err(io::ErrorKind::NotFound.into())
        })
    });
    let slow = Mux::dial(from_host, to_host, || "unused".into()).unwrap();
    assert_eq!(slow.progress(TIMEOUT), Progress::Ready);
    let wait = Duration::from_millis(200);
    let late = slow.open(wait).map(drop).unwrap_err();
    assert_eq!(late.kind(), io::ErrorKind::TimedOut);
    crate::common::wait_until("the host answers", || slow.silence() == Duration::ZERO);
    drop(stuck);

    let (from_host, mut to_client) = io::pipe().unwrap();
    let (_from_client, to_host) = io::pipe().unwrap();
    let dead = Mux::dial(from_host, to_host, || "unused".into()).unwrap();
    to_client.write_all(PREFACE).unwrap();
    assert_eq!(dead.progress(TIMEOUT), Progress::Ready);
    for _ in 0..3 {
        let late = dead.open(wait).map(drop).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
    }
    assert!(dead.silence() >= wait * 2, "{:?}", dead.silence());
    dead.give_up("the host stopped answering");
    let error = dead.open(TIMEOUT).map(drop).unwrap_err();
    assert_eq!(error.to_string(), "the host stopped answering");
}

#[test]
fn a_client_that_pings_without_reading_leaves_no_queue_of_answers() {
    const PINGS: usize = 50_000;
    const PING: [u8; 9] = [6, 0, 0, 0, 0, 0, 0, 0, 0];
    const OPEN: [u8; 9] = [1, 0, 0, 0, 1, 0, 0, 0, 0];
    let (from_client, mut to_host) = io::pipe().unwrap();
    let (mut from_host, to_client) = io::pipe().unwrap();
    let (reached, connected) = std::sync::mpsc::channel();
    let host = std::thread::spawn(move || {
        serve(from_client, to_client, move || {
            let _ = reached.send(());
            Err(io::ErrorKind::NotFound.into())
        })
    });
    to_host.write_all(&PING.repeat(PINGS)).unwrap();
    to_host.write_all(&OPEN).unwrap();
    connected.recv_timeout(TIMEOUT).unwrap();
    drop(to_host);
    let mut answered = Vec::new();
    from_host.read_to_end(&mut answered).unwrap();
    host.join().unwrap().unwrap();
    let pongs = (answered.len() - PREFACE.len()) / PING.len();
    assert!((1..PINGS / 2).contains(&pongs), "{pongs} answers were kept");
}

#[test]
fn a_tunnel_that_ends_says_why_to_every_stream() {
    let (from_host, mut to_client) = io::pipe().unwrap();
    let (_from_client, to_host) = io::pipe().unwrap();
    let mux = Mux::dial(from_host, to_host, || "ssh said goodbye".into()).unwrap();
    assert_eq!(mux.progress(Duration::ZERO), Progress::Greeting);
    to_client.write_all(PREFACE).unwrap();
    assert_eq!(mux.progress(TIMEOUT), Progress::Ready);
    drop(to_client);
    let error = mux.open(TIMEOUT).map(drop).unwrap_err();
    assert_eq!(error.to_string(), "ssh said goodbye");
}

#[test]
fn a_host_that_breaks_the_protocol_ends_the_tunnel() {
    for frame in [
        &[3, 0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff][..],
        &[1, 0, 0, 0, 9, 0, 0, 0, 0][..],
        &[6, 0, 0, 0, 0, 0, 0, 0, 0][..],
    ] {
        let (from_host, mut to_client) = io::pipe().unwrap();
        let (_from_client, to_host) = io::pipe().unwrap();
        let mux = Mux::dial(from_host, to_host, || "unused".into()).unwrap();
        to_client.write_all(PREFACE).unwrap();
        to_client.write_all(frame).unwrap();
        let error = mux.open(TIMEOUT).map(drop).unwrap_err();
        assert!(error.to_string().contains("disagree"), "{error}");
    }
}

fn tunnel_to_a_server_that_reads_late(shows_life: bool) -> (Arc<Mux>, Arc<AtomicBool>, Endpoint) {
    let late = endpoint();
    let reads = Arc::new(AtomicBool::new(false));
    let may_read = Arc::clone(&reads);
    listen(&late.path, move |mut stream| {
        while !may_read.load(Ordering::Acquire) {
            if shows_life && stream.write_all(b".").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut bytes = vec![0; 64 * 1024];
        let mut read = 0;
        while read < LARGE {
            match stream.read(&mut bytes) {
                Ok(count) if count > 0 => read += count,
                _ => return,
            }
        }
        let _ = stream.write_all(b"!");
    });
    let (to_host, mut from_client) = io::pipe().map(|(read, write)| (write, read)).unwrap();
    let (from_host, to_client) = io::pipe().unwrap();
    let path = late.path.clone();
    std::thread::spawn(move || {
        serve_until_silent(
            &mut from_client,
            to_client,
            Duration::from_secs(1),
            move || Duplex::connect(&path, TIMEOUT),
        )
    });
    let mux = Mux::dial(from_host, to_host, || "ssh said goodbye".into()).unwrap();
    assert_eq!(mux.progress(TIMEOUT), Progress::Ready);
    (Arc::new(mux), reads, late)
}

#[test]
fn a_server_that_reads_late_but_shows_life_keeps_its_stream() {
    let (mux, reads, _late) = tunnel_to_a_server_that_reads_late(true);
    let stream = Arc::new(mux.open(TIMEOUT).unwrap());
    let sending = Arc::clone(&stream);
    let sent = std::thread::spawn(move || sending.send_all(&vec![7; LARGE], TIMEOUT));
    std::thread::sleep(Duration::from_secs(4));
    reads.store(true, Ordering::Release);
    sent.join().unwrap().unwrap();
    let mut bytes = [0; 512];
    loop {
        let count = stream.recv(&mut bytes, TIMEOUT).unwrap();
        assert!(
            count > 0,
            "the stream ended before the server had read it all"
        );
        if bytes[..count].contains(&b'!') {
            break;
        }
    }
}

#[test]
fn a_server_that_reads_nothing_and_says_nothing_loses_its_stream() {
    let (mux, _reads, _late) = tunnel_to_a_server_that_reads_late(false);
    let stream = mux.open(TIMEOUT).unwrap();
    assert!(stream.send_all(&vec![7; LARGE], TIMEOUT).is_err());
    wait_until("the stream ends", || {
        !matches!(stream.recv(&mut [0; 8], Duration::from_millis(10)),
            Err(error) if error.kind() == io::ErrorKind::TimedOut)
    });
}
