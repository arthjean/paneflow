use crate::common;

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{TIMEOUT, endpoint, listen, wait_until};
use paneflow_wire::client::{Tunnelled, get, tunnel};
use paneflow_wire::transport::RemoteStream;
use paneflow_wire::{ApiError, Duplex, ErrorCode, FrontDoor, FrontDoorLimits};

#[derive(Default)]
struct Far {
    shows_life: bool,
    reads: AtomicBool,
    waits: AtomicU32,
    broken: AtomicBool,
    received: Mutex<Vec<u8>>,
}

impl Far {
    fn keep(&self, payload: &[u8]) {
        self.received.lock().unwrap().extend_from_slice(payload);
    }
}

struct FarStream(Arc<Far>);

impl RemoteStream for FarStream {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            if self.0.broken.load(Ordering::Acquire) {
                return Ok(0);
            }
            if self.0.shows_life {
                buffer[0] = b'.';
                return Ok(1);
            }
        }
        Err(io::ErrorKind::TimedOut.into())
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
        let mut left = timeout;
        while !self.0.reads.load(Ordering::Acquire) {
            std::thread::sleep(left);
            self.0.waits.fetch_add(1, Ordering::AcqRel);
            left = waits_longer().ok_or(io::ErrorKind::TimedOut)?;
        }
        self.0.keep(payload);
        Ok(())
    }

    fn break_off(&self) {
        self.0.broken.store(true, Ordering::Release);
    }
}

fn dial(far: &Arc<Far>) -> common::Endpoint {
    let endpoint = endpoint();
    let limits = FrontDoorLimits {
        write_deadline: Duration::from_millis(500),
        ..FrontDoorLimits::default()
    };
    let far = Arc::clone(far);
    let door = FrontDoor::new(limits).tunnel(
        "/api/dial",
        Arc::new(move |head, _| {
            if head.query.is_none() {
                return Err(ApiError::new(ErrorCode::NotFound, "Nobody there."));
            }
            Ok(Box::new(FarStream(Arc::clone(&far))))
        }),
    );
    listen(&endpoint.path, move |stream| {
        door.serve(Duplex::accepted(stream, Vec::new()).unwrap());
    });
    endpoint
}

#[test]
fn a_far_side_that_reads_late_but_shows_life_gets_every_byte() {
    let far = Arc::new(Far {
        shows_life: true,
        ..Far::default()
    });
    let endpoint = dial(&far);
    let Tunnelled::Open(near) = tunnel(&endpoint.path, "/api/dial?to=far", TIMEOUT).unwrap() else {
        panic!("refused")
    };
    near.send_all(b"kept", TIMEOUT).unwrap();
    wait_until("the far side is late", || {
        far.waits.load(Ordering::Acquire) >= 3
    });
    far.reads.store(true, Ordering::Release);
    wait_until("the bytes arrive", || {
        *far.received.lock().unwrap() == b"kept"
    });
    assert_eq!(near.recv(&mut [0; 1], TIMEOUT).unwrap(), 1);
    drop(near);
    wait_until("the far side is told", || {
        far.broken.load(Ordering::Acquire)
    });
}

#[test]
fn a_far_side_that_reads_nothing_and_says_nothing_is_cut() {
    let far = Arc::new(Far::default());
    let endpoint = dial(&far);
    let Tunnelled::Open(near) = tunnel(&endpoint.path, "/api/dial?to=far", TIMEOUT).unwrap() else {
        panic!("refused")
    };
    near.send_all(b"lost", TIMEOUT).unwrap();
    assert!(matches!(near.recv(&mut [0; 1], TIMEOUT), Ok(0)));
    assert!(far.broken.load(Ordering::Acquire));
}

#[test]
fn a_refusal_and_a_request_without_the_upgrade_open_nothing() {
    let endpoint = dial(&Arc::default());
    match tunnel(&endpoint.path, "/api/dial", TIMEOUT).unwrap() {
        Tunnelled::Refused(answer) => assert_eq!(answer.status, 404),
        Tunnelled::Open(_) => panic!("opened"),
    }
    let plain = get(endpoint.path.as_path(), "/api/dial?to=far", TIMEOUT).unwrap();
    assert_eq!(plain.status, 400);
}
