#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

use common::{TIMEOUT, endpoint, listen};
use paneflow_wire::Duplex;
use paneflow_wire::ws::{FrameRead, FrameReader, FrameWriter, WsError, frame};
use tungstenite::protocol::frame::coding::{Data, OpCode};

const FRAME_BYTES: usize = 64 * 1024;

#[cfg(windows)]
#[test]
fn a_server_can_rebind_after_both_peers_abort_with_unread_data() {
    use interprocess::local_socket::traits::Listener as _;
    use interprocess::local_socket::{GenericFilePath, ListenerOptions, ToFsName};

    let endpoint = endpoint();
    let bind = || {
        ListenerOptions::new()
            .name(
                endpoint
                    .path
                    .as_path()
                    .to_fs_name::<GenericFilePath>()
                    .unwrap(),
            )
            .create_sync()
    };
    let listener = bind().unwrap();
    let client = Duplex::connect(&endpoint.path, TIMEOUT).unwrap();
    let server = Duplex::accepted(listener.accept().unwrap(), Vec::new()).unwrap();
    drop(listener);
    {
        let (_, mut client) = client.split();
        let (_, mut server) = server.split();
        client.send_all(b"request", TIMEOUT).unwrap();
        server.send_all(b"event", TIMEOUT).unwrap();
        client.peer().break_off();
        server.peer().break_off();
    }
    common::wait_until("the server can bind its pipe again", || bind().is_ok());
}

fn pattern(side: u8, index: usize) -> Vec<u8> {
    (0..FRAME_BYTES)
        .map(|offset| (offset as u8).wrapping_mul(31) ^ side ^ (index as u8))
        .collect()
}

fn write_frames(writer: &mut FrameWriter, side: u8, count: usize) {
    for index in 0..count {
        writer
            .write(
                frame(OpCode::Data(Data::Binary), true, pattern(side, index)),
                TIMEOUT,
            )
            .expect("write a frame");
    }
}

fn read_frames(reader: &mut FrameReader, side: u8, count: usize) {
    let deadline = Instant::now() + TIMEOUT;
    for index in 0..count {
        match reader.read(FRAME_BYTES, deadline).expect("read a frame") {
            FrameRead::Frame(frame) => {
                assert_eq!(
                    frame.payload(),
                    pattern(side, index).as_slice(),
                    "frame {index} from side {side} arrived damaged"
                );
            }
            FrameRead::Idle => panic!("frame {index} from side {side} never arrived"),
            FrameRead::Eof => panic!("the peer closed before frame {index} of side {side}"),
        }
    }
}

fn exchange_both_ways(count: usize) {
    let endpoint = endpoint();
    let (done_tx, done_rx) = mpsc::channel();
    listen(&endpoint.path, move |stream| {
        let (recv, send) = Duplex::accepted(stream, Vec::new()).unwrap().split();
        let mut reader = FrameReader::new(recv, true);
        let mut writer = FrameWriter::new(send, false);
        let writing = std::thread::spawn(move || write_frames(&mut writer, 2, count));
        read_frames(&mut reader, 1, count);
        writing.join().unwrap();
        done_tx.send(()).unwrap();
    });
    let (recv, send) = Duplex::connect(&endpoint.path, TIMEOUT).unwrap().split();
    let mut reader = FrameReader::new(recv, false);
    let mut writer = FrameWriter::new(send, true);
    let writing = std::thread::spawn(move || write_frames(&mut writer, 1, count));
    read_frames(&mut reader, 2, count);
    writing.join().unwrap();
    done_rx
        .recv_timeout(TIMEOUT)
        .expect("the server read every frame");
}

#[test]
fn sixty_four_kib_frames_cross_both_ways_while_each_side_reads_and_writes_on_its_own_thread() {
    exchange_both_ways(64);
}

#[test]
fn a_reader_keeps_reading_while_its_writer_is_blocked_on_a_full_pipe() {
    let flood = 512;
    let answers = 32;
    let endpoint = endpoint();
    let (drain_tx, drain_rx) = mpsc::channel::<()>();
    let drain_rx = std::sync::Mutex::new(drain_rx);
    let (served_tx, served_rx) = mpsc::channel();
    listen(&endpoint.path, move |stream| {
        let (recv, send) = Duplex::accepted(stream, Vec::new()).unwrap().split();
        let mut reader = FrameReader::new(recv, true);
        let mut writer = FrameWriter::new(send, false);
        write_frames(&mut writer, 2, answers);
        drain_rx.lock().unwrap().recv().unwrap();
        read_frames(&mut reader, 1, flood);
        served_tx.send(()).unwrap();
    });
    let (recv, send) = Duplex::connect(&endpoint.path, TIMEOUT).unwrap().split();
    let mut reader = FrameReader::new(recv, false);
    let mut writer = FrameWriter::new(send, true);
    let flooded = Arc::new(AtomicBool::new(false));
    let flood_done = Arc::clone(&flooded);
    let writing = std::thread::spawn(move || {
        write_frames(&mut writer, 1, flood);
        flood_done.store(true, Ordering::SeqCst);
    });
    read_frames(&mut reader, 2, answers);
    assert!(
        !flooded.load(Ordering::SeqCst),
        "32 MiB fit in the pipe, so the writer never blocked and the test proves nothing"
    );
    drain_tx.send(()).unwrap();
    writing.join().unwrap();
    assert!(flooded.load(Ordering::SeqCst));
    served_rx
        .recv_timeout(TIMEOUT)
        .expect("the server drained the flood");
}

#[test]
fn a_peer_that_closes_inside_a_frame_gives_the_reader_an_error_and_then_the_writer_one() {
    let endpoint = endpoint();
    listen(&endpoint.path, move |stream| {
        let (_recv, send) = Duplex::accepted(stream, Vec::new()).unwrap().split();
        let mut writer = FrameWriter::new(send, false);
        let whole = {
            let mut bytes = Vec::new();
            frame(OpCode::Data(Data::Binary), true, vec![7u8; 4096])
                .format(&mut bytes)
                .unwrap();
            bytes
        };
        writer.write_raw(&whole[..1000], TIMEOUT).unwrap();
    });
    let (recv, send) = Duplex::connect(&endpoint.path, TIMEOUT).unwrap().split();
    let mut reader = FrameReader::new(recv, false);
    let mut writer = FrameWriter::new(send, true);
    let outcome = reader.read(FRAME_BYTES, Instant::now() + TIMEOUT);
    assert!(
        matches!(outcome, Err(WsError::Truncated)),
        "a frame cut at 1000 of 4100 bytes must read as truncated"
    );
    let written = writer.write(
        frame(OpCode::Data(Data::Text), true, b"still there?".to_vec()),
        TIMEOUT,
    );
    assert!(
        written.is_err(),
        "the writer must fail once its reader failed"
    );
}
