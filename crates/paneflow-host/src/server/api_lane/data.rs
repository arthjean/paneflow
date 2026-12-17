use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use paneflow_wire::Peer;
use paneflow_wire::data::{
    CLOSE_FAILED, CLOSE_GOING_AWAY, CLOSE_RECONNECT, CLOSE_SURFACE_CLOSED, CLOSE_UNAVAILABLE,
    DataProvider, Handshake, Opening, PROVIDER_CANCELED, PROVIDER_FAILED, PROVIDER_UNAVAILABLE,
    Pull, RECONNECT_REQUIRED, RESUME_WINDOW, Reject, SURFACE_CLOSED, StreamSource,
    TERMINAL_SUBPROTOCOL, TICKET_LIFETIME, Ticket, Token, Welcome,
};

use crate::HostError;
use crate::host::SessionHost;
use crate::runtime::RuntimeError;
use crate::stream::{OutputStream, StreamWait};
use paneflow_config::schema::{SessionGeneration, SessionId};

pub(crate) const LOCAL_USER: &str = "local";

struct Issued {
    client: String,
    session: SessionId,
    generation: SessionGeneration,
    subprotocol: Option<String>,
    user: String,
    issued: Instant,
}

#[derive(Clone)]
struct Prefix {
    bytes: Option<Arc<Vec<u8>>>,
    len: u64,
    log_start: u64,
}

struct RecordState {
    token: Token,
    prefix: Option<Prefix>,
    sent: u64,
    connected: bool,
    dropped_at: Option<Instant>,
    unavailable: bool,
}

struct StreamRecord {
    client: String,
    session: SessionId,
    generation: SessionGeneration,
    runtime_id: Option<u64>,
    nonce: u64,
    user: String,
    subprotocol: String,
    stream: Option<Arc<OutputStream>>,
    state: Mutex<RecordState>,
}

impl StreamRecord {
    fn state(&self) -> MutexGuard<'_, RecordState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(crate) struct DataBook {
    tickets: Mutex<HashMap<Ticket, Issued>>,
    streams: Mutex<HashMap<Token, Arc<StreamRecord>>>,
    lifetime: Option<Duration>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DataBook {
    pub(super) fn attached(
        &self,
        client: &str,
        session: &SessionId,
        generation: SessionGeneration,
    ) -> bool {
        lock(&self.streams).values().any(|r| {
            r.client == client
                && &r.session == session
                && r.generation == generation
                && r.subprotocol == TERMINAL_SUBPROTOCOL
                && r.stream.is_some()
                && r.state().connected
        })
    }

    fn ticket_lifetime(&self) -> Duration {
        self.lifetime.unwrap_or(TICKET_LIFETIME)
    }

    fn resume_window(&self) -> Duration {
        self.lifetime.unwrap_or(RESUME_WINDOW)
    }

    pub(crate) fn issue(
        &self,
        session: SessionId,
        generation: SessionGeneration,
        subprotocol: Option<String>,
        user: &str,
        client: &str,
    ) -> Ticket {
        let ticket = Ticket::random();
        let lifetime = self.ticket_lifetime();
        let mut tickets = lock(&self.tickets);
        tickets.retain(|_, issued| issued.issued.elapsed() <= lifetime);
        tickets.insert(
            ticket,
            Issued {
                client: client.to_owned(),
                session,
                generation,
                subprotocol,
                user: user.to_string(),
                issued: Instant::now(),
            },
        );
        ticket
    }

    fn redeem(&self, ticket: &Ticket, user: &str, subprotocol: &str) -> Result<Issued, Reject> {
        let issued = lock(&self.tickets).remove(ticket).ok_or(Reject::Unknown)?;
        if issued.issued.elapsed() > self.ticket_lifetime() || issued.user != user {
            return Err(Reject::Unknown);
        }
        if issued
            .subprotocol
            .as_deref()
            .is_some_and(|wanted| wanted != subprotocol)
        {
            return Err(Reject::WrongSubprotocol);
        }
        Ok(issued)
    }

    fn sweep(&self) {
        let window = self.resume_window();
        lock(&self.streams).retain(|_, record| {
            let state = record.state();
            state.connected
                || state
                    .dropped_at
                    .is_none_or(|since| since.elapsed() <= window)
        });
    }

    fn insert(&self, record: Arc<StreamRecord>) {
        let token = record.state().token;
        lock(&self.streams).insert(token, record);
    }

    fn rekey(&self, old: &Token, new: Token, record: &Arc<StreamRecord>) {
        let mut streams = lock(&self.streams);
        streams.remove(old);
        streams.insert(new, Arc::clone(record));
    }

    fn forget(&self, record: &Arc<StreamRecord>) {
        let token = record.state().token;
        lock(&self.streams).remove(&token);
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
    pub(crate) user: String,
    pub(crate) shutdown: Arc<AtomicBool>,
}

impl HostData {
    fn welcome(&self, record: &Arc<StreamRecord>, position: u64) -> Opening {
        let token = record.state().token;
        let window = u32::try_from(self.book.resume_window().as_millis()).unwrap_or(u32::MAX);
        Opening {
            welcome: Welcome {
                token,
                resume_window_ms: window,
                nonce: record.nonce,
            },
            source: Box::new(Source {
                host: Arc::clone(&self.host),
                book: Arc::clone(&self.book),
                record: Arc::clone(record),
                shutdown: Arc::clone(&self.shutdown),
                position,
                closing: None,
            }),
        }
    }

    fn hello(&self, ticket: &Ticket, subprotocol: &str) -> Result<Opening, Reject> {
        let issued = self.book.redeem(ticket, &self.user, subprotocol)?;
        let source = self
            .host
            .data_source(&issued.session, Some(issued.generation))
            .ok();
        let record = Arc::new(StreamRecord {
            client: issued.client,
            session: issued.session,
            generation: issued.generation,
            runtime_id: source.as_ref().map(|(_, runtime_id, _)| *runtime_id),
            nonce: paneflow_wire::data::random_nonce(),
            user: issued.user,
            subprotocol: subprotocol.to_string(),
            stream: source.map(|(_, _, stream)| stream),
            state: Mutex::new(RecordState {
                token: Token::random(),
                prefix: None,
                sent: 0,
                connected: true,
                dropped_at: None,
                unavailable: false,
            }),
        });
        self.book.insert(Arc::clone(&record));
        Ok(self.welcome(&record, 0))
    }

    fn resume(&self, token: &Token, count: u64, subprotocol: &str) -> Result<Opening, Reject> {
        let record = lock(&self.book.streams)
            .get(token)
            .cloned()
            .ok_or(Reject::Unknown)?;
        if record.user != self.user {
            return Err(Reject::Unknown);
        }
        if record.subprotocol != subprotocol {
            return Err(Reject::WrongSubprotocol);
        }
        let fresh = Token::random();
        {
            let mut state = record.state();
            if state.connected {
                return Err(Reject::AlreadyConnected);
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
            state.connected = true;
            state.dropped_at = None;
            state.token = fresh;
        }
        self.book.rekey(token, fresh, &record);
        self.host.control_shared().terminal_changed(
            &self.host,
            &record.client,
            &record.session,
            record.generation,
            "restore",
        );
        Ok(self.welcome(&record, count))
    }

    fn open_stream(&self, subprotocol: &str, handshake: Handshake) -> Result<Opening, Reject> {
        self.book.sweep();
        match handshake {
            Handshake::Hello { ticket } => self.hello(&ticket, subprotocol),
            Handshake::Resume { token, count } => self.resume(&token, count, subprotocol),
        }
    }
}

impl DataProvider for HostData {
    fn open(
        &self,
        _peer: &Peer,
        subprotocol: &str,
        handshake: Handshake,
    ) -> Result<Opening, Reject> {
        self.open_stream(subprotocol, handshake)
    }
}

struct Source {
    host: Arc<SessionHost>,
    book: Arc<DataBook>,
    record: Arc<StreamRecord>,
    shutdown: Arc<AtomicBool>,
    position: u64,
    closing: Option<u16>,
}

impl Source {
    fn close(&mut self, code: u16, reason: &'static str) -> Pull {
        self.closing = Some(code);
        if code == CLOSE_RECONNECT {
            self.record.state().unavailable = true;
        }
        Pull::Close(code, reason)
    }

    fn surface_closed(&self) -> bool {
        self.host.current_generation(&self.record.session) != Some(self.record.generation)
    }

    fn prefix(&mut self) -> Result<Prefix, Pull> {
        if let Some(prefix) = self.record.state().prefix.as_ref() {
            return Ok(prefix.clone());
        }
        let checkpoint = match self
            .host
            .checkpoint(&self.record.session, Some(self.record.generation))
        {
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
        let mut bytes = checkpoint.snapshot;
        bytes.extend(crate::data_stream::encode(
            self.record.nonce,
            &crate::data_stream::resize_message(checkpoint.cols, checkpoint.rows, checkpoint.cell),
        ));
        if let Some(appearance) = checkpoint.appearance.as_ref() {
            bytes.extend(crate::data_stream::encode(
                self.record.nonce,
                &crate::data_stream::theme_message(appearance),
            ));
        }
        let prefix = Prefix {
            len: bytes.len() as u64,
            bytes: Some(Arc::new(bytes)),
            log_start: checkpoint.offset,
        };
        self.record.state().prefix = Some(prefix.clone());
        Ok(prefix)
    }
}

impl StreamSource for Source {
    fn pull(&mut self, buffer: &mut Vec<u8>, max: usize, wait: Duration) -> Pull {
        if self.shutdown.load(Ordering::Acquire) || self.host.is_shutting_down() {
            return self.close(CLOSE_GOING_AWAY, PROVIDER_CANCELED);
        }
        if self.record.subprotocol != TERMINAL_SUBPROTOCOL {
            return self.close(CLOSE_UNAVAILABLE, PROVIDER_UNAVAILABLE);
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
            buffer.extend_from_slice(&prefix[start..end]);
            return Pull::Bytes(end - start);
        }
        let Some(stream) = self.record.stream.clone() else {
            return self.close(CLOSE_SURFACE_CLOSED, SURFACE_CLOSED);
        };
        let offset = log_start + (self.position - prefix_len);
        let deadline = Instant::now() + wait;
        loop {
            match stream.read_sealed(offset, max, self.record.nonce) {
                Ok(slice) if !slice.data.is_empty() => {
                    let count = slice.data.len();
                    buffer.extend_from_slice(&slice.data);
                    return Pull::Bytes(count);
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
        let mut state = self.record.state();
        state.sent = state.sent.max(self.position);
        if let Some(prefix) = state.prefix.as_mut()
            && self.position >= prefix.len
        {
            prefix.bytes = None;
        }
    }

    fn disconnected(&mut self, ended: bool) {
        let finished = ended && self.closing.is_none_or(|code| code != CLOSE_RECONNECT);
        {
            let mut state = self.record.state();
            state.connected = false;
            state.dropped_at = Some(Instant::now());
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionId {
        SessionId::parse("123e4567-e89b-42d3-a456-426614174000").unwrap()
    }

    fn host_data(host: &Arc<SessionHost>, book: DataBook) -> HostData {
        HostData {
            host: Arc::clone(host),
            book: Arc::new(book),
            user: LOCAL_USER.to_string(),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn the_shipped_ticket_lifetime_and_resume_window_are_sixty_seconds() {
        let book = DataBook::default();
        assert_eq!(book.ticket_lifetime(), Duration::from_secs(60));
        assert_eq!(book.resume_window(), Duration::from_secs(60));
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
        let ticket = shipped.book.issue(
            session(),
            SessionGeneration::FIRST,
            None,
            LOCAL_USER,
            "test",
        );
        let mut opened = shipped
            .open_stream(TERMINAL_SUBPROTOCOL, Handshake::Hello { ticket })
            .expect("a fresh ticket opens a stream");
        let token = opened.welcome.token;
        opened.source.disconnected(false);
        let dropped = lock(&shipped.book.streams)
            .get(&token)
            .cloned()
            .expect("a dropped stream waits for its resume");
        expired.book.insert(dropped);
        let stale = expired.book.issue(
            session(),
            SessionGeneration::FIRST,
            None,
            LOCAL_USER,
            "test",
        );
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            expired
                .open_stream(TERMINAL_SUBPROTOCOL, Handshake::Hello { ticket: stale })
                .err(),
            Some(Reject::Unknown),
            "an expired ticket"
        );
        assert_eq!(
            expired
                .open_stream(TERMINAL_SUBPROTOCOL, Handshake::Resume { token, count: 0 })
                .err(),
            Some(Reject::Unknown),
            "an expired token"
        );
        assert!(
            shipped
                .open_stream(TERMINAL_SUBPROTOCOL, Handshake::Resume { token, count: 0 })
                .is_ok(),
            "the same token resumes within the shipped window"
        );
        let _ = host.request_shutdown(true);
    }

    #[test]
    fn a_ticket_works_once_for_its_own_user_and_subprotocol() {
        let book = DataBook::default();
        let generation = SessionGeneration::FIRST;
        let ticket = book.issue(
            session(),
            generation,
            Some(TERMINAL_SUBPROTOCOL.to_string()),
            LOCAL_USER,
            "test",
        );
        assert!(
            book.redeem(&ticket, LOCAL_USER, TERMINAL_SUBPROTOCOL)
                .is_ok()
        );
        assert_eq!(
            book.redeem(&ticket, LOCAL_USER, TERMINAL_SUBPROTOCOL).err(),
            Some(Reject::Unknown),
            "a used ticket is unknown"
        );
        let foreign = book.issue(session(), generation, None, "someone-else", "test");
        assert_eq!(
            book.redeem(&foreign, LOCAL_USER, TERMINAL_SUBPROTOCOL)
                .err(),
            Some(Reject::Unknown),
            "a ticket issued to another user is refused"
        );
        let other = book.issue(
            session(),
            generation,
            Some("paneflow.data.bytes.v1".to_string()),
            LOCAL_USER,
            "test",
        );
        assert_eq!(
            book.redeem(&other, LOCAL_USER, TERMINAL_SUBPROTOCOL).err(),
            Some(Reject::WrongSubprotocol)
        );
    }

    #[test]
    fn a_ticket_past_its_lifetime_is_unknown() {
        let book = DataBook::with_lifetime(Duration::ZERO);
        let ticket = book.issue(
            session(),
            SessionGeneration::FIRST,
            None,
            LOCAL_USER,
            "test",
        );
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            book.redeem(&ticket, LOCAL_USER, TERMINAL_SUBPROTOCOL).err(),
            Some(Reject::Unknown)
        );
    }
}
