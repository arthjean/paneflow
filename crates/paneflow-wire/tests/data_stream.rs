#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result
)]

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TIMEOUT, endpoint, listen};
use paneflow_wire::data::{
    self, CLOSE_STREAM_ENDED, DATA_PATH, DataLimits, DataProvider, DataStream, Handshake, Opening,
    Pull, Reject, Served, StreamSource, TICKET_BYTES, Ticket, Welcome,
};
use paneflow_wire::{Duplex, FrontDoor, FrontDoorLimits, Peer};

const SUBPROTOCOL: &str = "paneflow.test-stream.v1";

struct HeldOutput {
    release: Receiver<()>,
    ended: SyncSender<bool>,
}

impl StreamSource for HeldOutput {
    fn pull(&mut self, buffer: &mut Vec<u8>, _max: usize, wait: Duration) -> Pull {
        if self.release.recv().is_err() {
            std::thread::sleep(wait.min(Duration::from_millis(10)));
            return Pull::Idle;
        }
        buffer.extend_from_slice(b"output written after the client left");
        Pull::Bytes(buffer.len())
    }

    fn delivered(&mut self, _count: u64) {}

    fn disconnected(&mut self, ended: bool) {
        let _ = self.ended.send(ended);
    }
}

struct Flood {
    ended: SyncSender<bool>,
}

impl StreamSource for Flood {
    fn pull(&mut self, buffer: &mut Vec<u8>, max: usize, _wait: Duration) -> Pull {
        buffer.resize(max, b'x');
        Pull::Bytes(max)
    }

    fn delivered(&mut self, _count: u64) {}

    fn disconnected(&mut self, ended: bool) {
        let _ = self.ended.send(ended);
    }
}

struct OneStream(Mutex<Option<Box<dyn StreamSource>>>);

impl DataProvider for OneStream {
    fn open(
        &self,
        _peer: &Peer,
        _subprotocol: &str,
        _handshake: Handshake,
    ) -> Result<Served, Reject> {
        let source = self
            .0
            .lock()
            .unwrap()
            .take()
            .ok_or(Reject::AlreadyConnected)?;
        Ok(Opening {
            welcome: Welcome {
                token: Ticket([3; TICKET_BYTES]),
                resume_window_ms: 60_000,
                nonce: 7,
            },
            welcome_arrival: data::Arrival::default(),
            source,
        }
        .into())
    }
}

fn serve_one(source: Box<dyn StreamSource>, limits: DataLimits) -> common::Endpoint {
    let provider = Arc::new(OneStream(Mutex::new(Some(source))));
    let door = FrontDoor::new(FrontDoorLimits::default()).websocket(
        DATA_PATH,
        SUBPROTOCOL,
        Arc::new(move |upgrade| data::serve(&*provider, upgrade, limits)),
    );
    let endpoint = endpoint();
    listen(&endpoint.path, move |stream| {
        door.serve(Duplex::accepted(stream, Vec::new()).unwrap());
    });
    endpoint
}

#[test]
fn a_stream_the_client_ended_while_the_server_was_writing_counts_as_ended() {
    let (release, held) = sync_channel(1);
    let (ended_tx, ended) = sync_channel(1);
    let endpoint = serve_one(
        Box::new(HeldOutput {
            release: held,
            ended: ended_tx,
        }),
        DataLimits::default(),
    );

    let stream = DataStream::hello(
        endpoint.path.as_path(),
        SUBPROTOCOL,
        Ticket([1; TICKET_BYTES]),
        TIMEOUT,
    )
    .expect("the stream opens");
    stream.close(CLOSE_STREAM_ENDED);
    release.send(()).unwrap();
    drop(release);

    assert_eq!(
        ended.recv_timeout(TIMEOUT),
        Ok(true),
        "a client that closed its stream with the ended code leaves no resumable stream behind"
    );
}

#[test]
fn a_client_that_never_reads_but_keeps_sending_is_released_after_the_close_linger() {
    let (ended_tx, ended) = sync_channel(1);
    let limits = DataLimits {
        write_deadline: Duration::from_millis(200),
        close_linger: Duration::from_millis(300),
        ..DataLimits::default()
    };
    let endpoint = serve_one(Box::new(Flood { ended: ended_tx }), limits);

    let mut socket = DataStream::open_raw(
        endpoint.path.as_path(),
        SUBPROTOCOL,
        &Handshake::Hello {
            ticket: Ticket([1; TICKET_BYTES]),
            behind: None,
        }
        .encode(),
        TIMEOUT,
    )
    .expect("the stream opens");
    let released = Arc::new(AtomicBool::new(false));
    let sender = {
        let released = Arc::clone(&released);
        std::thread::spawn(move || {
            while !released.load(Ordering::Acquire) {
                if socket
                    .writer()
                    .binary(b"input that never stops", Duration::from_secs(2))
                    .is_err()
                {
                    break;
                }
            }
        })
    };

    let outcome = ended.recv_timeout(TIMEOUT);
    released.store(true, Ordering::Release);
    sender.join().unwrap();
    assert_eq!(
        outcome,
        Ok(false),
        "a client the server can no longer write to is let go once the close linger ends, even while it keeps sending"
    );
}
