use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use paneflow_api::Principal;
use paneflow_wire::Peer;
use paneflow_wire::bytes::{BytesOpening, EndCode, Keeper, ResumeTokens, StreamLink, StreamMemory};
use paneflow_wire::data::{Handshake, Reject, Token, Welcome};

use super::super::{METHOD_DATA_CONNECT, Origin, authorize_request};
use super::{
    DataBook, HostData, Issued, MAX_STREAMS, ProcessKey, STREAM_LIFETIME, STREAMS_PER_CALLER,
    Target, lock,
};
use crate::host::SessionHost;
use crate::server::ConnectionGuard;
use crate::transfers::Transfers;
use crate::worker_lane::SurfaceStream;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address {
    pub(crate) surface: u64,
    pub(crate) reference: String,
}

struct Connected {
    tokens: ResumeTokens,
    epoch: u64,
    connection: Peer,
    slot: Option<ConnectionGuard>,
}

pub(super) struct SurfaceRecord {
    client: String,
    pub(super) caller: Principal,
    pub(super) process: Option<ProcessKey>,
    address: Address,
    subprotocol: String,
    pub(super) origin: Origin,
    nonce: u64,
    opened: Instant,
    link: StreamLink,
    state: Mutex<Connected>,
}

fn permitted(host: &SessionHost, caller: &Principal, address: &Address) -> bool {
    let mut params = serde_json::json!({"surface_id": address.surface, "ref": address.reference});
    authorize_request(
        host,
        caller,
        &serde_json::Value::Null,
        METHOD_DATA_CONNECT,
        &mut params,
    )
    .is_ok()
}

impl SurfaceRecord {
    fn state(&self) -> MutexGuard<'_, Connected> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn accepts(&self, token: &Token) -> bool {
        self.state()
            .tokens
            .accept(token, self.link.is_newest_welcome_proven())
    }

    fn allowed(&self, host: &SessionHost) -> bool {
        self.lasts() && permitted(host, &self.caller, &self.address)
    }

    fn lasts(&self) -> bool {
        self.origin.active() && self.opened.elapsed() < STREAM_LIFETIME
    }

    fn is_the_same_stream(&self, other: &Self) -> bool {
        self.client == other.client
            && self.address == other.address
            && self
                .origin
                .same_quota(&other.origin, &self.caller, &other.caller)
    }
}

#[derive(Default)]
pub(super) struct SurfaceBook {
    streams: Mutex<Vec<Arc<SurfaceRecord>>>,
    memory: Arc<StreamMemory>,
}

impl SurfaceBook {
    pub(super) fn within(memory: &Arc<StreamMemory>) -> Self {
        Self {
            memory: Arc::clone(memory),
            ..Self::default()
        }
    }

    pub(super) fn get(&self, token: &Token) -> Option<Arc<SurfaceRecord>> {
        lock(&self.streams)
            .iter()
            .find(|record| record.accepts(token))
            .cloned()
    }

    pub(super) fn sweep(&self) {
        lock(&self.streams).retain(|record| {
            if !record.lasts() {
                record.link.cut_short(EndCode::Policy);
                return record.link.is_connected();
            }
            !record.link.is_finished()
        });
    }

    pub(super) fn count(&self, origin: &Origin, caller: &Principal) -> (usize, usize) {
        let streams = lock(&self.streams);
        let same = streams
            .iter()
            .filter(|record| record.origin.same_quota(origin, &record.caller, caller))
            .count();
        (streams.len(), same)
    }

    fn forget(&self, record: &Arc<SurfaceRecord>) {
        lock(&self.streams).retain(|known| !Arc::ptr_eq(known, record));
    }
}

impl DataBook {
    pub(super) fn is_for_a_surface(&self, handshake: &Handshake) -> bool {
        match handshake {
            Handshake::Hello { ticket, .. } => lock(&self.tickets)
                .get(ticket)
                .is_some_and(|issued| matches!(issued.target, Target::Surface(_))),
            Handshake::Resume { token, .. } => self.surfaces.get(token).is_some(),
        }
    }

    fn insert_surface_stream(&self, record: &Arc<SurfaceRecord>) -> Result<(), Reject> {
        let (terminals, same_caller) = {
            let streams = lock(&self.streams);
            let same = streams
                .iter()
                .filter(|stream| {
                    stream
                        .origin
                        .same_quota(&record.origin, &stream.caller, &record.caller)
                })
                .count();
            (streams.len(), same)
        };
        let mut streams = lock(&self.surfaces.streams);
        let earlier = streams
            .iter()
            .position(|known| known.is_the_same_stream(record) && !known.link.is_finished());
        if let Some(at) = earlier {
            let earlier = Arc::clone(&streams[at]);
            if earlier.link.is_confirmed() {
                return Err(Reject::AlreadyConnected);
            }
            streams.swap_remove(at);
            earlier.link.cut_short(EndCode::Aborted);
            earlier.state().connection.break_off();
        }
        let same_here = streams
            .iter()
            .filter(|known| {
                known
                    .origin
                    .same_quota(&record.origin, &known.caller, &record.caller)
            })
            .count();
        if terminals + streams.len() >= MAX_STREAMS || same_caller + same_here >= STREAMS_PER_CALLER
        {
            return Err(Reject::Limit);
        }
        streams.push(Arc::clone(record));
        Ok(())
    }
}

struct RecordKeeper {
    host: Arc<SessionHost>,
    book: Arc<DataBook>,
    record: Arc<SurfaceRecord>,
    shutdown: Arc<AtomicBool>,
    epoch: u64,
}

impl Keeper for RecordKeeper {
    fn must_end(&mut self) -> Option<EndCode> {
        if self.shutdown.load(Ordering::Acquire) || self.host.is_shutting_down() {
            return Some(EndCode::Aborted);
        }
        (!self.record.allowed(&self.host)).then_some(EndCode::Policy)
    }

    fn left(&mut self, finished: bool) {
        {
            let mut state = self.record.state();
            if state.epoch == self.epoch {
                state.slot = None;
            }
        }
        if finished {
            self.book.surfaces.forget(&self.record);
        }
    }
}

impl HostData {
    pub(super) fn open_surface_stream(
        &self,
        peer: &Peer,
        subprotocol: &str,
        handshake: Handshake,
        slot: Option<ConnectionGuard>,
    ) -> Result<BytesOpening, Reject> {
        self.book.sweep();
        match handshake {
            Handshake::Hello { ticket, .. } => {
                let issued = self.book.redeem(&ticket, &self.origin, subprotocol)?;
                self.start_surface_stream(peer, subprotocol, issued, slot)
            }
            Handshake::Resume { token, count } => {
                self.resume_surface_stream(peer, subprotocol, &token, count)
            }
        }
    }

    fn start_surface_stream(
        &self,
        peer: &Peer,
        subprotocol: &str,
        issued: Issued,
        slot: Option<ConnectionGuard>,
    ) -> Result<BytesOpening, Reject> {
        let Target::Surface(address) = issued.target else {
            return Err(Reject::Unknown);
        };
        if !permitted(&self.host, &issued.caller, &address) {
            return Err(Reject::Unknown);
        }
        let lane = self.host.worker_lane().ok_or(Reject::Unavailable)?;
        let (link, bytes) = StreamLink::open(self.book.resume_window(), &self.book.surfaces.memory);
        let attached = link.attach(0)?;
        let token = Token::random();
        let record = Arc::new(SurfaceRecord {
            client: issued.client,
            caller: issued.caller,
            process: issued.process,
            address,
            subprotocol: subprotocol.to_string(),
            origin: issued.origin,
            nonce: issued.nonce,
            opened: Instant::now(),
            link: link.clone(),
            state: Mutex::new(Connected {
                tokens: ResumeTokens::starting_with(token),
                epoch: attached.epoch,
                connection: peer.clone(),
                slot,
            }),
        });
        self.book.insert_surface_stream(&record)?;
        let surface = record.address.surface;
        let stream = SurfaceStream {
            reference: record.address.reference.clone(),
            subprotocol: subprotocol.to_string(),
            client_id: record.client.clone(),
            nonce: record.nonce,
            bytes,
        };
        if let Err(stream) = Transfers::serve(&self.host, surface, &link, stream) {
            lane.serve_stream(surface, link, stream);
        }
        Ok(self.surface_opening(record, token, attached))
    }

    fn resume_surface_stream(
        &self,
        peer: &Peer,
        subprotocol: &str,
        token: &Token,
        count: u64,
    ) -> Result<BytesOpening, Reject> {
        let record = self.book.surfaces.get(token).ok_or(Reject::Unknown)?;
        if !record.origin.same_grant(&self.origin) || !record.allowed(&self.host) {
            return Err(Reject::Unknown);
        }
        if record.subprotocol != subprotocol {
            return Err(Reject::WrongSubprotocol);
        }
        let mut state = record.state();
        if !state
            .tokens
            .accept(token, record.link.is_newest_welcome_proven())
        {
            return Err(Reject::Unknown);
        }
        let fresh_slot = match &state.slot {
            Some(_) => None,
            None => self.streaming_slot()?,
        };
        let attached = record.link.attach(count)?;
        state.slot = state.slot.take().or(fresh_slot);
        state.epoch = attached.epoch;
        let renewed = state.tokens.renew(token);
        let replaced = std::mem::replace(&mut state.connection, peer.clone());
        drop(state);
        replaced.break_off();
        Ok(self.surface_opening(record, renewed, attached))
    }

    fn surface_opening(
        &self,
        record: Arc<SurfaceRecord>,
        token: Token,
        attached: paneflow_wire::bytes::Attached,
    ) -> BytesOpening {
        BytesOpening {
            welcome: Welcome {
                token,
                resume_window_ms: self.book.resume_window_ms(),
                nonce: record.nonce,
            },
            link: record.link.clone(),
            attached,
            keeper: Box::new(RecordKeeper {
                host: Arc::clone(&self.host),
                book: Arc::clone(&self.book),
                record,
                shutdown: Arc::clone(&self.shutdown),
                epoch: attached.epoch,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use paneflow_wire::bytes::{BYTES_SUBPROTOCOL, ByteStream};

    use super::*;

    struct NoWire;

    impl paneflow_wire::transport::RemoteStream for NoWire {
        fn recv(&self, _: &mut [u8], _: Duration) -> std::io::Result<usize> {
            Ok(0)
        }

        fn send_all(&self, _: &[u8], _: Duration) -> std::io::Result<()> {
            Ok(())
        }

        fn break_off(&self) {}
    }

    fn some_peer() -> Peer {
        paneflow_wire::Duplex::remote(NoWire).peer()
    }

    fn address() -> Address {
        Address {
            surface: 1,
            reference: "file".into(),
        }
    }

    fn opened_by(origin: &Origin) -> (Arc<SurfaceRecord>, Token, ByteStream) {
        let (link, bytes) = StreamLink::open(Duration::from_secs(60), &Arc::default());
        let attached = link.attach(0).unwrap();
        let token = Token::random();
        let record = Arc::new(SurfaceRecord {
            client: "same".into(),
            caller: Principal::External,
            process: None,
            address: address(),
            subprotocol: BYTES_SUBPROTOCOL.into(),
            origin: origin.clone(),
            nonce: 1,
            opened: Instant::now(),
            link,
            state: Mutex::new(Connected {
                tokens: ResumeTokens::starting_with(token),
                epoch: attached.epoch,
                connection: some_peer(),
                slot: None,
            }),
        });
        (record, token, bytes)
    }

    #[test]
    fn an_account_never_uses_or_replaces_the_stream_of_another() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("surface-accounts"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let book = Arc::new(DataBook::default());
        let seen_from = |origin: &Origin| HostData {
            host: Arc::clone(&host),
            book: Arc::clone(&book),
            origin: origin.clone(),
            shutdown: Arc::default(),
        };
        let accounts = [
            Origin::Local,
            Origin::OtherAccount(1001),
            Origin::OtherAccount(1002),
        ];
        let streams: Vec<_> = accounts.iter().map(opened_by).collect();
        for (record, _, _) in &streams {
            book.insert_surface_stream(record).unwrap();
        }
        for (_, _, bytes) in &streams {
            assert_eq!(bytes.ended(), None, "another account cut this stream");
        }
        let open = |by: &Origin, handshake| {
            seen_from(by)
                .open_surface_stream(&some_peer(), BYTES_SUBPROTOCOL, handshake, None)
                .err()
        };
        for (owner, (_, token, _)) in accounts.iter().zip(&streams) {
            let ticket = book
                .issue(
                    Target::Surface(address()),
                    (None, paneflow_wire::data::random_nonce()),
                    owner,
                    (&Principal::External, "same", None),
                )
                .unwrap();
            let hello = || Handshake::Hello {
                ticket,
                behind: None,
            };
            let resume = || Handshake::Resume {
                token: *token,
                count: 0,
            };
            for other in accounts.iter().filter(|other| !other.same_grant(owner)) {
                assert_eq!(open(other, hello()), Some(Reject::Unknown));
                assert_eq!(open(other, resume()), Some(Reject::Unknown));
            }
            assert_eq!(
                open(owner, hello()),
                Some(Reject::Unavailable),
                "the ticket is good, but no surface runs here"
            );
            assert_eq!(open(owner, resume()), None);
        }
        let _ = host.request_shutdown(true);
    }
}
