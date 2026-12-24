use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
use paneflow_wire::{Duplex, Endpoint, Peer};

#[derive(Clone, Copy)]
pub enum Cut {
    AfterSending(usize),
    AfterReceiving(usize),
}

pub struct Cuts {
    planned: Mutex<Vec<Cut>>,
    made: AtomicUsize,
}

impl Cuts {
    pub fn planned(cuts: &[Cut]) -> Arc<Self> {
        Arc::new(Self {
            planned: Mutex::new(cuts.iter().rev().copied().collect()),
            made: AtomicUsize::new(0),
        })
    }

    pub fn made(&self) -> usize {
        self.made.load(Ordering::SeqCst)
    }

    pub fn endpoint(self: &Arc<Self>, name: &str, server: &Path) -> Endpoint {
        let cuts = Arc::clone(self);
        let server = server.to_path_buf();
        Endpoint::remote(name, move |timeout| {
            let duplex = Duplex::connect(&server, timeout)?;
            let (mut to_send, mut to_receive) = (usize::MAX, usize::MAX);
            match cuts.planned.lock().unwrap().pop() {
                Some(Cut::AfterSending(count)) => to_send = count,
                Some(Cut::AfterReceiving(count)) => to_receive = count,
                None => {}
            }
            let peer = duplex.peer();
            let (recv, send) = duplex.split();
            Ok(CuttingLink {
                reader: Mutex::new((recv, to_receive)),
                writer: Mutex::new((send, to_send)),
                peer,
                cuts: Arc::clone(&cuts),
            })
        })
        .unwrap()
    }
}

struct CuttingLink {
    reader: Mutex<(RecvHalf, usize)>,
    writer: Mutex<(SendHalf, usize)>,
    peer: Peer,
    cuts: Arc<Cuts>,
}

impl CuttingLink {
    fn cut(&self) -> io::Error {
        self.cuts.made.fetch_add(1, Ordering::SeqCst);
        self.peer.break_off();
        io::ErrorKind::ConnectionReset.into()
    }
}

impl RemoteStream for CuttingLink {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut reader = self.reader.lock().unwrap();
        let (recv, left) = &mut *reader;
        if *left == 0 {
            return Err(self.cut());
        }
        let room = buffer.len().min(*left);
        let count = recv.recv(&mut buffer[..room], Instant::now() + timeout)?;
        *left -= count;
        Ok(count)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        let mut writer = self.writer.lock().unwrap();
        let (send, left) = &mut *writer;
        let count = payload.len().min(*left);
        send.send_all(&payload[..count], timeout)?;
        *left -= count;
        if *left == 0 {
            return Err(self.cut());
        }
        Ok(())
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}
