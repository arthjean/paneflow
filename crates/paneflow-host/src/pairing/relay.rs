use super::clock::Deadline;
use super::front::Front;
use super::obstacle::Obstacle;
use super::quic::{self, Entrance, Paths, Standing, Stream};
use super::{Hash, Message, STEP, Token};
use iroh::endpoint::{Connection, Incoming};
use iroh::{Endpoint, SecretKey};
use paneflow_api::methods::host::RelayState;
use paneflow_relay_protocol::{
    Answer, Declaration, Identity, MAX_DEVICES, PairingAccess, PairingSecret, Refusal,
    RelayAddress, seal,
};
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, SystemTime};
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

const HANDSHAKES: usize = 128;
const MAX_ANSWER: usize = 64 * 1024;
const SHORTEST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
const FAREWELL: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct Invite {
    pub(super) token: Token,
    pub(super) secret: PairingSecret,
    pub(super) expires: Deadline,
}

impl Invite {
    pub(super) fn access(&self) -> PairingAccess {
        PairingAccess {
            access: self.secret.access(),
            remaining_ms: self.expires.left().as_millis() as u64,
        }
    }
}

#[derive(Clone)]
pub(super) struct Wanted {
    pub(super) round: u64,
    pub(super) devices: BTreeSet<Identity>,
    pub(super) invite: Option<Invite>,
    pub(super) checked_in: Option<u64>,
}

impl Wanted {
    pub(super) fn by(devices: BTreeSet<Identity>) -> Self {
        Self {
            round: 1,
            devices,
            invite: None,
            checked_in: None,
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.devices.is_empty() && self.invite.is_none()
    }

    fn asks_for_a_check(&self) -> bool {
        self.checked_in == Some(self.round)
    }
}

#[derive(Clone, Default)]
pub(super) struct Seen {
    round: u64,
    pub(super) joined: bool,
    pub(super) answered: bool,
    pub(super) is_stopped: bool,
    is_not_allowed: bool,
    pub(super) problem: Option<String>,
    pub(super) discovery: Option<u16>,
}

pub(super) struct Relay {
    front: Arc<Front>,
    pub(super) address: RelayAddress,
    seen: watch::Receiver<Seen>,
    stop: CancellationToken,
    running: Option<JoinHandle<()>>,
}

impl Relay {
    pub(super) fn start(
        address: RelayAddress,
        seed: Hash,
        front: Arc<Front>,
        paths: Paths,
    ) -> io::Result<Self> {
        let (report, seen) = watch::channel(Seen::default());
        let stop = CancellationToken::new();
        let key = SecretKey::from_bytes(&seed);
        let link = Link {
            http: http(&paths)?,
            address: address.clone(),
            server: Identity::new(*key.public().as_bytes()),
            key,
            paths,
            front: Arc::clone(&front),
            issued_ms: 0,
            clock_ahead_ms: 0,
            is_declared: false,
            api: None,
            pairing: None,
        };
        let stopped = stop.clone();
        let running = quic::runtime()?.spawn(async move {
            stopped.run_until_cancelled_owned(link.run(report)).await;
        });
        Ok(Self {
            front,
            address,
            seen,
            stop,
            running: Some(running),
        })
    }

    pub(super) fn seen(&self) -> Seen {
        self.seen.borrow().clone()
    }

    pub(super) fn round(&self) -> u64 {
        self.front.wanted.borrow().round
    }

    pub(super) fn state(&self) -> RelayState {
        let seen = self.seen.borrow();
        let wanted = self.front.wanted.borrow();
        let is_settling =
            seen.round < wanted.round && (!wanted.is_idle() || wanted.asks_for_a_check());
        match () {
            () if is_settling => RelayState::Connecting,
            () if seen.is_not_allowed => RelayState::NotAllowed,
            () if seen.is_stopped => RelayState::Failed,
            () if seen.problem.is_some() => RelayState::Retrying,
            () if seen.joined => RelayState::Connected,
            () if seen.answered => RelayState::Ready,
            () => RelayState::Idle,
        }
    }

    pub(super) fn waiter(&self) -> Waiter {
        Waiter(self.seen.clone())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(running) = self.running.take() {
            let _ = quic::within(FAREWELL, async { running.await.map_err(io::Error::other) });
        }
    }
}

pub(super) struct Waiter(watch::Receiver<Seen>);

impl Waiter {
    pub(super) fn wait(mut self, round: u64, patience: Duration) -> io::Result<Seen> {
        quic::within(patience, async {
            self.0
                .wait_for(|seen| seen.round >= round)
                .await
                .map(|seen| seen.clone())
                .map_err(io::Error::other)
        })
    }
}

pub(super) fn http(paths: &Paths) -> io::Result<reqwest::Client> {
    paths.network.allowed()?;
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(STEP)
        .tls_backend_preconfigured(
            paths
                .trust
                .client_config(rustls::crypto::ring::default_provider().into())?,
        )
        .build()
        .map_err(io::Error::other)
}

pub(super) fn host(address: &RelayAddress) -> String {
    let text = address.to_string();
    let bare = text
        .split_once("://")
        .map_or(text.as_str(), |(_, rest)| rest);
    bare.trim_end_matches('/').to_owned()
}

struct Link {
    http: reqwest::Client,
    address: RelayAddress,
    key: SecretKey,
    server: Identity,
    paths: Paths,
    front: Arc<Front>,
    issued_ms: u64,
    clock_ahead_ms: i64,
    is_declared: bool,
    api: Option<Door>,
    pairing: Option<(Token, Door)>,
}

impl Link {
    async fn run(mut self, report: watch::Sender<Seen>) {
        let mut wanted = self.front.wanted.subscribe();
        let mut failures = 0;
        loop {
            let mut want = wanted.borrow_and_update().clone();
            want.invite = want.invite.filter(|invite| !invite.expires.is_past());
            let settled = tokio::select! {
                biased;
                _ = wanted.changed() => continue,
                settled = self.settle(&want) => settled,
            };
            let mut seen = Seen {
                round: want.round,
                answered: report.borrow().answered,
                ..Seen::default()
            };
            let pause = match settled {
                Ok(None) => {
                    if want.asks_for_a_check() {
                        seen.answered = true;
                    } else {
                        seen.problem = report.borrow().problem.clone();
                        seen.is_stopped = seen.problem.is_some();
                        seen.is_not_allowed = report.borrow().is_not_allowed;
                    }
                    None
                }
                Ok(Some(answer)) => {
                    failures = 0;
                    seen.joined = true;
                    seen.answered = true;
                    seen.discovery = answer.discovery_port;
                    Some(
                        Duration::from_millis(answer.renew_ms).clamp(SHORTEST_PAUSE, LONGEST_PAUSE),
                    )
                }
                Err(trouble) => {
                    let (Trouble::Passing(problem)
                    | Trouble::NotAllowed(problem)
                    | Trouble::Refused(problem)) = &trouble;
                    log::warn!("paneflow-host: pairing: {problem}");
                    seen.answered = false;
                    seen.is_not_allowed = matches!(trouble, Trouble::NotAllowed(_));
                    seen.problem = Some(problem.clone());
                    seen.is_stopped = !matches!(trouble, Trouble::Passing(_)) || want.is_idle();
                    let pause = SHORTEST_PAUSE * (1 << failures.min(6));
                    failures += 1;
                    (!seen.is_stopped).then(|| pause.min(LONGEST_PAUSE))
                }
            };
            let has_joined = seen.joined;
            report.send_replace(seen);
            let elapsed = async {
                match pause {
                    Some(pause) => tokio::time::sleep(pause).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = wanted.changed() => {}
                () = elapsed => {}
                () = self.is_lost(), if has_joined => {
                    tokio::time::sleep(SHORTEST_PAUSE).await;
                }
            }
        }
    }

    async fn settle(&mut self, want: &Wanted) -> Result<Option<Answer>, Trouble> {
        let invited = want.invite.as_ref().map(|invite| invite.token);
        if self.pairing.as_ref().map(|(token, _)| *token) != invited {
            self.pairing = None;
        }
        if want.devices.is_empty() {
            self.api = None;
        }
        if want.is_idle() {
            let is_declared = std::mem::take(&mut self.is_declared);
            if want.asks_for_a_check() {
                self.declare(want).await?;
            } else if is_declared {
                let _ = self.declare(want).await;
            }
            return Ok(None);
        }
        self.is_declared = true;
        let answer = self.declare(want).await?;
        self.join(want, &answer).await?;
        Ok(Some(answer))
    }

    async fn declare(&mut self, want: &Wanted) -> Result<Answer, Trouble> {
        let answer = self.post(want).await?;
        let answer = match answer.refused {
            Some(Refusal::ClockSkew | Refusal::Replayed) => {
                self.clock_ahead_ms = answer.clock_ms as i64 - unix_ms() as i64;
                self.issued_ms = 0;
                self.post(want).await?
            }
            _ => answer,
        };
        let relay = host(&self.address);
        match answer.refused {
            None => Ok(answer),
            Some(Refusal::ServerNotAllowed) => Err(Trouble::NotAllowed(format!(
                "The relay {relay} does not allow this server."
            ))),
            Some(Refusal::WrongRelay) => Err(Trouble::Refused(format!(
                "The relay {relay} answers under another address. Use the address written in its settings."
            ))),
            Some(Refusal::Invalid) => Err(Trouble::Refused(format!(
                "The relay {relay} refused this server."
            ))),
            Some(Refusal::ClockSkew | Refusal::Replayed) => Err(Trouble::Passing(format!(
                "The relay {relay} refused this server. Check the clocks of both machines."
            ))),
        }
    }

    async fn post(&mut self, want: &Wanted) -> Result<Answer, String> {
        let now = unix_ms().saturating_add_signed(self.clock_ahead_ms);
        self.issued_ms = now.max(self.issued_ms + 1);
        let declaration = Declaration {
            relay: self.address.to_string(),
            server: self.server,
            issued_ms: self.issued_ms,
            devices: want.devices.iter().take(MAX_DEVICES).copied().collect(),
            pairing: want.invite.as_ref().map(Invite::access),
        };
        let relay = host(&self.address);
        let sealed = seal(&declaration, |message| {
            Ok::<_, serde_json::Error>(self.key.sign(message).to_bytes().to_vec())
        })
        .map_err(|_| "Could not sign for the relay.".to_owned())?;
        let unreachable = |error| {
            format!(
                "Could not reach the relay {relay}. {}",
                Obstacle::of(&error).advice()
            )
        };
        let mut response = self
            .http
            .post(self.address.declaration())
            .body(sealed)
            .send()
            .await
            .map_err(unreachable)?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_ANSWER {
                break;
            }
        }
        serde_json::from_slice(&body)
            .map_err(|_| format!("The server at {relay} is not a Paneflow relay."))
    }

    async fn join(&mut self, want: &Wanted, answer: &Answer) -> Result<(), String> {
        let relay = host(&self.address);
        let failed = |_| format!("Could not open a connection to the relay {relay}.");
        if !want.devices.is_empty() {
            if self.api.as_ref().is_some_and(Door::is_denied) {
                self.api = None;
            }
            match &self.api {
                Some(door) if !door.is_joined() => door.endpoint.network_change().await,
                Some(_) => {}
                None => {
                    let space = self.address.server_space(&self.server);
                    let entrance = self.entrance(&space, None, answer, quic::API);
                    let door = Door::open(&entrance, &self.front).await.map_err(failed)?;
                    self.api = Some(door);
                }
            }
        }
        if let Some(invite) = &want.invite
            && self.pairing.is_none()
        {
            let access = invite.secret.access();
            let space = self.address.pairing_space(&self.server, &access);
            let token = invite.secret.token();
            let entrance = self.entrance(&space, Some(&token), answer, quic::PAIR);
            let door = Door::open(&entrance, &self.front).await.map_err(failed)?;
            self.pairing = Some((invite.token, door));
        }
        for door in self.doors() {
            let joined = quic::until(&door.endpoint, |standing| match standing {
                Standing::Joined => Some(true),
                Standing::Denied(_) => Some(false),
                Standing::Joining => None,
            });
            match tokio::time::timeout(STEP, joined).await {
                Ok(true) => {}
                Ok(false) => return Err(format!("The relay {relay} refused this server.")),
                Err(_) => return Err(format!("The relay {relay} did not answer.")),
            }
        }
        Ok(())
    }

    fn entrance<'a>(
        &'a self,
        space: &'a str,
        token: Option<&'a str>,
        answer: &Answer,
        protocol: &'static [u8],
    ) -> Entrance<'a> {
        Entrance {
            seed: self.key.to_bytes(),
            space,
            token,
            discovery: answer.discovery_port,
            protocol,
            paths: &self.paths,
            takes_calls: true,
        }
    }

    fn doors(&self) -> impl Iterator<Item = &Door> {
        self.api
            .iter()
            .chain(self.pairing.as_ref().map(|(_, door)| door))
    }

    async fn is_lost(&self) {
        let lost = |standing| (standing != Standing::Joined).then_some(());
        let mut doors = self.doors().map(|door| quic::until(&door.endpoint, lost));
        match (doors.next(), doors.next()) {
            (Some(one), Some(other)) => tokio::select! {
                () = one => {}
                () = other => {}
            },
            (Some(only), None) => only.await,
            _ => std::future::pending().await,
        }
    }
}

enum Trouble {
    Passing(String),
    NotAllowed(String),
    Refused(String),
}

impl From<String> for Trouble {
    fn from(problem: String) -> Self {
        Self::Passing(problem)
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

struct Door {
    endpoint: Endpoint,
    accepting: JoinHandle<()>,
}

impl Door {
    async fn open(entrance: &Entrance<'_>, front: &Arc<Front>) -> io::Result<Self> {
        let endpoint = entrance.bind().await?;
        let accepting = tokio::spawn(accept(
            endpoint.clone(),
            entrance.protocol,
            Arc::clone(front),
        ));
        Ok(Self {
            endpoint,
            accepting,
        })
    }

    fn is_joined(&self) -> bool {
        quic::now(&self.endpoint) == Standing::Joined
    }

    fn is_denied(&self) -> bool {
        matches!(quic::now(&self.endpoint), Standing::Denied(_))
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.accepting.abort();
        let endpoint = self.endpoint.clone();
        if let Ok(runtime) = quic::runtime() {
            runtime.spawn(async move { endpoint.close().await });
        }
    }
}

#[derive(Default)]
struct Place(AtomicU8);

impl Place {
    const OPEN: u8 = 0;
    const KEPT: u8 = 1;
    const LOST: u8 = 2;

    fn becomes(&self, next: u8) -> bool {
        self.0
            .compare_exchange(Self::OPEN, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

async fn accept(endpoint: Endpoint, protocol: &'static [u8], front: Arc<Front>) {
    let mut handshakes: VecDeque<(AbortHandle, Arc<Place>)> = VecDeque::new();
    while let Some(incoming) = endpoint.accept().await {
        handshakes.retain(|(handshake, _)| !handshake.is_finished());
        if handshakes.len() >= HANDSHAKES {
            let oldest = handshakes
                .iter()
                .position(|(_, place)| place.becomes(Place::LOST))
                .and_then(|at| handshakes.remove(at));
            let Some((oldest, _)) = oldest else {
                incoming.refuse();
                continue;
            };
            oldest.abort();
        }
        let front = Arc::clone(&front);
        let place = Arc::new(Place::default());
        let own = Arc::clone(&place);
        let handshake = tokio::spawn(async move {
            let known_by = Instant::now() + STEP;
            if let Ok(Ok(connection)) = timeout_at(known_by, shake(incoming)).await {
                if protocol == quic::PAIR {
                    pair(front, connection, &own, known_by).await;
                } else {
                    greet(front, connection).await;
                }
            }
        });
        handshakes.push_back((handshake.abort_handle(), place));
    }
}

async fn shake(incoming: Incoming) -> io::Result<Connection> {
    let accepting = incoming.accept().map_err(io::Error::other)?;
    accepting.await.map_err(io::Error::other)
}

fn on_a_thread(name: &str, work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(work);
}

struct Stranger(Connection);

impl Drop for Stranger {
    fn drop(&mut self) {
        self.0.close(quic::ABANDONED, b"");
    }
}

impl Stranger {
    fn leave(self) {
        self.0.close(quic::DONE, b"");
    }

    async fn first_stream(&self) -> Option<Stream> {
        let first = tokio::time::timeout(STEP, self.0.accept_bi()).await;
        Stream::new(first.ok()?.ok()?, self.0.clone()).ok()
    }
}

async fn pair(front: Arc<Front>, connection: Connection, place: &Place, known_by: Instant) {
    let key = *connection.remote_id().as_bytes();
    let guest = Stranger(connection);
    let said = timeout_at(known_by, async {
        let stream = guest.first_stream().await?;
        let first = stream.first_message().await.ok()?;
        Some((stream, first))
    });
    if let Ok(Some((stream, first))) = said.await {
        if let Some(objection) = front.objection(&first, Some(key)) {
            stream.answer(&objection).await;
        } else if place.becomes(Place::KEPT) {
            welcome_guest(front, stream, first, key).await;
        }
    }
    guest.leave();
}

async fn welcome_guest(front: Arc<Front>, mut stream: Stream, first: Message, key: Hash) {
    let (tell, told) = tokio::sync::oneshot::channel();
    let desk = Arc::clone(&front);
    on_a_thread("pairing-request", move || {
        let exchanged = desk.pair(&mut stream, first, Some(key));
        let _ = tell.send((stream, exchanged));
    });
    if let Ok((stream, exchanged)) = told.await {
        if exchanged.is_answered {
            stream.finish().await;
        }
        if let Some(token) = exchanged.claimed {
            front.withdraw(&token);
        }
    }
}

async fn greet(front: Arc<Front>, connection: Connection) {
    let key = *connection.remote_id().as_bytes();
    if front.welcome(key, &connection) {
        quic::trust_as_a_device(&connection);
        tokio::spawn(serve(front, connection));
        return;
    }
    front.left(key, &connection);
    let stranger = Stranger(connection);
    if let Some(stream) = stranger.first_stream().await {
        let (told, refused) = tokio::sync::oneshot::channel::<()>();
        on_a_thread("pairing-refusal", move || {
            front.serve(Some(key), stream, None, || {});
            drop(told);
        });
        let _ = refused.await;
        let _ = tokio::time::timeout(FAREWELL, stranger.0.closed()).await;
    }
    stranger.leave();
}

async fn serve(front: Arc<Front>, connection: Connection) {
    let key = *connection.remote_id().as_bytes();
    while let Ok(streams) = connection.accept_bi().await {
        let (front, connection) = (Arc::clone(&front), connection.clone());
        on_a_thread("pairing-request", move || {
            if let Ok(stream) = Stream::new(streams, connection) {
                front.serve(Some(key), stream, None, || {});
            }
        });
    }
    connection.close(quic::REMOVED, b"");
    front.left(key, &connection);
}
