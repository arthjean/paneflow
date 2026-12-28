mod surface;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_api::Principal;
use paneflow_wire::Peer;
use paneflow_wire::bytes::{ResumeTokens, StreamMemory};
use paneflow_wire::data::{
    Arrival, CLOSE_FAILED, CLOSE_GOING_AWAY, CLOSE_RECONNECT, CLOSE_SURFACE_CLOSED,
    CLOSE_UNAVAILABLE, DataProvider, Goodbye, Handshake, Opening, PROVIDER_CANCELED,
    PROVIDER_FAILED, PROVIDER_UNAVAILABLE, Pull, RECONNECT_REQUIRED, RESUME_WINDOW,
    RESUMED_ELSEWHERE, Reject, SURFACE_CLOSED, Served, StreamSource, TERMINAL_SUBPROTOCOL,
    TICKET_LIFETIME, Ticket, Token, Welcome,
};

use crate::HostError;
use crate::host::{Acquaintance, SessionHost};
use crate::runtime::{Checkpoint, RuntimeError};
use crate::stream::{OutputStream, StreamFollower, StreamWait};
use paneflow_config::schema::{SessionGeneration, SessionId};

use super::Origin;
pub(super) use surface::Address;
use surface::SurfaceBook;

const STREAM_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

fn permitted(host: &SessionHost, caller: &Principal, session: &SessionId) -> bool {
    let mut params = serde_json::json!({"session":session.as_str()});
    super::authorize_request(
        host,
        caller,
        &serde_json::Value::Null,
        super::METHOD_DATA_CONNECT,
        &mut params,
    )
    .is_ok()
}

pub(super) type ProcessKey = (u32, u64);

const TICKETS_PER_CALLER: usize = 64;
const MAX_TICKETS: usize = 256;
const STREAMS_PER_CALLER: usize = 128;
const MAX_STREAMS: usize = 512;
const GOODBYE_IN_TRANSIT: Duration = Duration::from_millis(250);
const GOODBYE_LOOK: Duration = Duration::from_millis(10);

pub(super) enum Target {
    Terminal {
        session: SessionId,
        generation: SessionGeneration,
        source: Option<(u64, StreamFollower)>,
        first_attachment: bool,
    },
    Surface(Address),
}

#[derive(Debug)]
pub(super) enum IssueError {
    Quota,
    LaunchUnavailable,
}

struct LaunchScreen {
    origin: Origin,
    caller: Principal,
    client: String,
    issued: Instant,
    source: (u64, StreamFollower),
}

impl LaunchScreen {
    fn belongs_to(&self, origin: &Origin, caller: &Principal, client: &str) -> bool {
        self.origin.same_grant(origin) && &self.caller == caller && self.client == client
    }

    fn live(&self, lifetime: Duration) -> bool {
        self.origin.active() && self.issued.elapsed() <= lifetime
    }
}

struct Issued {
    client: String,
    caller: Principal,
    process: Option<ProcessKey>,
    target: Target,
    subprotocol: Option<String>,
    nonce: u64,
    origin: Origin,
    issued: Instant,
}

#[derive(Clone)]
struct Prefix {
    bytes: Option<Arc<Vec<u8>>>,
    len: u64,
    log_start: u64,
}

struct RecordState {
    tokens: ResumeTokens,
    newest_arrival: Arrival,
    epoch: u64,
    connection: Option<Peer>,
    goodbye: Option<Goodbye>,
    slot: Option<super::super::ConnectionGuard>,
    ended: bool,
    prefix: Option<Prefix>,
    sent: u64,
    connected: bool,
    dropped_at: Option<Instant>,
    unavailable: bool,
    requests_at_snapshot: Option<u64>,
}

struct CatchUp {
    requests_seen: Option<u64>,
}

struct Turn {
    token: Token,
    arrival: Arrival,
    epoch: u64,
}

struct StreamRecord {
    client: String,
    caller: Principal,
    process: Option<ProcessKey>,
    session: SessionId,
    generation: SessionGeneration,
    opened: Instant,
    runtime_id: Option<u64>,
    nonce: u64,
    origin: Origin,
    subprotocol: String,
    stream: Option<StreamFollower>,
    catch_up: Option<CatchUp>,
    state: Mutex<RecordState>,
}

impl RecordState {
    fn accepts(&self, token: &Token) -> bool {
        self.tokens
            .accept(token, self.newest_arrival.is_confirmed())
    }

    fn ended(&self) -> bool {
        self.ended || self.goodbye.as_ref().is_some_and(Goodbye::was_said)
    }

    fn let_go(&mut self) {
        self.connection = None;
        self.goodbye = None;
        self.slot = None;
    }
}

impl StreamRecord {
    fn wait_for_a_goodbye_in_transit(&self, token: &Token) {
        let deadline = Instant::now() + GOODBYE_IN_TRANSIT;
        while Instant::now() < deadline {
            {
                let state = self.state();
                if !state.accepts(token) || !state.connected || state.ended() {
                    return;
                }
            }
            std::thread::sleep(GOODBYE_LOOK);
        }
    }

    fn allowed(&self, host: &SessionHost) -> bool {
        self.opened.elapsed() < STREAM_LIFETIME
            && self.origin.active()
            && permitted(host, &self.caller, &self.session)
    }

    fn state(&self) -> MutexGuard<'_, RecordState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(crate) struct DataBook {
    tickets: Mutex<HashMap<Ticket, Issued>>,
    launches: Mutex<HashMap<SessionId, LaunchScreen>>,
    streams: Mutex<Vec<Arc<StreamRecord>>>,
    surfaces: SurfaceBook,
    lifetime: Option<Duration>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DataBook {
    fn stream(&self, token: &Token) -> Option<Arc<StreamRecord>> {
        lock(&self.streams)
            .iter()
            .find(|record| record.state().accepts(token))
            .cloned()
    }

    pub(super) fn attached(
        &self,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> bool {
        lock(&self.streams).iter().any(|r| {
            r.client == client
                && &r.session == session
                && r.generation == generation
                && r.subprotocol == TERMINAL_SUBPROTOCOL
                && r.stream.is_some()
                && r.state().connected
        })
    }

    pub(super) fn within(memory: &Arc<StreamMemory>) -> Self {
        Self {
            surfaces: SurfaceBook::within(memory),
            ..Self::default()
        }
    }

    pub(super) fn ticket_lifetime(&self) -> Duration {
        self.lifetime.unwrap_or(TICKET_LIFETIME)
    }

    fn resume_window(&self) -> Duration {
        self.lifetime.unwrap_or(RESUME_WINDOW)
    }

    fn resume_window_ms(&self) -> u32 {
        u32::try_from(self.resume_window().as_millis()).unwrap_or(u32::MAX)
    }

    pub(super) fn keep_launch(
        &self,
        session: SessionId,
        source: (u64, StreamFollower),
        origin: &Origin,
        (caller, client): (&Principal, &str),
    ) {
        let mut launches = lock(&self.launches);
        launches.retain(|_, launch| launch.live(self.ticket_lifetime()));
        if !origin.active()
            || launches.len() >= MAX_TICKETS
            || launches
                .values()
                .filter(|launch| launch.origin.same_quota(origin, &launch.caller, caller))
                .count()
                >= TICKETS_PER_CALLER
        {
            return;
        }
        launches.insert(
            session,
            LaunchScreen {
                origin: origin.clone(),
                caller: caller.clone(),
                client: client.to_owned(),
                issued: Instant::now(),
                source,
            },
        );
    }

    pub(super) fn has_launch(
        &self,
        session: &SessionId,
        origin: &Origin,
        caller: &Principal,
        client: &str,
    ) -> bool {
        lock(&self.launches).get(session).is_some_and(|launch| {
            launch.live(self.ticket_lifetime()) && launch.belongs_to(origin, caller, client)
        })
    }

    pub(super) fn forget_launch(&self, session: &SessionId) {
        lock(&self.launches).remove(session);
    }

    pub(super) fn issue(
        &self,
        mut target: Target,
        (subprotocol, nonce): (Option<String>, u64),
        origin: &Origin,
        (caller, client, process): (&Principal, &str, Option<ProcessKey>),
    ) -> Result<Ticket, IssueError> {
        let lifetime = self.ticket_lifetime();
        let mut tickets = lock(&self.tickets);
        let now = Instant::now();
        tickets.retain(|_, issued| {
            issued.origin.active() && now.duration_since(issued.issued) <= lifetime
        });
        if tickets.len() >= MAX_TICKETS
            || tickets
                .values()
                .filter(|issued| issued.origin.same_quota(origin, &issued.caller, caller))
                .count()
                >= TICKETS_PER_CALLER
        {
            return Err(IssueError::Quota);
        }
        if let Target::Terminal {
            session,
            generation,
            source,
            first_attachment,
        } = &mut target
        {
            let mut launches = lock(&self.launches);
            let held = *generation == SessionGeneration::FIRST
                && launches.get(session).is_some_and(|launch| {
                    launch.live(lifetime) && launch.belongs_to(origin, caller, client)
                });
            if *first_attachment && !held {
                return Err(IssueError::LaunchUnavailable);
            }
            if held {
                let launch = launches
                    .remove(session)
                    .ok_or(IssueError::LaunchUnavailable)?;
                if *first_attachment {
                    *source = Some(launch.source);
                }
            }
        }
        let mut ticket = Ticket::random();
        while tickets.contains_key(&ticket) {
            ticket = Ticket::random();
        }
        tickets.insert(
            ticket,
            Issued {
                client: client.to_owned(),
                caller: caller.clone(),
                process,
                target,
                subprotocol,
                nonce,
                origin: origin.clone(),
                issued: Instant::now(),
            },
        );
        Ok(ticket)
    }

    fn redeem(
        &self,
        ticket: &Ticket,
        origin: &Origin,
        subprotocol: &str,
    ) -> Result<Issued, Reject> {
        let mut tickets = lock(&self.tickets);
        let issued = tickets.get(ticket).ok_or(Reject::Unknown)?;
        if issued.issued.elapsed() > self.ticket_lifetime()
            || !origin.active()
            || !issued.origin.same_grant(origin)
        {
            return Err(Reject::Unknown);
        }
        let issued = tickets.remove(ticket).ok_or(Reject::Unknown)?;
        if issued
            .subprotocol
            .as_deref()
            .is_some_and(|wanted| wanted != subprotocol)
        {
            return Err(Reject::WrongSubprotocol);
        }
        Ok(issued)
    }

    fn forget_ticket(&self, handshake: &Handshake) {
        if let Handshake::Hello { ticket, .. } = handshake {
            lock(&self.tickets).remove(ticket);
        }
    }

    pub(super) fn source_for(
        &self,
        host: &SessionHost,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        origin: &Origin,
        caller: &Principal,
    ) -> Result<(SessionGeneration, u64, Arc<OutputStream>), HostError> {
        host.data_source(session, generation).or_else(|error| {
            host.ended_data_source(session)
                .filter(|(ended, _, _)| {
                    generation.is_none_or(|asked| asked == *ended)
                        && self.cut_off(session, *ended, origin, caller)
                })
                .ok_or(error)
        })
    }

    fn cut_off(
        &self,
        session: &SessionId,
        generation: SessionGeneration,
        origin: &Origin,
        caller: &Principal,
    ) -> bool {
        lock(&self.streams).iter().any(|record| {
            record.session == *session
                && record.generation == generation
                && record.origin.same_quota(origin, &record.caller, caller)
                && record.state().unavailable
        })
    }

    fn catch_up(
        &self,
        behind: &Token,
        issued: &Issued,
        (session, generation): (&SessionId, SessionGeneration),
    ) -> CatchUp {
        let requests_seen = self
            .stream(behind)
            .filter(|record| {
                record.session == *session
                    && record.generation == generation
                    && record.caller == issued.caller
                    && record.origin.same_grant(&issued.origin)
            })
            .and_then(|record| {
                let mut state = record.state();
                state.dropped_at = state.dropped_at.map(|_| Instant::now());
                state.requests_at_snapshot
            });
        CatchUp { requests_seen }
    }

    pub(super) fn sweep(&self) {
        self.surfaces.sweep();
        let lifetime = self.ticket_lifetime();
        lock(&self.tickets)
            .retain(|_, issued| issued.origin.active() && issued.issued.elapsed() <= lifetime);
        lock(&self.launches).retain(|_, launch| launch.live(lifetime));
        let window = self.resume_window();
        lock(&self.streams).retain(|record| {
            if !record.origin.active() || record.opened.elapsed() >= STREAM_LIFETIME {
                return false;
            }
            if let Some(stream) = record.stream.as_ref() {
                stream.forget_stale_screen();
            }
            let state = record.state();
            state.connected
                || state
                    .dropped_at
                    .is_none_or(|since| since.elapsed() <= window)
        });
    }

    fn insert(&self, record: Arc<StreamRecord>) -> Result<(), Reject> {
        let (elsewhere, same_elsewhere) = self.surfaces.count(&record.origin, &record.caller);
        let mut streams = lock(&self.streams);
        if elsewhere + streams.len() >= MAX_STREAMS
            || same_elsewhere
                + streams
                    .iter()
                    .filter(|stream| {
                        stream
                            .origin
                            .same_quota(&record.origin, &stream.caller, &record.caller)
                    })
                    .count()
                >= STREAMS_PER_CALLER
        {
            return Err(Reject::Limit);
        }
        streams.push(record);
        Ok(())
    }

    fn holds(&self, record: &Arc<StreamRecord>) -> bool {
        lock(&self.streams)
            .iter()
            .any(|known| Arc::ptr_eq(known, record))
    }

    fn forget(&self, record: &Arc<StreamRecord>) {
        lock(&self.streams).retain(|known| !Arc::ptr_eq(known, record));
    }

    #[cfg(test)]
    pub(crate) fn with_lifetime(lifetime: Duration) -> Self {
        Self {
            lifetime: Some(lifetime),
            ..Self::default()
        }
    }
}

pub(crate) struct HostData {
    pub(crate) host: Arc<SessionHost>,
    pub(crate) book: Arc<DataBook>,
    pub(super) origin: Origin,
    pub(crate) shutdown: Arc<AtomicBool>,
}

impl HostData {
    fn welcome(&self, record: &Arc<StreamRecord>, turn: Turn, position: u64) -> Opening {
        Opening {
            welcome: Welcome {
                token: turn.token,
                resume_window_ms: self.book.resume_window_ms(),
                nonce: record.nonce,
            },
            welcome_arrival: turn.arrival,
            source: Box::new(Source {
                host: Arc::clone(&self.host),
                book: Arc::clone(&self.book),
                record: Arc::clone(record),
                shutdown: Arc::clone(&self.shutdown),
                position,
                epoch: turn.epoch,
                closing: None,
            }),
        }
    }

    fn hello(
        &self,
        peer: &Peer,
        subprotocol: &str,
        (ticket, behind): (&Ticket, Option<&Token>),
        slot: Option<super::super::ConnectionGuard>,
    ) -> Result<Opening, Reject> {
        let mut issued = self.book.redeem(ticket, &self.origin, subprotocol)?;
        let Target::Terminal {
            session,
            generation,
            source,
            ..
        } = &mut issued.target
        else {
            return Err(Reject::Unknown);
        };
        let (session, generation) = (session.clone(), *generation);
        if !permitted(&self.host, &issued.caller, &session) {
            return Err(Reject::Unknown);
        }
        let source = source.take().or_else(|| {
            self.book
                .source_for(
                    &self.host,
                    &session,
                    Some(generation),
                    &issued.origin,
                    &issued.caller,
                )
                .ok()
                .map(|(_, runtime_id, stream)| (runtime_id, stream.follow()))
        });
        let catch_up =
            behind.map(|behind| self.book.catch_up(behind, &issued, (&session, generation)));
        let turn = Turn {
            token: Token::random(),
            arrival: Arrival::default(),
            epoch: 0,
        };
        let record = Arc::new(StreamRecord {
            client: issued.client,
            caller: issued.caller,
            process: issued.process,
            session,
            generation,
            runtime_id: source.as_ref().map(|(runtime_id, _)| *runtime_id),
            nonce: issued.nonce,
            origin: issued.origin,
            opened: Instant::now(),
            subprotocol: subprotocol.to_string(),
            stream: source.map(|(_, stream)| stream),
            catch_up,
            state: Mutex::new(RecordState {
                tokens: ResumeTokens::starting_with(turn.token),
                newest_arrival: turn.arrival.clone(),
                epoch: turn.epoch,
                connection: Some(peer.clone()),
                goodbye: None,
                slot,
                ended: false,
                prefix: None,
                sent: 0,
                connected: true,
                dropped_at: None,
                unavailable: false,
                requests_at_snapshot: None,
            }),
        });
        self.book.insert(Arc::clone(&record))?;
        Ok(self.welcome(&record, turn, 0))
    }

    fn resume(
        &self,
        peer: &Peer,
        subprotocol: &str,
        token: &Token,
        count: u64,
    ) -> Result<Opening, Reject> {
        let record = self.book.stream(token).ok_or(Reject::Unknown)?;
        self.resume_record(&record, peer, subprotocol, token, count)
    }

    fn resume_record(
        &self,
        record: &Arc<StreamRecord>,
        peer: &Peer,
        subprotocol: &str,
        token: &Token,
        count: u64,
    ) -> Result<Opening, Reject> {
        if !record.origin.same_grant(&self.origin) || !record.allowed(&self.host) {
            return Err(Reject::Unknown);
        }
        if record.subprotocol != subprotocol {
            return Err(Reject::WrongSubprotocol);
        }
        record.wait_for_a_goodbye_in_transit(token);
        let (turn, replaced) = {
            let mut state = record.state();
            if !state.accepts(token) || state.ended() {
                return Err(Reject::Unknown);
            }
            if state.unavailable {
                return Err(Reject::Unavailable);
            }
            if count > state.sent {
                return Err(Reject::Malformed);
            }
            if let (Some(prefix), Some(stream)) = (state.prefix.as_ref(), record.stream.as_ref()) {
                let prefix_len = prefix.len;
                if count < prefix_len && prefix.bytes.is_none() {
                    state.unavailable = true;
                    return Err(Reject::Unavailable);
                }
                if count >= prefix_len {
                    let offset = prefix.log_start + (count - prefix_len);
                    if stream.read(offset, 0).is_err() {
                        state.unavailable = true;
                        return Err(Reject::Unavailable);
                    }
                }
            }
            if !state.connected {
                state.slot = self.streaming_slot()?;
            }
            state.connected = true;
            state.dropped_at = None;
            state.newest_arrival = Arrival::default();
            state.epoch += 1;
            state.goodbye = None;
            let turn = Turn {
                token: state.tokens.renew(token),
                arrival: state.newest_arrival.clone(),
                epoch: state.epoch,
            };
            (turn, state.connection.replace(peer.clone()))
        };
        if let Some(replaced) = replaced {
            replaced.break_off();
        }
        if !self.book.holds(record) {
            return Err(Reject::Unknown);
        }
        self.host.control_shared().terminal_changed(
            &self.host,
            &record.client,
            &record.session,
            record.generation,
            "restore",
        );
        Ok(self.welcome(record, turn, count))
    }

    fn streaming_slot(&self) -> Result<Option<super::super::ConnectionGuard>, Reject> {
        let streams = match &self.origin {
            Origin::Local | Origin::OtherAccount(_) => self.host.streaming_connections(),
            Origin::Remote(_) => self.host.network_streams(),
            Origin::Pane(_) => return Ok(None),
        };
        super::super::streaming_slot(streams)
            .map(Some)
            .ok_or(Reject::Limit)
    }

    fn open_stream(
        &self,
        peer: &Peer,
        subprotocol: &str,
        handshake: Handshake,
        slot: Option<super::super::ConnectionGuard>,
    ) -> Result<Opening, Reject> {
        self.book.sweep();
        match handshake {
            Handshake::Hello { ticket, behind } => {
                self.hello(peer, subprotocol, (&ticket, behind.as_ref()), slot)
            }
            Handshake::Resume { token, count } => self.resume(peer, subprotocol, &token, count),
        }
    }
}

impl DataProvider for HostData {
    fn open(&self, peer: &Peer, subprotocol: &str, handshake: Handshake) -> Result<Served, Reject> {
        if matches!(&self.origin, Origin::Remote(access) if access.is_undecided()) {
            self.book.forget_ticket(&handshake);
            return Err(Reject::Undecided);
        }
        if self.origin.is_local() {
            let (caller, process) = match &handshake {
                Handshake::Hello { ticket, .. } => lock(&self.book.tickets)
                    .get(ticket)
                    .map(|issued| (issued.caller.clone(), issued.process)),
                Handshake::Resume { token, .. } => self
                    .book
                    .stream(token)
                    .map(|record| (record.caller.clone(), record.process))
                    .or_else(|| {
                        self.book
                            .surfaces
                            .get(token)
                            .map(|record| (record.caller.clone(), record.process))
                    }),
            }
            .ok_or(Reject::Unknown)?;
            let claim = if caller == Principal::Window {
                crate::peer::WINDOW_CLIENT_PREFIX
            } else {
                super::CONTROL_CLAIM
            };
            let read = super::read_peer(peer);
            let same_process = process.is_some()
                && process == read.identity().map(|peer| (peer.pid(), peer.started_at()));
            let actual = super::classify_read_known_as(
                &self.host,
                &read,
                &super::ClientHello::control(claim),
                Instant::now(),
                if same_process && caller.is_outside_every_pane() {
                    Acquaintance::AlreadyPlacedOutside
                } else {
                    Acquaintance::Stranger
                },
            );
            if actual.undecided {
                self.book.forget_ticket(&handshake);
                return Err(Reject::Undecided);
            }
            if actual.principal != caller {
                return Err(Reject::Unknown);
            }
        }
        let slot = match handshake {
            Handshake::Hello { .. } => self.streaming_slot()?,
            Handshake::Resume { .. } => None,
        };
        if self.book.is_for_a_surface(&handshake) {
            return self
                .open_surface_stream(peer, subprotocol, handshake, slot)
                .map(Served::Bytes);
        }
        self.open_stream(peer, subprotocol, handshake, slot)
            .map(Served::from)
    }
}

struct Source {
    host: Arc<SessionHost>,
    book: Arc<DataBook>,
    record: Arc<StreamRecord>,
    shutdown: Arc<AtomicBool>,
    position: u64,
    epoch: u64,
    closing: Option<u16>,
}

impl Source {
    fn server_is_stopping(&self) -> bool {
        self.shutdown.load(Ordering::Acquire) || self.host.is_shutting_down()
    }

    fn state(&self) -> Option<MutexGuard<'_, RecordState>> {
        let state = self.record.state();
        (state.epoch == self.epoch).then_some(state)
    }

    fn close(&mut self, code: u16, reason: &'static str) -> Pull {
        self.closing = Some(code);
        if code == CLOSE_RECONNECT
            && let Some(mut state) = self.state()
        {
            state.unavailable = true;
        }
        Pull::Close(code, reason)
    }

    fn offer(&mut self, count: usize) -> Pull {
        #[cfg(test)]
        self.host.barrier(crate::host::Barrier::StreamOffer);
        if self.server_is_stopping() {
            return self.close(CLOSE_GOING_AWAY, PROVIDER_CANCELED);
        }
        let offered = self.position + count as u64;
        if let Some(mut state) = self.state() {
            state.sent = state.sent.max(offered);
            return Pull::Bytes(count);
        }
        self.close(CLOSE_GOING_AWAY, RESUMED_ELSEWHERE)
    }

    fn surface_closed(&self) -> bool {
        self.host.current_generation(&self.record.session) != Some(self.record.generation)
    }

    fn last_screen_prefix(&self) -> Option<Prefix> {
        let last = self.record.stream.as_ref()?.last_screen()?;
        (!self.surface_closed())
            .then(|| self.open_with(last.checkpoint.clone(), Some(&last.child_exited)))
    }

    fn open_with(&self, checkpoint: Checkpoint, ended: Option<&serde_json::Value>) -> Prefix {
        use crate::data_stream::{
            CurrentFacts, MissedRequests, encode, facts_message, missed_message, resize_message,
            theme_message,
        };
        let nonce = self.record.nonce;
        let mut bytes = checkpoint.snapshot;
        bytes.extend(encode(
            nonce,
            &resize_message(
                checkpoint.cols,
                checkpoint.rows,
                checkpoint.cell,
                checkpoint.size_owner.as_deref(),
            ),
        ));
        if let Some(appearance) = checkpoint.appearance.as_ref() {
            bytes.extend(encode(nonce, &theme_message(appearance)));
        }
        if let Some(catch_up) = &self.record.catch_up {
            let missed = catch_up
                .requests_seen
                .map(|seen| MissedRequests::after(seen, &checkpoint.requests))
                .unwrap_or_default();
            bytes.extend(encode(nonce, &missed_message(&missed)));
        }
        if self.record.catch_up.is_some() || checkpoint.remote_generation.is_some() {
            bytes.extend(encode(
                nonce,
                &facts_message(&CurrentFacts {
                    lost_inputs: self
                        .host
                        .far_terminal(&self.record.session)
                        .map(|far| far.lost_inputs()),
                    remote_generation: checkpoint.remote_generation,
                    ..CurrentFacts::from(&checkpoint.facts)
                }),
            ));
        }
        if let Some(ended) = ended {
            bytes.extend(encode(nonce, ended));
        }
        let prefix = Prefix {
            len: bytes.len() as u64,
            bytes: Some(Arc::new(bytes)),
            log_start: checkpoint.offset,
        };
        if let Some(mut state) = self.state() {
            state.requests_at_snapshot = Some(checkpoint.requests.seen);
            state.prefix = Some(prefix.clone());
        }
        prefix
    }

    fn prefix(&mut self) -> Result<Prefix, Pull> {
        if let Some(prefix) = self.record.state().prefix.as_ref() {
            return Ok(prefix.clone());
        }
        if let Some(prefix) = self.last_screen_prefix() {
            return Ok(prefix);
        }
        let captured = self
            .host
            .checkpoint(&self.record.session, Some(self.record.generation));
        if captured.is_err()
            && let Some(prefix) = self.last_screen_prefix()
        {
            return Ok(prefix);
        }
        let checkpoint = match captured {
            Ok(checkpoint) => checkpoint.into_inner(),
            Err(HostError::SessionNotFound(_) | HostError::GenerationMismatch { .. }) => {
                return Err(self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED));
            }
            Err(
                HostError::SessionNotLive(_)
                | HostError::LaunchPending(_)
                | HostError::Runtime(RuntimeError::NotLive | RuntimeError::Gone),
            ) => {
                if self.surface_closed() {
                    return Err(self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED));
                }
                return Err(self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE));
            }
            Err(HostError::Runtime(RuntimeError::CheckpointTooLarge { .. })) => {
                return Err(
                    self.close(paneflow_wire::data::CLOSE_TOO_LARGE, "checkpoint too large")
                );
            }
            Err(HostError::Busy(_)) => {
                return Err(self.close(CLOSE_RECONNECT, RECONNECT_REQUIRED));
            }
            Err(error) => {
                log::warn!("paneflow-host: a data stream could not take its snapshot: {error}");
                return Err(self.close(CLOSE_FAILED, PROVIDER_FAILED));
            }
        };
        if self.record.stream.is_none() || Some(checkpoint.runtime_id) != self.record.runtime_id {
            return Err(self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED));
        }
        Ok(self.open_with(checkpoint, None))
    }
}

impl StreamSource for Source {
    fn pull(&mut self, buffer: &mut Vec<u8>, max: usize, wait: Duration) -> Pull {
        if !self.record.allowed(&self.host) {
            return self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE);
        }
        if self.server_is_stopping() {
            return self.close(CLOSE_GOING_AWAY, PROVIDER_CANCELED);
        }
        if self.record.subprotocol != TERMINAL_SUBPROTOCOL {
            return self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE);
        }
        if self.state().is_none() {
            return self.close(CLOSE_GOING_AWAY, RESUMED_ELSEWHERE);
        }
        let Prefix {
            bytes: prefix,
            len: prefix_len,
            log_start,
        } = match self.prefix() {
            Ok(prefix) => prefix,
            Err(pull) => return pull,
        };
        if self.position < prefix_len {
            let Some(prefix) = prefix else {
                return self.close(CLOSE_RECONNECT, RECONNECT_REQUIRED);
            };
            let start = usize::try_from(self.position).unwrap_or(usize::MAX);
            let end = prefix.len().min(start.saturating_add(max));
            if !self.record.allowed(&self.host) {
                return self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE);
            }
            buffer.extend_from_slice(&prefix[start..end]);
            return self.offer(end - start);
        }
        let record = Arc::clone(&self.record);
        let Some(stream) = record.stream.as_ref() else {
            return self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED);
        };
        let offset = log_start + (self.position - prefix_len);
        let deadline = Instant::now() + wait;
        loop {
            match stream.read_sealed(offset, max, self.record.nonce) {
                Ok(slice) if !slice.data.is_empty() => {
                    if !self.record.allowed(&self.host) {
                        return self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE);
                    }
                    let count = slice.data.len();
                    buffer.extend_from_slice(&slice.data);
                    return self.offer(count);
                }
                Ok(_) => {}
                Err(_) => return self.close(CLOSE_RECONNECT, RECONNECT_REQUIRED),
            }
            if self.surface_closed() {
                return self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED);
            }
            match stream.wait_past(offset, deadline) {
                StreamWait::Published => {}
                StreamWait::Ended | StreamWait::Deadline => {
                    if Instant::now() >= deadline {
                        return Pull::Idle;
                    }
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(250)),
                    );
                }
            }
        }
    }

    fn delivered(&mut self, count: u64) {
        self.position += count;
        let position = self.position;
        if let Some(mut state) = self.state()
            && let Some(prefix) = state.prefix.as_mut()
            && position >= prefix.len
        {
            prefix.bytes = None;
        }
    }

    fn disconnected(&mut self, ended: bool) {
        let finished = ended && self.closing.is_none_or(|code| code != CLOSE_RECONNECT);
        {
            let Some(mut state) = self.state() else {
                return;
            };
            state.let_go();
            if finished {
                state.ended = true;
            } else {
                state.connected = false;
                state.dropped_at = Some(Instant::now());
            }
        }
        if finished {
            self.book.forget(&self.record);
        }
        self.host.control_shared().terminal_changed(
            &self.host,
            &self.record.client,
            &self.record.session,
            self.record.generation,
            if finished { "disconnect" } else { "lost" },
        );
    }

    fn served_to(&mut self, client: Goodbye) {
        if let Some(mut state) = self.state() {
            state.goodbye = Some(client);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_wire::data::random_nonce;

    fn session() -> SessionId {
        SessionId::parse("123e4567-e89b-42d3-a456-426614174000").unwrap()
    }

    fn terminal(session: SessionId, generation: SessionGeneration) -> Target {
        Target::Terminal {
            session,
            generation,
            source: None,
            first_attachment: false,
        }
    }

    fn output(served: Served) -> Opening {
        match served {
            Served::Output(opening) => opening,
            Served::Bytes(_) => panic!("a terminal streams one way"),
        }
    }

    fn host_data(host: &Arc<SessionHost>, book: DataBook) -> HostData {
        HostData {
            host: Arc::clone(host),
            book: Arc::new(book),
            origin: Origin::Local,
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    fn local_ticket(book: &DataBook, caller: &Principal) -> Option<Ticket> {
        book.issue(
            terminal(session(), SessionGeneration::FIRST),
            (None, random_nonce()),
            &Origin::Local,
            (caller, "test", None),
        )
        .ok()
    }

    fn fresh(ticket: Ticket) -> Handshake {
        Handshake::Hello {
            ticket,
            behind: None,
        }
    }

    #[test]
    fn concurrent_issuance_honors_both_limits_until_redemption_or_expiry() {
        let book = DataBook::default();
        let issue = |caller: &Principal| local_ticket(&book, caller);
        let race = |callers: Vec<Principal>| {
            let barrier = std::sync::Barrier::new(callers.len());
            std::thread::scope(|scope| {
                let workers: Vec<_> = callers
                    .iter()
                    .map(|caller| {
                        scope.spawn(|| {
                            barrier.wait();
                            (0..TICKETS_PER_CALLER)
                                .filter_map(|_| issue(caller))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                workers
                    .into_iter()
                    .flat_map(|worker| worker.join().unwrap())
                    .collect::<Vec<_>>()
            })
        };
        let first = race(vec![Principal::External; 4]);
        assert_eq!(first.len(), TICKETS_PER_CALLER);
        assert!(issue(&Principal::External).is_none());
        let others = race(
            (0..6)
                .map(|id| Principal::Pane {
                    session: id.to_string(),
                    workspace: None,
                })
                .collect(),
        );
        assert_eq!(first.len() + others.len(), MAX_TICKETS);
        assert!(issue(&Principal::Window).is_none());
        assert_eq!(lock(&book.tickets).len(), MAX_TICKETS);
        book.redeem(&first[0], &Origin::Local, TERMINAL_SUBPROTOCOL)
            .unwrap();
        assert!(issue(&Principal::External).is_some());
        lock(&book.tickets).get_mut(&first[1]).unwrap().issued -=
            TICKET_LIFETIME + Duration::from_secs(1);
        assert!(issue(&Principal::External).is_some());
        assert!(issue(&Principal::Window).is_none());
        for ticket in first[2..].iter().chain(&others) {
            book.redeem(ticket, &Origin::Local, TERMINAL_SUBPROTOCOL)
                .unwrap();
        }
    }

    #[test]
    fn repeated_resumes_never_extend_the_stream_lifetime() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("absolute"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let data = host_data(&host, DataBook::default());
        let hello = || {
            data.hello(
                &some_peer(),
                TERMINAL_SUBPROTOCOL,
                (
                    &local_ticket(&data.book, &Principal::External).unwrap(),
                    None,
                ),
                None,
            )
            .unwrap()
        };
        let mut opening = hello();
        let opened = data.book.stream(&opening.welcome.token).unwrap().opened;
        for _ in 0..3 {
            opening.source.disconnected(false);
            opening = data
                .resume(
                    &some_peer(),
                    TERMINAL_SUBPROTOCOL,
                    &opening.welcome.token,
                    0,
                )
                .unwrap();
            assert_eq!(
                data.book.stream(&opening.welcome.token).unwrap().opened,
                opened
            );
        }
        let token = opening.welcome.token;
        opening.source.disconnected(false);
        drop(opening);
        Arc::get_mut(&mut lock(&data.book.streams)[0])
            .unwrap()
            .opened -= STREAM_LIFETIME;
        assert_eq!(
            data.resume(&some_peer(), TERMINAL_SUBPROTOCOL, &token, 0)
                .err(),
            Some(Reject::Unknown)
        );
        assert_ne!(hello().welcome.token, token);
        let _ = host.request_shutdown(true);
    }
    #[test]
    fn a_stream_dropped_with_its_snapshot_in_transit_still_gets_the_last_screen() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-transit"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let created = host
            .create(crate::CreateSession {
                shell: Some(shell.to_string()),
                cwd: Some(home.path().display().to_string()),
                ..crate::CreateSession::default()
            })
            .unwrap();
        let (session, generation) = (created.manifest.session, created.manifest.generation);
        let data = host_data(&host, DataBook::default());
        let caller = Principal::External;
        let ticket = data
            .book
            .issue(
                terminal(session.clone(), generation),
                (None, random_nonce()),
                &Origin::Local,
                (&caller, "test", None),
            )
            .unwrap();
        let mut opening = data
            .hello(&some_peer(), TERMINAL_SUBPROTOCOL, (&ticket, None), None)
            .unwrap();
        let token = opening.welcome.token;
        let record = data.book.stream(&token).unwrap();
        while record
            .state()
            .prefix
            .as_ref()
            .is_none_or(|prefix| prefix.bytes.is_some())
        {
            let mut sent = Vec::new();
            let pulled = opening
                .source
                .pull(&mut sent, 64 * 1024, Duration::from_secs(1));
            assert!(matches!(pulled, Pull::Bytes(_)), "{pulled:?}");
            opening.source.delivered(sent.len() as u64);
        }
        opening.source.disconnected(false);
        host.input(&session, Some(generation), b"exit\r".to_vec())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while host.data_source(&session, Some(generation)).is_ok() {
            assert!(Instant::now() < deadline, "the program never ended");
            std::thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(
            data.resume(&some_peer(), TERMINAL_SUBPROTOCOL, &token, 1)
                .err(),
            Some(Reject::Unavailable)
        );
        assert!(
            data.book
                .source_for(&host, &session, Some(generation), &Origin::Local, &caller)
                .is_ok(),
            "the server cut this caller off, so it still owes it the last screen"
        );
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_server_that_stops_while_it_reads_a_stream_sends_nothing_more() {
        let pulled = [true, false].map(|reads_the_snapshot| {
            let home = tempfile::tempdir().unwrap();
            let host = SessionHost::open(
                home.path(),
                std::path::Path::new("data-stopping"),
                crate::HostTimings::default(),
            )
            .unwrap();
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            let created = host
                .create(crate::CreateSession {
                    shell: Some(shell.to_string()),
                    cwd: Some(home.path().display().to_string()),
                    ..crate::CreateSession::default()
                })
                .unwrap();
            let (session, generation) = (created.manifest.session, created.manifest.generation);
            let data = host_data(&host, DataBook::default());
            let ticket = data
                .book
                .issue(
                    terminal(session.clone(), generation),
                    (None, random_nonce()),
                    &Origin::Local,
                    (&Principal::External, "test", None),
                )
                .unwrap();
            let mut source = data
                .hello(&some_peer(), TERMINAL_SUBPROTOCOL, (&ticket, None), None)
                .unwrap()
                .source;
            if !reads_the_snapshot {
                loop {
                    let mut sent = Vec::new();
                    match source.pull(&mut sent, 64 * 1024, Duration::from_secs(2)) {
                        Pull::Idle => break,
                        Pull::Bytes(count) => source.delivered(count as u64),
                        other => panic!("the terminal is quiet: {other:?}"),
                    }
                }
                let (_, _, stream) = host.data_source(&session, None).unwrap();
                stream.append_inband(&serde_json::json!({"type": "child_exited", "exit_code": 1}));
            }
            let stopping = Arc::downgrade(&host);
            host.set_barrier(Arc::new(move |point| {
                if point == crate::host::Barrier::StreamOffer
                    && let Some(host) = stopping.upgrade()
                {
                    host.shut_down(true, false).unwrap();
                }
            }));
            let pulled = source.pull(&mut Vec::new(), 64 * 1024, Duration::from_secs(30));
            assert!(host.is_shutting_down());
            pulled
        });
        assert!(
            pulled
                .iter()
                .all(|pull| matches!(pull, Pull::Close(CLOSE_GOING_AWAY, PROVIDER_CANCELED))),
            "{pulled:?}"
        );
    }

    #[test]
    fn only_the_caller_whose_stream_is_replaced_hears_what_it_missed() {
        use crate::data_stream::{
            InbandScanner, MissedRequests, Piece, StreamMessage, parse_message, split_snapshot,
        };
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-missed"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let created = host
            .create(crate::CreateSession {
                shell: Some(shell.to_string()),
                cwd: Some(home.path().display().to_string()),
                ..crate::CreateSession::default()
            })
            .unwrap();
        let (session, generation) = (created.manifest.session, created.manifest.generation);
        let data = host_data(&host, DataBook::default());
        let open = |caller: &Principal, behind: Option<Token>| {
            let ticket = data
                .book
                .issue(
                    terminal(session.clone(), generation),
                    (None, random_nonce()),
                    &Origin::Local,
                    (caller, "test", None),
                )
                .unwrap();
            let mut opening = data
                .open_stream(
                    &some_peer(),
                    TERMINAL_SUBPROTOCOL,
                    Handshake::Hello { ticket, behind },
                    None,
                )
                .unwrap();
            let record = data.book.stream(&opening.welcome.token).unwrap();
            let mut sent = Vec::new();
            while record
                .state()
                .prefix
                .as_ref()
                .is_none_or(|prefix| prefix.bytes.is_some())
            {
                let before = sent.len();
                let pulled = opening
                    .source
                    .pull(&mut sent, 64 * 1024, Duration::from_secs(1));
                assert!(matches!(pulled, Pull::Bytes(_)), "{pulled:?}");
                opening.source.delivered((sent.len() - before) as u64);
            }
            let mut unread = sent.as_slice();
            let (_, rest) =
                split_snapshot(|buffer| std::io::Read::read(&mut unread, buffer)).unwrap();
            let messages: Vec<_> = InbandScanner::new(opening.welcome.nonce)
                .feed(&[rest.as_slice(), unread].concat())
                .into_iter()
                .filter_map(|piece| match piece {
                    Piece::Message(message) => Some(parse_message(&message)),
                    Piece::Bytes(_) => None,
                })
                .collect();
            assert_eq!(
                messages
                    .iter()
                    .any(|message| matches!(message, StreamMessage::Facts(_))),
                behind.is_some(),
                "only a stream that replaces one restates the current facts"
            );
            let missed = messages.into_iter().find_map(|message| match message {
                StreamMessage::Missed(missed) => Some(missed),
                _ => None,
            });
            (opening, missed)
        };
        let prints = |output: &str| {
            std::fs::write(home.path().join("output.txt"), output).unwrap();
            let command = if cfg!(windows) { "type" } else { "cat" };
            host.input(
                &session,
                Some(generation),
                format!("{command} output.txt\r").into_bytes(),
            )
            .unwrap();
        };
        let shows = |marker: &str| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !host.text(&session).unwrap().text.contains(marker) {
                assert!(Instant::now() < deadline, "{marker} never showed");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let caller = Principal::External;

        prints("\x1b]52;c;b2xk\x07COPIED_BEFORE");
        shows("COPIED_BEFORE");
        let (mut first, unasked) = open(&caller, None);
        assert_eq!(unasked, None, "a stream that replaces none hears nothing");
        let before_the_copy = Instant::now();
        prints("\x1b]52;c;bmV3\x07COPIED_AFTER");
        shows("COPIED_AFTER");
        let after_the_copy = Instant::now();

        let token = first.welcome.token;
        let mut second = None;
        first.source.disconnected(false);
        for _ in 0..3 {
            if let Some(dropped_at) = &mut data.book.stream(&token).unwrap().state().dropped_at {
                *dropped_at -= RESUME_WINDOW * 2 / 3;
            }
            let youngest = after_the_copy.elapsed();
            let (opening, missed) = open(&caller, Some(token));
            let copy = missed
                .and_then(|missed| missed.last_copy)
                .expect("each try asks again");
            assert_eq!((copy.number, copy.text.as_str()), (1, "new"));
            let age = Duration::from_millis(copy.age_ms);
            let oldest = before_the_copy.elapsed() + Duration::from_millis(1);
            assert!((youngest..=oldest).contains(&age), "{age:?}");
            second = Some(opening);
        }
        let second = second.unwrap();
        for (asker, asked, why) in [
            (&Principal::Window, token, "another caller"),
            (&caller, Token::random(), "a stream the server never opened"),
            (
                &caller,
                second.welcome.token,
                "a stream that missed nothing",
            ),
        ] {
            let (_, missed) = open(asker, Some(asked));
            assert_eq!(missed, Some(MissedRequests::default()), "{why}");
        }
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_token_works_until_its_successor_arrives_and_then_never_again() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-resume"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let data = host_data(&host, DataBook::default());
        let ticket = local_ticket(&data.book, &Principal::External).unwrap();
        let mut initial = data
            .open_stream(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(ticket), None)
            .unwrap();
        let old = initial.welcome.token;
        initial.source.disconnected(false);
        let pending = data.book.stream(&old).unwrap();
        let resume = |token| {
            data.open_stream(
                &some_peer(),
                TERMINAL_SUBPROTOCOL,
                Handshake::Resume { token, count: 0 },
                None,
            )
        };
        let first_answers: Vec<Token> = (0..20)
            .map(|_| {
                let mut lost = resume(old).expect("the client may not have the answer");
                lost.source.disconnected(false);
                lost.welcome.token
            })
            .collect();
        let mut winner = resume(old).unwrap();
        assert!(
            resume(first_answers[0]).is_err(),
            "the server keeps a few answers, not all of them"
        );
        winner.welcome_arrival.confirm();
        winner.source.disconnected(false);
        for replaced in first_answers.iter().chain([&old]) {
            assert_eq!(resume(*replaced).err(), Some(Reject::Unknown));
        }
        assert_eq!(
            data.resume_record(&pending, &some_peer(), TERMINAL_SUBPROTOCOL, &old, 0)
                .err(),
            Some(Reject::Unknown)
        );
        let mut next = resume(winner.welcome.token).expect("the winning token still resumes");
        next.source.disconnected(true);
        assert!(lock(&data.book.streams).is_empty());
        let _ = host.request_shutdown(true);
    }

    fn some_peer() -> Peer {
        paneflow_wire::Duplex::remote(WatchedWire(Arc::default())).peer()
    }

    struct WatchedWire(Arc<AtomicBool>);

    impl paneflow_wire::transport::RemoteStream for WatchedWire {
        fn recv(&self, _: &mut [u8], _: Duration) -> std::io::Result<usize> {
            Ok(0)
        }

        fn send_all(&self, _: &[u8], _: Duration) -> std::io::Result<()> {
            Ok(())
        }

        fn break_off(&self) {
            self.0.store(true, Ordering::Release);
        }
    }

    struct Overlap {
        _home: tempfile::TempDir,
        host: Arc<SessionHost>,
        data: HostData,
        token: Token,
        openings: Vec<Opening>,
        cut: [Arc<AtomicBool>; 2],
    }

    impl Drop for Overlap {
        fn drop(&mut self) {
            let _ = self.host.request_shutdown(true);
        }
    }

    impl Overlap {
        fn of_two_resumes() -> Self {
            let home = tempfile::tempdir().unwrap();
            let host = SessionHost::open(
                home.path(),
                std::path::Path::new("data-overlap"),
                crate::HostTimings::default(),
            )
            .unwrap();
            let data = host_data(&host, DataBook::default());
            let ticket = local_ticket(&data.book, &Principal::External).unwrap();
            let mut initial = data
                .open_stream(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(ticket), None)
                .unwrap();
            let token = initial.welcome.token;
            initial.source.disconnected(false);
            let record = data.book.stream(&token).unwrap();
            let cut: [Arc<AtomicBool>; 2] = Default::default();
            let shared = host.control_shared();
            let openings = std::thread::scope(|scope| {
                let after_the_state_lock = shared.owners(&host);
                let resumes: Vec<_> = (1..)
                    .zip(&cut)
                    .map(|(epoch, cut)| {
                        let peer =
                            paneflow_wire::Duplex::remote(WatchedWire(Arc::clone(cut))).peer();
                        let data = &data;
                        let resume = scope.spawn(move || {
                            data.open_stream(
                                &peer,
                                TERMINAL_SUBPROTOCOL,
                                Handshake::Resume { token, count: 0 },
                                None,
                            )
                        });
                        let deadline = Instant::now() + Duration::from_secs(60);
                        while record.state().epoch != epoch && Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        resume
                    })
                    .collect();
                assert_eq!(record.state().epoch, 2, "both resumes are under way");
                assert!(resumes.iter().all(|resume| !resume.is_finished()));
                drop(after_the_state_lock);
                resumes
                    .into_iter()
                    .map(|resume| resume.join().unwrap().unwrap())
                    .collect()
            });
            Self {
                _home: home,
                host,
                data,
                token,
                openings,
                cut,
            }
        }

        fn resume(&self, token: Token) -> Result<Opening, Reject> {
            self.data.open_stream(
                &some_peer(),
                TERMINAL_SUBPROTOCOL,
                Handshake::Resume { token, count: 0 },
                None,
            )
        }
    }

    #[test]
    fn the_first_of_two_overlapping_resumes_neither_streams_nor_ends_the_second() {
        let mut overlap = Overlap::of_two_resumes();
        let first = &mut overlap.openings[0];
        assert!(matches!(
            first.source.pull(&mut Vec::new(), 16, Duration::ZERO),
            Pull::Close(CLOSE_GOING_AWAY, RESUMED_ELSEWHERE)
        ));
        first.source.disconnected(false);
        let second = overlap.openings[1].welcome.token;
        let record = overlap.data.book.stream(&second).unwrap();
        assert!(record.state().connected);
    }

    #[test]
    fn the_first_of_two_overlapping_resumes_never_confirms_the_token_of_the_second() {
        let overlap = Overlap::of_two_resumes();
        overlap.openings[0].welcome_arrival.confirm();
        assert!(
            overlap.resume(overlap.token).is_ok(),
            "nobody received the token of the second resume"
        );
        let overlap = Overlap::of_two_resumes();
        overlap.openings[1].welcome_arrival.confirm();
        assert_eq!(overlap.resume(overlap.token).err(), Some(Reject::Unknown));
    }

    #[test]
    fn each_overlapping_resume_cuts_the_connection_before_it() {
        let overlap = Overlap::of_two_resumes();
        let cut = || {
            overlap
                .cut
                .each_ref()
                .map(|cut| cut.load(Ordering::Acquire))
        };
        assert_eq!(cut(), [true, false]);
        overlap
            .resume(overlap.openings[1].welcome.token)
            .expect("the newest token resumes");
        assert_eq!(cut(), [true, true]);
    }

    #[test]
    fn a_resume_takes_over_a_held_stream_even_when_every_slot_is_taken() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-takeover"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let created = host
            .create(crate::CreateSession {
                shell: Some(shell.to_string()),
                cwd: Some(home.path().display().to_string()),
                ..crate::CreateSession::default()
            })
            .unwrap();
        let book = Arc::new(DataBook::default());
        let device = |name: &str| HostData {
            origin: Origin::Remote(super::super::RemoteAccess::authenticated_app(name.into())),
            book: Arc::clone(&book),
            ..host_data(&host, DataBook::default())
        };
        let (owner, stranger) = (device("laptop"), device("phone"));
        let hello = || {
            let ticket = book
                .issue(
                    terminal(
                        created.manifest.session.clone(),
                        created.manifest.generation,
                    ),
                    (None, random_nonce()),
                    &owner.origin,
                    (&Principal::Window, "test", None),
                )
                .unwrap();
            owner
                .open(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(ticket))
                .map(output)
        };
        let resume = |data: &HostData, token, count| {
            data.open(
                &some_peer(),
                TERMINAL_SUBPROTOCOL,
                Handshake::Resume { token, count },
            )
            .map(output)
        };
        let pull = |opening: &mut Opening| {
            let mut bytes = Vec::new();
            let pulled = opening
                .source
                .pull(&mut bytes, 16, Duration::from_millis(10));
            (pulled, bytes.len() as u64)
        };
        let mut held = hello().unwrap();
        let _others: Vec<_> = (1..super::super::super::MAX_STREAMING_CONNECTIONS)
            .map(|_| hello().unwrap())
            .collect();
        assert_eq!(hello().err(), Some(Reject::Limit));

        let (_, count) = pull(&mut held);
        assert!(count > 0);
        let first = held.welcome.token;
        assert_eq!(
            resume(&stranger, first, count).err(),
            Some(Reject::Unknown),
            "a token opens nothing for another device"
        );
        assert!(matches!(pull(&mut held).0, Pull::Bytes(_)));

        let mut unheard = resume(&owner, first, count).expect("the owner takes its stream over");
        assert_eq!(
            resume(&stranger, first, count).err(),
            Some(Reject::Unknown),
            "a token that still works opens nothing for another device"
        );
        let mut resumed = resume(&owner, first, count).expect("the answer may be lost");
        assert!(matches!(
            pull(&mut unheard).0,
            Pull::Close(CLOSE_GOING_AWAY, _)
        ));
        unheard.source.disconnected(false);
        let token = resumed.welcome.token;
        resumed.welcome_arrival.confirm();
        assert_eq!(
            resume(&owner, first, count).err(),
            Some(Reject::Unknown),
            "the replaced token opens nothing"
        );
        assert!(matches!(
            pull(&mut held).0,
            Pull::Close(CLOSE_GOING_AWAY, _)
        ));
        held.source.delivered(1 << 20);
        held.source.disconnected(true);
        let record = book.stream(&token).unwrap();
        assert!(record.state().connected && record.state().sent < 1 << 20);
        assert_eq!(
            hello().err(),
            Some(Reject::Limit),
            "its slot is still in use"
        );
        assert!(matches!(pull(&mut resumed).0, Pull::Bytes(_)));
        resumed.source.disconnected(true);
        assert!(hello().is_ok(), "the slot is free once the stream ends");
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_full_stream_book_rejects_new_hellos_but_preserves_resume() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-capacity"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let data = host_data(&host, DataBook::default());
        let issue = |caller: &Principal| local_ticket(&data.book, caller).unwrap();
        let hello =
            |ticket| data.open_stream(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(ticket), None);
        let mut streams = Vec::new();
        for id in 0..MAX_STREAMS / STREAMS_PER_CALLER {
            let caller = Principal::Pane {
                session: id.to_string(),
                workspace: None,
            };
            for _ in 0..STREAMS_PER_CALLER {
                streams.push(hello(issue(&caller)).unwrap());
            }
            let ticket = issue(&caller);
            assert_eq!(hello(ticket).err(), Some(Reject::Limit));
            assert_eq!(hello(ticket).err(), Some(Reject::Unknown));
        }
        let mut dropped = streams.pop().unwrap();
        dropped.source.disconnected(false);
        assert_eq!(hello(issue(&Principal::Window)).err(), Some(Reject::Limit));
        let mut resumed = data
            .open_stream(
                &some_peer(),
                TERMINAL_SUBPROTOCOL,
                Handshake::Resume {
                    token: dropped.welcome.token,
                    count: 0,
                },
                None,
            )
            .unwrap();
        resumed.source.disconnected(true);
        assert!(hello(issue(&Principal::Window)).is_ok());
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_ticket_and_a_token_past_their_lifetime_are_unknown() {
        let home = tempfile::tempdir().unwrap();
        let host = SessionHost::open(
            home.path(),
            std::path::Path::new("data-lifetime"),
            crate::HostTimings::default(),
        )
        .unwrap();
        let shipped = host_data(&host, DataBook::default());
        let expired = host_data(&host, DataBook::with_lifetime(Duration::ZERO));
        let ticket = local_ticket(&shipped.book, &Principal::External).unwrap();
        let mut opened = shipped
            .open_stream(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(ticket), None)
            .expect("a fresh ticket opens a stream");
        let token = opened.welcome.token;
        opened.source.disconnected(false);
        let dropped = shipped
            .book
            .stream(&token)
            .expect("a dropped stream waits for its resume");
        expired.book.insert(dropped).unwrap();
        let stale = local_ticket(&expired.book, &Principal::External).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            expired
                .open_stream(&some_peer(), TERMINAL_SUBPROTOCOL, fresh(stale), None)
                .err(),
            Some(Reject::Unknown),
            "an expired ticket"
        );
        assert_eq!(
            expired
                .open_stream(
                    &some_peer(),
                    TERMINAL_SUBPROTOCOL,
                    Handshake::Resume { token, count: 0 },
                    None
                )
                .err(),
            Some(Reject::Unknown),
            "an expired token"
        );
        assert!(
            shipped
                .open_stream(
                    &some_peer(),
                    TERMINAL_SUBPROTOCOL,
                    Handshake::Resume { token, count: 0 },
                    None
                )
                .is_ok(),
            "the same token resumes within the shipped window"
        );
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn while_a_pane_starts_only_the_process_that_got_the_ticket_or_token_opens_its_stream() {
        use paneflow_wire::client::{Control, Opened, hello};
        use paneflow_wire::data::{DataStream, OpenError};
        let wait = Duration::from_secs(60);
        let home = tempfile::tempdir().unwrap();
        let endpoint = paneflow_home::host_endpoint_path(home.path());
        let host =
            SessionHost::open(home.path(), &endpoint, crate::HostTimings::default()).unwrap();
        let server =
            crate::server::ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let gate = home.path().join("slow-pane");
        let request = |env| crate::CreateSession {
            shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.to_string()),
            cwd: Some(home.path().display().to_string()),
            env,
            ..crate::CreateSession::default()
        };
        let live = host
            .create(request(Default::default()))
            .unwrap()
            .manifest
            .session;
        let slow = request(
            [
                (
                    "PANEFLOW_TEST_CHILD_START_GATE".to_string(),
                    gate.display().to_string(),
                ),
                (
                    "PANEFLOW_TEST_CHILD_START_UNDATED".to_string(),
                    "1".to_string(),
                ),
            ]
            .into(),
        );
        let Opened::Welcome(mut control) =
            Control::open(&endpoint, &hello(1, 1, None), wait).unwrap()
        else {
            panic!("the host endpoint did not welcome a control client");
        };
        let mut ticket = || {
            let answer = control
                .call("data.connect", serde_json::json!({"session": live}))
                .unwrap();
            Ticket::decode(answer["payload"]["ticket"].as_str().unwrap()).unwrap()
        };
        let open = |ticket| DataStream::hello(&endpoint, TERMINAL_SUBPROTOCOL, ticket, wait);
        let refusal = |opened: Result<DataStream, OpenError>| match opened {
            Err(OpenError::Rejected(reason, _)) => Some(reason),
            _ => None,
        };
        let book = &host.control_shared().data;
        std::thread::scope(|scope| {
            let starting = scope.spawn(|| host.create(slow));
            let deadline = Instant::now() + wait;
            while !gate.exists() {
                assert!(Instant::now() < deadline, "the slow pane never started");
                std::thread::sleep(Duration::from_millis(10));
            }
            let own = ticket();
            let stream = open(own).map(|mut stream| {
                let deadline = Instant::now() + wait;
                let snapshot_len = |token| {
                    let record = book.stream(&token).unwrap();
                    let state = record.state();
                    state.prefix.as_ref().map(|prefix| prefix.len)
                };
                while snapshot_len(stream.token()).is_none_or(|len| stream.received() < len) {
                    assert!(Instant::now() < deadline, "the snapshot never arrived");
                    stream.read(Duration::from_millis(100));
                }
                stream
            });
            let reused = refusal(open(own));
            let passed_on = ticket();
            lock(&book.tickets).get_mut(&passed_on).unwrap().process =
                Some((std::process::id(), 1));
            let used_by_another = refusal(open(passed_on));
            let presented_again = refusal(open(passed_on));
            let resumed = stream.map(|stream| {
                let (token, count) = (stream.token(), stream.received());
                stream.drop_without_close();
                let deadline = Instant::now() + wait;
                loop {
                    match DataStream::resume(&endpoint, TERMINAL_SUBPROTOCOL, token, count, wait) {
                        Err(OpenError::Rejected(Reject::AlreadyConnected, _))
                            if Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        resumed => break resumed.map(|stream| stream.close(1000)),
                    }
                }
            });
            let still_starting = gate.exists();
            std::fs::remove_file(&gate).unwrap();
            let started = starting.join().unwrap();
            assert!(
                matches!(started, Ok(_) | Err(HostError::LaunchPending(_))),
                "{:?}",
                started.err()
            );
            assert!(still_starting);
            assert!(matches!(resumed, Ok(Ok(()))), "{resumed:?}");
            assert_eq!(reused, Some(Reject::Unknown), "a used ticket is unknown");
            assert_eq!(
                used_by_another,
                Some(Reject::Undecided),
                "another process is still in doubt"
            );
            assert_eq!(
                presented_again,
                Some(Reject::Unknown),
                "a ticket met with doubt is gone"
            );
        });
        let _ = host.request_shutdown(true);
        let _ = server.stop();
    }

    #[test]
    fn a_ticket_works_once_for_its_own_user_and_subprotocol() {
        let book = DataBook::default();
        let generation = SessionGeneration::FIRST;
        let ticket = book
            .issue(
                terminal(session(), generation),
                (Some(TERMINAL_SUBPROTOCOL.to_string()), random_nonce()),
                &Origin::Local,
                (&Principal::External, "test", None),
            )
            .unwrap();
        assert!(
            book.redeem(&ticket, &Origin::Local, TERMINAL_SUBPROTOCOL)
                .is_ok()
        );
        assert_eq!(
            book.redeem(&ticket, &Origin::Local, TERMINAL_SUBPROTOCOL)
                .err(),
            Some(Reject::Unknown),
            "a used ticket is unknown"
        );
        let foreign = book
            .issue(
                terminal(session(), generation),
                (None, random_nonce()),
                &Origin::Remote(super::super::RemoteAccess::anonymous()),
                (&Principal::External, "test", None),
            )
            .unwrap();
        assert_eq!(
            book.redeem(&foreign, &Origin::Local, TERMINAL_SUBPROTOCOL)
                .err(),
            Some(Reject::Unknown),
            "a ticket issued to another user is refused"
        );
        for (issued_to, brought_by, works) in [
            (Origin::Local, Origin::OtherAccount(1001), false),
            (Origin::OtherAccount(1001), Origin::Local, false),
            (
                Origin::OtherAccount(1001),
                Origin::OtherAccount(1002),
                false,
            ),
            (Origin::OtherAccount(1001), Origin::OtherAccount(1001), true),
        ] {
            let ticket = book
                .issue(
                    terminal(session(), generation),
                    (None, random_nonce()),
                    &issued_to,
                    (&Principal::External, "test", None),
                )
                .unwrap();
            assert_eq!(
                book.redeem(&ticket, &brought_by, TERMINAL_SUBPROTOCOL)
                    .is_ok(),
                works
            );
        }
        let other = book
            .issue(
                terminal(session(), generation),
                (
                    Some("paneflow.data.bytes.v1".to_string()),
                    paneflow_wire::data::random_nonce(),
                ),
                &Origin::Local,
                (&Principal::External, "test", None),
            )
            .unwrap();
        assert_eq!(
            book.redeem(&other, &Origin::Local, TERMINAL_SUBPROTOCOL)
                .err(),
            Some(Reject::WrongSubprotocol)
        );
    }
}
