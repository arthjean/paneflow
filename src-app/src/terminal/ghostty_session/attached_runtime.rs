use super::*;

use std::sync::Weak;

use paneflow_api::methods::events::{SURFACE_EVENT, TERMINAL_EXITED};
use paneflow_api::methods::host::{ClientKeysParams, KeyInCall, MAX_KEYS_PER_CALL};
use paneflow_host::client::ServerClock;
use paneflow_host::data_stream::{
    self, CLOSE_STREAM_ENDED as CLOSE_STREAM_DONE, DataStream, InbandScanner, Piece, StreamRead,
};
use paneflow_wire::link::{Link, News, Watch};

use crate::terminal::host_link::HostStream;

const FOLLOW_READ_SLICE: Duration = Duration::from_millis(250);
const EXIT_SETTLE_BUDGET: Duration = Duration::from_secs(10);
const FOLLOW_RECONNECT_SLICE: Duration = Duration::from_millis(50);
const VERDICT_STOP_CHECK: Duration = Duration::from_millis(250);
const ACCESS_QUESTION_INTERVAL: Duration = Duration::from_secs(5);
const CONTROL_REQUEST_SLOTS: usize = 64;
const TYPED_KEY_SLOTS: usize = 512;
const KEPT_FREE_SLOTS: usize = 64;
const KEYS_CALL_BYTES: usize = 256 * 1024;
const STREAM_RESUME_DEADLINE: Duration = Duration::from_secs(10);
const ABANDONED_STREAM_DEADLINE: Duration = Duration::from_secs(5);
const ABANDONED_STREAM_RETRY: Duration = Duration::from_millis(50);

struct StreamDecoder {
    scanner: InbandScanner,
    behind: Option<data_stream::Token>,
    asked_for_at: Instant,
}

impl StreamDecoder {
    fn new(stream: &DataStream, behind: Option<data_stream::Token>, asked_for_at: Instant) -> Self {
        Self {
            scanner: InbandScanner::new(stream.nonce()),
            behind,
            asked_for_at,
        }
    }

    fn last_stream_heard(&self, own: data_stream::Token) -> data_stream::Token {
        self.behind.unwrap_or(own)
    }
}

struct LostStream {
    token: data_stream::Token,
    received: u64,
    decoder: StreamDecoder,
    resumable: bool,
}

#[derive(Default)]
struct RequestsSeen {
    before_restore: u64,
    counted_from: u64,
}

impl RequestsSeen {
    fn on_last_stream(&self, terminal: &ghostty::DisplayTerminal) -> u64 {
        self.before_restore + (terminal.requests_seen() - self.counted_from)
    }

    fn restore(&mut self, old: &ghostty::DisplayTerminal, new: &ghostty::DisplayTerminal) {
        *self = Self {
            before_restore: self.on_last_stream(old),
            counted_from: new.requests_seen(),
        };
    }

    fn start_stream(&mut self, terminal: &ghostty::DisplayTerminal) {
        *self = Self {
            before_restore: 0,
            counted_from: terminal.requests_seen(),
        };
    }
}

struct ReconnectBackoff {
    first: Duration,
    longest: Duration,
    delay: Duration,
}

impl ReconnectBackoff {
    fn new(timings: RuntimeTimings) -> Self {
        Self {
            first: timings.first_reconnect_delay,
            longest: timings.longest_reconnect_delay,
            delay: timings.first_reconnect_delay,
        }
    }

    fn reset(&mut self) {
        self.delay = self.first;
    }

    fn next_delay(&mut self) -> Duration {
        let delay = self.delay;
        self.delay = (self.delay * 2).min(self.longest);
        delay
    }

    fn wait(&mut self, link: &HostLinkShared) -> bool {
        let deadline = Instant::now() + self.next_delay();
        while Instant::now() < deadline {
            if link.stopped() {
                return false;
            }
            std::thread::sleep(FOLLOW_RECONNECT_SLICE.min(deadline - Instant::now()));
        }
        !link.stopped()
    }
}

struct QueuedKey {
    typed: Box<TypedKey>,
    queued: Instant,
    kept_from_the_program: bool,
}

impl QueuedKey {
    fn new(typed: Box<TypedKey>, queued: Instant) -> Self {
        Self {
            typed,
            queued,
            kept_from_the_program: false,
        }
    }

    fn pressed(&self) -> bool {
        pressed(&self.typed.params)
    }

    fn name(&self) -> &str {
        &self.typed.params.key.key
    }

    fn returns_unless_bound(&self) -> bool {
        matches!(self.typed.bottom_return, BottomReturn::UnlessBound(_))
    }

    fn is_typed_by_the_user_for_the_pane(&self) -> bool {
        let params = &self.typed.params;
        !params.shortcut_only || params.binding.is_some()
    }

    fn refused_by_its_binding(&mut self) {
        self.typed.goes_to_the_program_if_refused = false;
        let params = &mut self.typed.params;
        params.binding = None;
        params.shortcut_only = false;
        params.program_only = true;
    }

    fn goes_to_the_same_surface(&self, other: &Self) -> bool {
        let target = |key: &Self| {
            let params = &key.typed.params;
            (
                params.workspace_id,
                params.surface_id,
                params.window_id,
                params.option_as_meta,
                key.typed.typed_for,
            )
        };
        target(self) == target(other)
    }
}

struct KeyToSend {
    key: QueuedKey,
    with_its_press: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyInRun {
    PressedInTheProgram,
    PressedWhereTheServerDecides,
    Released,
}

enum ControlRequest {
    Key(Box<TypedKey>, Instant),
    Keys(VecDeque<QueuedKey>),
    Surface(EventParams, BottomReturn, Instant, Option<u64>),
    Input(Vec<u8>, InputOrigin, Instant, Option<u64>),
    BindRuntime(Option<&'static str>),
    Resize(ResizeCause),
    Appearance(paneflow_host::SessionAppearance),
    ClearHistory,
    Reset,
    Claim(Instant),
    Touch(Instant),
    WindowResize(Instant, QueuedWindowResize),
    Release,
}

struct QueuedWindowResize(Arc<AtomicBool>);

impl QueuedWindowResize {
    fn unless_one_waits(waiting: &Arc<AtomicBool>) -> Option<Self> {
        (!waiting.swap(true, Ordering::AcqRel)).then(|| Self(Arc::clone(waiting)))
    }
}

impl Drop for QueuedWindowResize {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeCause {
    Attach,
    Pane,
}

fn pressed(params: &ClientKeyParams) -> bool {
    !matches!(
        params.key.action,
        paneflow_api::client_key::KeyAction::Release
    )
}

fn pasted(params: &EventParams) -> bool {
    matches!(params.event, SurfaceEvent::Paste { .. })
}

impl ControlRequest {
    fn acts_on_the_pane(&self) -> bool {
        matches!(self, Self::Claim(_) | Self::Touch(_))
    }

    fn typed_by_the_user(&self) -> bool {
        match self {
            Self::Key(key, _) => pressed(&key.params),
            Self::Surface(params, ..) => pasted(params),
            Self::Input(_, origin, ..) => *origin == InputOrigin::Typed,
            _ => false,
        }
    }

    fn pastes(&self) -> bool {
        matches!(self, Self::Surface(params, ..) if pasted(params))
    }

    fn loss_notices(&self) -> &'static LossNotices {
        LossNotices::of(self.pastes())
    }

    fn queued_at(&self) -> Option<Instant> {
        match self {
            Self::Surface(_, _, queued, _)
            | Self::Input(_, _, queued, _)
            | Self::Claim(queued)
            | Self::Touch(queued) => Some(*queued),
            _ => None,
        }
    }

    fn deadline(&self, budget: Duration, answered: Option<Instant>) -> Option<Instant> {
        self.queued_at()
            .map(|queued| deadline_of(queued, budget, answered))
    }
}

fn deadline_of(queued: Instant, budget: Duration, answered: Option<Instant>) -> Instant {
    answered.map_or(queued, |at| at.max(queued)) + budget
}

#[derive(Clone, Default)]
struct Waiting {
    keys: Arc<AtomicUsize>,
    others: Arc<AtomicUsize>,
}

impl Waiting {
    fn slots(&self, request: &ControlRequest) -> Option<(&AtomicUsize, usize)> {
        match request {
            ControlRequest::Key(key, _) => {
                let always = !pressed(&key.params) || interrupts(&key.params.key);
                let room = if always { usize::MAX } else { TYPED_KEY_SLOTS };
                Some((&self.keys, room))
            }
            ControlRequest::Surface(..)
            | ControlRequest::Input(..)
            | ControlRequest::Claim(_)
            | ControlRequest::Touch(_) => Some((&self.others, CONTROL_REQUEST_SLOTS)),
            _ => None,
        }
    }

    fn left(&self, request: &ControlRequest) {
        if let Some((waiting, _)) = self.slots(request) {
            waiting.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

const SURFACE_OWNER_CHANGED: &str = "surface_owner_changed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    Open,
    Held,
    Refused(u64),
}

enum Move {
    Size(TerminalWindowSize),
    Take(TerminalWindowSize),
}

struct Seat {
    view: u64,
    wake: Weak<SyncSender<ControlRequest>>,
    laid_out: bool,
}

struct Desk {
    link: Link,
    changes: Watch,
    client_id: String,
    standing: Standing,
    sent: Option<TerminalWindowSize>,
    seats: Vec<Seat>,
}

static OWNERSHIP_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn note_ownership_scope_change() {
    OWNERSHIP_SCOPE.fetch_add(1, Ordering::AcqRel);
    super::announcements::ask_for_every_terminal();
}

fn ownership_scope() -> u64 {
    OWNERSHIP_SCOPE.load(Ordering::Acquire)
}

type DeskKey = (usize, String, paneflow_config::schema::HostInstanceToken);

static DESKS: std::sync::LazyLock<Mutex<std::collections::HashMap<DeskKey, Weak<Mutex<Desk>>>>> =
    std::sync::LazyLock::new(Mutex::default);
static NEXT_VIEW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(test)]
pub(crate) fn keep_owner_change_on_its_way(
    session: &paneflow_config::schema::SessionId,
    owner: &str,
    patience: Duration,
) {
    let deadline = Instant::now() + patience;
    loop {
        let desks: Vec<_> = DESKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|((_, shown, _), _)| shown == session.as_str())
            .filter_map(|(_, desk)| desk.upgrade())
            .collect();
        if desks.iter().any(|desk| {
            lock_desk(desk)
                .changes
                .take()
                .is_some_and(|change| change["owner"] == owner)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "no view of {session} heard that {owner} owns it"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn lock_desk(desk: &Mutex<Desk>) -> std::sync::MutexGuard<'_, Desk> {
    desk.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Desk {
    fn new(link: Link, session: &paneflow_config::schema::SessionId) -> Self {
        let changes = link.watch(
            SURFACE_OWNER_CHANGED,
            "session",
            serde_json::json!(session.as_str()),
        );
        Self {
            client_id: link.client_id(),
            link,
            changes,
            standing: Standing::Open,
            sent: None,
            seats: Vec::new(),
        }
    }

    fn join(
        link: Link,
        session: &paneflow_config::schema::SessionId,
        host: paneflow_config::schema::HostInstanceToken,
        view: u64,
        wake: Weak<SyncSender<ControlRequest>>,
    ) -> Arc<Mutex<Self>> {
        let key = (link.identity(), session.to_string(), host);
        let mut desks = DESKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        desks.retain(|_, desk| desk.strong_count() > 0);
        let desk = desks.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let desk = Arc::new(Mutex::new(Self::new(link, session)));
            desks.insert(key, Arc::downgrade(&desk));
            desk
        });
        drop(desks);
        let mut seated = lock_desk(&desk);
        if !seated.seats.iter().any(|seat| seat.view == view) {
            seated.seats.insert(
                0,
                Seat {
                    view,
                    wake,
                    laid_out: false,
                },
            );
        }
        drop(seated);
        desk
    }

    fn drives(&self, view: u64) -> bool {
        self.seats.last().is_some_and(|seat| seat.view == view)
    }

    fn laid_out(&self, view: u64) -> bool {
        self.seats
            .iter()
            .any(|seat| seat.view == view && seat.laid_out)
    }

    fn lay_out(&mut self, view: u64) {
        if let Some(seat) = self.seats.iter_mut().find(|seat| seat.view == view) {
            seat.laid_out = true;
        }
    }

    fn take_the_wheel(&mut self, view: u64) -> bool {
        let drove = self.drives(view);
        if let Some(at) = self.seats.iter().position(|seat| seat.view == view) {
            let seat = self.seats.remove(at);
            self.seats.push(seat);
        }
        drove
    }

    fn leave(&mut self, view: u64) {
        let drove = self.drives(view);
        self.seats.retain(|seat| seat.view != view);
        if !drove {
            return;
        }
        let Some(at) = self.seats.iter().rposition(|seat| seat.laid_out) else {
            return;
        };
        let seat = self.seats.remove(at);
        if let Some(next) = seat.wake.upgrade() {
            let _ = next.try_send(ControlRequest::Resize(ResizeCause::Pane));
        }
        self.seats.push(seat);
    }

    fn standing(&mut self) -> Standing {
        let client_id = self.link.client_id();
        if client_id != self.client_id {
            self.client_id = client_id;
            self.standing = Standing::Open;
            self.sent = None;
        }
        if let Some(change) = self.changes.take() {
            self.standing =
                if change["owner"] == self.client_id.as_str() && change["reason"] == "take" {
                    Standing::Held
                } else {
                    Standing::Open
                };
        }
        if matches!(self.standing, Standing::Refused(scope) if scope != ownership_scope()) {
            self.standing = Standing::Open;
        }
        self.standing
    }

    fn settle(&mut self, standing: Standing) {
        self.standing = standing;
        self.standing();
    }
}

const HOST_HISTORY_NOT_CLEARED: &str =
    "The session host could not clear its history; it can come back after a restart.";
const HOST_STATE_NOT_RESET: &str =
    "The session host could not reset its terminal; the old state can come back after a restart.";

pub(super) struct LossNotices {
    pub(super) not_sent: &'static str,
    unconfirmed: &'static str,
}

const TYPING_LOST: LossNotices = LossNotices {
    not_sent: "Some of what you typed did not reach the terminal. Until you pause for a second, only shortcuts and Ctrl+C work. Check the screen before you go on.",
    unconfirmed: "Some of what you typed may not have reached the terminal. Until you pause for a second, only shortcuts and Ctrl+C work. Check the screen before you go on.",
};

const PASTE_LOST: LossNotices = LossNotices {
    not_sent: "Your paste did not reach the terminal. Check the screen before you paste it again.",
    unconfirmed: "Your paste may not have reached the terminal. Check the screen before you paste it again.",
};

impl LossNotices {
    pub(super) fn of(pasted: bool) -> &'static Self {
        if pasted { &PASTE_LOST } else { &TYPING_LOST }
    }
}

const TYPING_IS_BACK: &str =
    "You can type again. Some of what you typed before may be missing: check the screen.";

const NOT_ATTACHED: &str = "the session is not attached; input discarded";
const BEHIND_A_LOSS: &str = "earlier input was lost; discarded until the typing pauses";

const LOSS_NOTICE_ON_SCREEN: Duration = Duration::from_millis(
    crate::app::constants::TOAST_ENTER_MS
        + crate::app::constants::NOTICE_HOLD_MS
        + crate::app::constants::TOAST_EXIT_MS,
);

pub(super) fn refuse_input(
    inner: &SessionInner,
    input_kind: &'static str,
    error: impl std::fmt::Display,
    notice: &'static str,
) {
    reject_input(inner, input_kind, error);
    let mut shown = lock_losses_shown(inner);
    shown.retain(|(_, at)| at.elapsed() < LOSS_NOTICE_ON_SCREEN);
    if shown.iter().all(|(on_screen, _)| *on_screen != notice) {
        shown.push((notice, Instant::now()));
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::HostNotice(notice.to_owned()));
    }
}

fn lock_losses_shown(
    inner: &SessionInner,
) -> std::sync::MutexGuard<'_, Vec<(&'static str, Instant)>> {
    inner
        .input_losses_shown
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn may_have_run(error: &HostClientError) -> bool {
    error.is_connection_loss() || error.code() == Some(paneflow_host::protocol::ERR_DEADLINE)
}

fn refuse_after_call(
    inner: &SessionInner,
    input_kind: &'static str,
    error: &HostClientError,
    by_the_user: bool,
    lost: &LossNotices,
) {
    let notice = if may_have_run(error) {
        lost.unconfirmed
    } else {
        lost.not_sent
    };
    let received = error.is_action_failure();
    let message = format!("{error}; input not resent");
    if by_the_user && !received && !error.is_session_gone() {
        refuse_input(inner, input_kind, message, notice);
    } else {
        reject_input(inner, input_kind, message);
    }
}

fn start_from_lost_inputs(inner: &SessionInner, count: u64) {
    let known = inner.host_losses_known.load(Ordering::Acquire);
    if known == NO_LOSS_COUNT_YET {
        inner.host_losses_known.store(count, Ordering::Release);
    } else {
        hear_of_lost_input(inner, count);
    }
}

fn hear_of_lost_input(inner: &SessionInner, number: u64) {
    let known = inner.host_losses_known.swap(number, Ordering::AcqRel);
    if known != NO_LOSS_COUNT_YET && number <= known {
        return;
    }
    lock_typing_gap(inner).open(Instant::now(), false);
    refuse_input(
        inner,
        "remote",
        "the remote terminal did not confirm earlier input",
        TYPING_LOST.unconfirmed,
    );
}

fn input_delivered(inner: &SessionInner) {
    if lock_typing_gap(inner).is_open() {
        return;
    }
    let mut typing_was_off = false;
    for (notice, at) in lock_losses_shown(inner).drain(..) {
        let on_screen = at.elapsed() < LOSS_NOTICE_ON_SCREEN;
        if on_screen && [TYPING_LOST.not_sent, TYPING_LOST.unconfirmed].contains(&notice) {
            typing_was_off = true;
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::HostNoticeOver(notice));
        }
    }
    if typing_was_off {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::HostNotice(TYPING_IS_BACK.to_owned()));
    }
}

struct ControlLink {
    tx: Arc<SyncSender<ControlRequest>>,
    window_resize_waits: Arc<AtomicBool>,
    waiting: Waiting,
}

impl ControlLink {
    fn spawn(
        attachment: &HostAttachment,
        link: Arc<HostLinkShared>,
        inner: Arc<SessionInner>,
        timings: &RuntimeTimings,
    ) -> std::io::Result<Self> {
        let (tx, rx) = sync_channel::<ControlRequest>(
            CONTROL_REQUEST_SLOTS + TYPED_KEY_SLOTS + KEPT_FREE_SLOTS,
        );
        let tx = Arc::new(tx);
        let mut control = HostControl::new(attachment, Arc::downgrade(&tx)).timed(timings);
        let waiting = Waiting::default();
        let still_waiting = waiting.clone();
        std::thread::Builder::new()
            .name("paneflow-ghostty-control".into())
            .spawn(move || {
                let (inner, link) = (&inner, &link);
                let mut behind_the_keys = None;
                loop {
                    if control.gone
                        && matches!(
                            control.attachment.route,
                            crate::terminal::host_link::HostRoute::Remote(_)
                        )
                    {
                        let _ = inner.events_tx.unbounded_send(GhosttyUiEvent::HostLink(
                            HostLinkState::Ended(HostLinkEnd::missing()),
                        ));
                        break;
                    }
                    let request = if let Some(request) = behind_the_keys.take() {
                        request
                    } else if control.stalled
                        || control.owes_the_size(link)
                        || !control.owed_releases.is_empty()
                    {
                        if control.stalled {
                            control.recover(link, inner);
                        }
                        control.send_the_owed_size(link, inner);
                        control.send_owed_releases(link, inner);
                        match rx.recv_timeout(control.retry) {
                            Ok(request) => request,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        let Ok(request) = rx.recv() else {
                            break;
                        };
                        request
                    };
                    if !link.attached.load(Ordering::Acquire) && link.ended().is_some() {
                        break;
                    }
                    still_waiting.left(&request);
                    let request = match request {
                        ControlRequest::Key(key, queued) => {
                            let mut keys = VecDeque::from([QueuedKey::new(key, queued)]);
                            while keys.len() < MAX_KEYS_PER_CALL
                                && let Ok(next) = rx.try_recv()
                            {
                                match next {
                                    ControlRequest::Key(key, queued) => {
                                        still_waiting.keys.fetch_sub(1, Ordering::AcqRel);
                                        keys.push_back(QueuedKey::new(key, queued));
                                    }
                                    other => {
                                        behind_the_keys = Some(other);
                                        break;
                                    }
                                }
                            }
                            ControlRequest::Keys(keys)
                        }
                        request => request,
                    };
                    if !control.serve(link, inner, request) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx,
            window_resize_waits: Arc::default(),
            waiting,
        })
    }

    fn send_input(&self, inner: &SessionInner, bytes: &[u8]) {
        self.send_input_from(inner, bytes, InputOrigin::Typed, None);
    }

    fn send_input_from(
        &self,
        inner: &SessionInner,
        bytes: &[u8],
        origin: InputOrigin,
        typed_for: Option<u64>,
    ) {
        if bytes.is_empty() {
            return;
        }
        self.enqueue_input(
            inner,
            ControlRequest::Input(bytes.to_vec(), origin, Instant::now(), typed_for),
        );
    }

    fn queue(&self, request: ControlRequest) -> Result<(), Box<TrySendError<ControlRequest>>> {
        let Some((waiting, room)) = self.waiting.slots(&request) else {
            return self.tx.try_send(request).map_err(Box::new);
        };
        if waiting.load(Ordering::Acquire) >= room {
            return Err(Box::new(TrySendError::Full(request)));
        }
        waiting.fetch_add(1, Ordering::AcqRel);
        self.tx.try_send(request).map_err(|refused| {
            waiting.fetch_sub(1, Ordering::AcqRel);
            Box::new(refused)
        })
    }

    fn send_queued_input(&self, inner: &SessionInner, message: RuntimeMessage) {
        let Some(bytes) = message.queued_input_bytes() else {
            return;
        };
        release_queued_input_bytes(inner, bytes);
        match message {
            RuntimeMessage::Input(bytes) => self.send_input(inner, &bytes),
            RuntimeMessage::InputFor(shown, bytes) => {
                self.send_input_from(inner, &bytes, InputOrigin::Typed, Some(shown));
            }
            RuntimeMessage::ProgramInput(bytes) => {
                self.send_input_from(inner, &bytes, InputOrigin::Program, None);
            }
            RuntimeMessage::KeyInput(key) => {
                self.enqueue_input(inner, ControlRequest::Key(key, Instant::now()));
            }
            RuntimeMessage::Surface(params, bottom_return, typed_for) => self.enqueue_input(
                inner,
                ControlRequest::Surface(*params, bottom_return, Instant::now(), typed_for),
            ),
            _ => {}
        }
        notify_command_capacity(inner);
    }

    fn enqueue_input(&self, inner: &SessionInner, request: ControlRequest) {
        let Err(refused) = self.queue(request) else {
            return;
        };
        match *refused {
            TrySendError::Full(request) => {
                let error = "the host control queue is full; input discarded before it was sent";
                if !request.typed_by_the_user() {
                    reject_input(inner, "host", error);
                    return;
                }
                {
                    let mut gap = lock_typing_gap(inner);
                    match &request {
                        ControlRequest::Key(key, _) => {
                            gap.open(key.typed_at, false);
                            gap.keep_out(&key.params.key);
                        }
                        other => gap.open(
                            other.queued_at().unwrap_or_else(Instant::now),
                            other.pastes(),
                        ),
                    }
                }
                refuse_input(inner, "host", error, request.loss_notices().not_sent);
            }
            TrySendError::Disconnected(_) => reject_input(
                inner,
                "host",
                "the host control link is closed; input discarded",
            ),
        }
    }

    fn bind_runtime(&self, runtime_id: Option<&'static str>) {
        let _ = self.tx.try_send(ControlRequest::BindRuntime(runtime_id));
    }

    fn resize(&self, cause: ResizeCause) -> Result<(), String> {
        self.tx
            .try_send(ControlRequest::Resize(cause))
            .map_err(|_| "the host control queue did not accept the resize".to_string())
    }

    fn forward(&self, inner: &SessionInner, request: ControlRequest, refusal: &str) {
        if self.tx.try_send(request).is_err() {
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::HostNotice(refusal.to_owned()));
        }
    }

    fn set_appearance(&self, appearance: paneflow_host::SessionAppearance) {
        if self
            .tx
            .try_send(ControlRequest::Appearance(appearance))
            .is_err()
        {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "the host control queue did not accept the theme update"
            );
        }
    }

    fn claim(&self, act: ClaimAct) {
        let _ = self.queue(match act {
            ClaimAct::Discrete => ControlRequest::Claim(Instant::now()),
            ClaimAct::Repeated => ControlRequest::Touch(Instant::now()),
            ClaimAct::WindowResize => {
                let Some(queued) = QueuedWindowResize::unless_one_waits(&self.window_resize_waits)
                else {
                    return;
                };
                ControlRequest::WindowResize(Instant::now(), queued)
            }
        });
    }

    fn release(&self) {
        let _ = self.tx.try_send(ControlRequest::Release);
    }
}
const CONTROL_SEND_RETRY: Duration = Duration::from_millis(5);

#[derive(Default)]
struct HostLinkShared {
    stop: AtomicBool,
    attached: AtomicBool,
    resize_after_reconnect: AtomicBool,
    ended: Mutex<Option<HostLinkEnd>>,
}

impl HostLinkShared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn ended(&self) -> Option<HostLinkEnd> {
        self.ended
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

pub(super) fn restore_terminal_from_checkpoint(
    snapshot: &[u8],
    size: TerminalWindowSize,
    option_as_alt: bool,
) -> Result<ghostty::DisplayTerminal, String> {
    let mut decoder = ghostty::SnapshotDecoder::from_bytes(snapshot)
        .map_err(|error| format!("checkpoint could not be opened: {error}"))?;
    decoder
        .set_max_continuation_bytes(paneflow_host::runtime::CONTINUATION_MAX_BYTES)
        .map_err(|error| format!("continuation budget could not be applied: {error}"))?;
    decoder
        .set_retain_continuation(true)
        .map_err(|error| format!("continuation retention could not be applied: {error}"))?;
    decoder
        .set_compress_history(true)
        .map_err(|error| format!("history compression could not be applied: {error}"))?;
    decoder.set_scrollback_max_bytes(MAX_SCROLLBACK_BYTES);
    decoder
        .set_image_limits(ghostty::ImageLimits::SHARED)
        .map_err(|error| format!("image limits could not be applied: {error}"))?;
    decoder
        .decode(ghostty::SnapshotRestore {
            cell_width: u32::from(size.cell_width.max(1)),
            cell_height: u32::from(size.cell_height.max(1)),
            max_scrollback: None,
            appearance: current_ghostty_appearance(),
        })
        .map_err(|error| format!("checkpoint could not be decoded: {error}"))?;
    let mut terminal = decoder
        .into_terminal()
        .ok_or_else(|| "checkpoint decoder produced no terminal".to_string())?;
    configure_embedder_options(&mut terminal, option_as_alt);
    follow_pty_scrollback_policy(&mut terminal);
    if terminal.synchronized_output().unwrap_or(false) {
        terminal
            .release_render_hold()
            .map_err(|error| format!("synchronized output could not be reset: {error}"))?;
    }
    Ok(terminal)
}

fn record_host_size(inner: &SessionInner, terminal: &mut ghostty::DisplayTerminal) {
    let Ok(content) = terminal.snapshot() else {
        return;
    };
    let mut resize = inner
        .resize
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let requested = resize.requested;
    resize.applied = Some(TerminalWindowSize::new(
        content.cols,
        content.rows,
        requested.cell_width,
        requested.cell_height,
    ));
    resize.submitted = None;
    let needs_resize = resize.applied != Some(requested);
    drop(resize);
    if needs_resize {
        inner.command_backpressure.store(true, Ordering::Release);
        notify_command_capacity(inner);
    }
}

struct HostControl {
    view: u64,
    wake: Weak<SyncSender<ControlRequest>>,
    desk: Option<Arc<Mutex<Desk>>>,
    attachment: HostAttachment,
    client: Option<HostClient>,
    last_failure: Option<Instant>,
    retry: Duration,
    budget: Duration,
    until: Option<Instant>,
    answered: Option<Instant>,
    seen_connection: u64,
    known_link: Option<Link>,
    failed_connection: u64,
    stalled: bool,
    gone: bool,
    appearance_unsupported: bool,
    keys_down: KeysDown,
    returned_after: Option<UserScroll>,
    laid_out: bool,
    size_owed: bool,
    colors_owed: bool,
    one_key_per_call_on: Option<u64>,
    server_clock: Option<ServerClock>,
    owed_releases: VecDeque<QueuedKey>,
}

#[derive(Default)]
struct KeysDown(std::collections::HashMap<String, KeySeenBy>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeySeenBy {
    Window,
    Program,
}

impl KeysDown {
    fn answered(&mut self, key: &paneflow_api::client_key::ClientKey, seen_by: KeySeenBy) {
        use paneflow_api::client_key::KeyAction;
        match key.action {
            KeyAction::Press | KeyAction::Repeat => {
                let known = self.0.entry(key.key.clone()).or_insert(seen_by);
                if seen_by == KeySeenBy::Program {
                    *known = seen_by;
                }
            }
            KeyAction::Release => {}
        }
    }

    fn seen_by(&self, key: &str) -> Option<KeySeenBy> {
        self.0.get(key).copied()
    }

    fn released(&mut self, key: &str) {
        self.0.remove(key);
    }
}

fn server_workspace(inner: &SessionInner) -> Option<WorkspaceId> {
    *inner
        .server_workspace
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn follows_the_move(
    inner: &SessionInner,
    asked: Option<WorkspaceId>,
    error: &HostClientError,
) -> bool {
    let Some(now) = error
        .unwritten_since_the_surface_moved_to()
        .map(WorkspaceId)
    else {
        return false;
    };
    if asked == Some(now) {
        return false;
    }
    let mut shown = inner
        .server_workspace
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *shown == asked {
        *shown = Some(now);
    }
    true
}

fn one_call(
    run: &[KeyToSend],
    attachment: paneflow_api::methods::host::SurfaceAttachment,
) -> ClientKeysParams {
    let target = &run[0].key.typed.params;
    ClientKeysParams {
        window_id: target.window_id,
        workspace_id: target.workspace_id,
        surface_id: target.surface_id.unwrap_or_default(),
        attachment: Some(attachment),
        option_as_meta: target.option_as_meta,
        run_by: None,
        keys: run
            .iter()
            .map(|sent| KeyInCall {
                key: sent.key.typed.params.key.clone(),
                shortcut_only: sent.key.typed.params.shortcut_only,
                with_its_press: sent.with_its_press,
                prefix: sent.key.typed.params.prefix.clone(),
                binding: sent.key.typed.params.binding.clone(),
                program_only: sent.key.typed.params.program_only,
            })
            .collect(),
    }
}

impl HostControl {
    fn new(attachment: &HostAttachment, wake: Weak<SyncSender<ControlRequest>>) -> Self {
        Self {
            view: NEXT_VIEW.fetch_add(1, Ordering::Relaxed),
            wake,
            desk: None,
            attachment: attachment.clone(),
            client: None,
            last_failure: None,
            retry: RuntimeTimings::default().control_retry,
            budget: RuntimeTimings::default().control_budget,
            until: None,
            answered: None,
            seen_connection: 0,
            known_link: None,
            failed_connection: 0,
            stalled: false,
            gone: false,
            appearance_unsupported: false,
            keys_down: KeysDown::default(),
            returned_after: None,
            laid_out: false,
            size_owed: false,
            colors_owed: true,
            one_key_per_call_on: None,
            server_clock: None,
            owed_releases: VecDeque::new(),
        }
    }

    fn timed(mut self, timings: &RuntimeTimings) -> Self {
        self.retry = timings.control_retry;
        self.budget = timings.control_budget;
        self
    }

    fn follow_the_successor_of_a_cut_link(&mut self) {
        if let Some(next) = self.known_link.as_ref().and_then(Link::successor) {
            self.known_link = Some(next);
            self.client = None;
            self.last_failure = None;
        }
    }

    fn client(&mut self, link: &HostLinkShared) -> Option<&mut HostClient> {
        self.follow_the_successor_of_a_cut_link();
        if self.gone || !link.attached.load(Ordering::Acquire) {
            return None;
        }
        if self.client.is_none() {
            if let Some(link) = &self.known_link {
                self.seen_connection = link.connections();
            }
            if self.backing_off() {
                return None;
            }
            let left = match self.until {
                Some(until) => match until.checked_duration_since(Instant::now()) {
                    Some(left) if !left.is_zero() => Some(left),
                    _ => return None,
                },
                None => None,
            };
            let hello = &self.attachment.hello;
            let session = &self.attachment.session;
            let route = self.attachment.route.link();
            if let Ok(link) = &route {
                self.seen_connection = link.connections();
                self.known_link = Some(link.clone());
            }
            let connected = route.and_then(|link| {
                match left {
                    Some(left) => HostClient::over_control_within(link.clone(), hello, left),
                    None => HostClient::over_control(link.clone(), hello),
                }
                .map(|client| (client, link))
            });
            match connected {
                Ok((client, link)) => {
                    let host = self.attachment.host_instance.clone();
                    let desk = Desk::join(link, session, host, self.view, self.wake.clone());
                    if self.laid_out {
                        lock_desk(&desk).lay_out(self.view);
                    }
                    if let Some(left) = self.desk.replace(Arc::clone(&desk))
                        && !Arc::ptr_eq(&left, &desk)
                    {
                        lock_desk(&left).leave(self.view);
                    }
                    self.client = Some(client);
                }
                Err(error) => {
                    log::debug!(
                        target: "paneflow::terminal::ghostty",
                        "host control connection failed: {error}"
                    );
                    self.failed();
                    return None;
                }
            }
        }
        let until = self.until;
        let client = self.client.as_mut()?;
        client.limit_calls_until(until);
        Some(client)
    }

    fn backing_off(&self) -> bool {
        self.failed_connection == self.seen_connection
            && self
                .last_failure
                .is_some_and(|failed| failed.elapsed() < self.retry)
    }

    fn failed(&mut self) {
        self.last_failure = Some(Instant::now());
        self.failed_connection = self.seen_connection;
    }

    fn lane(&mut self, inner: &SessionInner, link: &HostLinkShared) -> Option<&mut HostClient> {
        let until = *self
            .until
            .get_or_insert_with(|| Instant::now() + self.budget);
        loop {
            if self.gone || !link.attached.load(Ordering::Acquire) {
                return None;
            }
            if self.stalled || (self.client.is_none() && self.attachment.route.is_cut()) {
                return None;
            }
            if Instant::now() >= until {
                self.stall(inner);
                return None;
            }
            if self.client(link).is_some() {
                break;
            }
            let next = self
                .last_failure
                .filter(|_| self.backing_off())
                .map_or(Instant::now() + CONTROL_SEND_RETRY, |failed| {
                    failed + self.retry
                })
                .min(until);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        self.client.as_mut()
    }

    fn stall(&mut self, inner: &SessionInner) {
        if !std::mem::replace(&mut self.stalled, true) {
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::ControlLane(false));
        }
    }

    fn recover(&mut self, link: &HostLinkShared, inner: &SessionInner) {
        if self.gone || link.stopped() || !link.attached.load(Ordering::Acquire) {
            return;
        }
        let asked = self.until.replace(Instant::now() + self.budget);
        let ready = self.client(link).is_some();
        self.until = asked;
        if ready && std::mem::take(&mut self.stalled) {
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::ControlLane(true));
        }
    }

    fn remote_missing(&self, error: &HostClientError) -> bool {
        matches!(
            self.attachment.route,
            crate::terminal::host_link::HostRoute::Remote(_)
        ) && !error.is_action_failure()
            && (error.is_session_gone()
                || error.code() == Some(paneflow_host::worker_lane::ERR_NOT_FOUND))
    }

    fn note_input_failure(&mut self, error: &HostClientError) {
        if error.is_connection_loss() || self.remote_missing(error) {
            self.note_failure(error);
        }
    }

    fn note_failure(&mut self, error: &HostClientError) {
        if error.is_session_gone() || self.remote_missing(error) {
            self.gone = true;
        }
        self.client = None;
        self.failed();
    }

    fn release(&mut self) {
        self.gone = true;
        self.client = None;
    }

    fn surface_attachment(
        &self,
        typed_for: Option<u64>,
    ) -> paneflow_api::methods::host::SurfaceAttachment {
        paneflow_api::methods::host::SurfaceAttachment {
            session: self.attachment.session.to_string(),
            generation: self.attachment.generation.get(),
            remote_generation: typed_for,
        }
    }

    fn return_to_bottom(&mut self, inner: &SessionInner, typed_after: UserScroll) {
        self.returned_after = Some(typed_after);
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::ReturnToBottom(typed_after));
    }

    fn write_an_end_typed_on_the_way_to_the_bottom(&self, key: &mut TypedKey) {
        if let BottomReturn::UnlessBound(typed_after) = key.bottom_return
            && self.returned_after == Some(typed_after)
        {
            key.bottom_return = BottomReturn::WhenWritten(typed_after);
            key.params.shortcut_only = false;
        }
    }

    fn server_is_out_of_reach(&self) -> bool {
        self.known_link
            .as_ref()
            .is_some_and(|link| !link.is_connected())
            || (self.client.is_none() && self.backing_off())
    }

    fn stands_behind_a_loss(&self, inner: &SessionInner, request: &ControlRequest) -> bool {
        let Some(queued) = request.queued_at().filter(|_| request.typed_by_the_user()) else {
            return false;
        };
        let mut gap = lock_typing_gap(inner);
        if request.pastes() {
            gap.refuses_paste(queued)
        } else {
            gap.refuses_text(queued)
        }
    }

    fn send_the_size_after_a_reattach(&mut self, link: &HostLinkShared, inner: &SessionInner) {
        if link.resize_after_reconnect.swap(false, Ordering::AcqRel) {
            self.until = None;
            self.colors_owed = true;
            self.resize(link, inner, ResizeCause::Attach);
        }
    }

    fn owes_the_size(&self, link: &HostLinkShared) -> bool {
        self.size_owed && !self.gone && link.attached.load(Ordering::Acquire)
    }

    fn send_the_owed_size(&mut self, link: &HostLinkShared, inner: &SessionInner) {
        self.follow_the_successor_of_a_cut_link();
        if self.owes_the_size(link) && !self.server_is_out_of_reach() {
            let asked = self.until.replace(Instant::now() + self.budget);
            self.resize(link, inner, ResizeCause::Pane);
            self.until = asked;
        }
    }

    fn serve_keys(
        &mut self,
        link: &HostLinkShared,
        inner: &SessionInner,
        mut keys: VecDeque<QueuedKey>,
    ) {
        while !keys.is_empty() {
            self.send_the_size_after_a_reattach(link, inner);
            let run = self.next_run(link, inner, &mut keys);
            let Some(first) = run.first() else {
                continue;
            };
            self.until = Some(deadline_of(first.key.queued, self.budget, self.answered));
            if run
                .iter()
                .any(|sent| sent.key.pressed() && sent.key.is_typed_by_the_user_for_the_pane())
            {
                self.claim(link, inner, false);
            }
            let answers_from_here =
                first.key.returns_unless_bound() && self.server_is_out_of_reach();
            if !self.owed_releases.is_empty()
                && !answers_from_here
                && self.lane(inner, link).is_some()
            {
                self.send_owed_releases(link, inner);
            }
            self.send_run(link, inner, run, &mut keys);
            if self.client.is_some() {
                self.answered = Some(Instant::now());
            }
        }
    }

    fn owe_release(&mut self, key: QueuedKey) {
        self.owed_releases.retain(|owed| owed.name() != key.name());
        self.owed_releases.push_back(key);
    }

    fn send_owed_releases(&mut self, link: &HostLinkShared, inner: &SessionInner) {
        if self.gone || link.ended().is_some() {
            self.owed_releases.clear();
        }
        if self.owed_releases.is_empty() || self.stalled {
            return;
        }
        let asked = self.until.replace(Instant::now() + self.budget);
        if self.client(link).is_some() {
            let mut releases = std::mem::take(&mut self.owed_releases);
            while self.owed_releases.is_empty()
                && let Some(first) = releases.pop_front()
            {
                let mut run = vec![first];
                while run.len() < self.keys_per_call()
                    && let Some(next) =
                        releases.pop_front_if(|next| run[0].goes_to_the_same_surface(next))
                {
                    run.push(next);
                }
                let run = run
                    .into_iter()
                    .map(|key| KeyToSend {
                        key,
                        with_its_press: false,
                    })
                    .collect();
                self.send_run(link, inner, run, &mut releases);
            }
            self.owed_releases.append(&mut releases);
        }
        self.until = asked;
    }

    fn keys_per_call(&self) -> usize {
        let connection = self.known_link.as_ref().map(Link::connections);
        if connection.is_some() && connection == self.one_key_per_call_on {
            1
        } else {
            MAX_KEYS_PER_CALL
        }
    }

    fn next_run(
        &mut self,
        link: &HostLinkShared,
        inner: &SessionInner,
        keys: &mut VecDeque<QueuedKey>,
    ) -> Vec<KeyToSend> {
        let most = self.keys_per_call();
        let mut run: Vec<KeyToSend> = Vec::new();
        let mut in_run = std::collections::HashMap::new();
        let mut bytes = 0;
        while run.len() < most
            && let Some(mut key) = keys.pop_front()
        {
            self.write_an_end_typed_on_the_way_to_the_bottom(&mut key.typed);
            let size = key_input_bytes(&key.typed.params);
            if let Some(first) = run.first()
                && (key.returns_unless_bound()
                    || first.key.returns_unless_bound()
                    || !first.key.goes_to_the_same_surface(&key)
                    || bytes + size > KEYS_CALL_BYTES)
            {
                keys.push_front(key);
                break;
            }
            let name = key.name().to_owned();
            if !key.pressed() {
                let with_its_press = match in_run.insert(name, KeyInRun::Released) {
                    Some(KeyInRun::PressedWhereTheServerDecides) => true,
                    Some(_) => false,
                    None => match self.keys_down.seen_by(key.name()) {
                        Some(KeySeenBy::Program) => false,
                        Some(KeySeenBy::Window) => {
                            self.keys_down.released(key.name());
                            continue;
                        }
                        None if lock_typing_gap(inner).kept_out(&key.typed.params.key) => continue,
                        None => false,
                    },
                };
                bytes += size;
                run.push(KeyToSend {
                    key,
                    with_its_press,
                });
                continue;
            }
            let mut ends_the_run =
                key.returns_unless_bound() || key.typed.goes_to_the_program_if_refused;
            if !key.typed.params.shortcut_only {
                let mut gap = lock_typing_gap(inner);
                let passage = gap.passage_of_key(&key.typed.params.key, key.typed.typed_at);
                ends_the_run |= gap.is_open() && interrupts(&key.typed.params.key);
                drop(gap);
                match passage {
                    Passage::Free => {}
                    Passage::ShortcutOnly => {
                        key.kept_from_the_program = true;
                        key.typed.params.shortcut_only = true;
                        key.typed.bottom_return = BottomReturn::NotNeeded;
                    }
                    Passage::Refused => {
                        self.keys_down
                            .answered(&key.typed.params.key, KeySeenBy::Window);
                        self.refuse_unsent(inner, link, "key", BEHIND_A_LOSS, true, &TYPING_LOST);
                        continue;
                    }
                }
            }
            let earlier = in_run.get(&name).copied();
            let in_the_program = match earlier {
                Some(KeyInRun::PressedInTheProgram) => true,
                Some(_) => false,
                None => self.keys_down.seen_by(&name) == Some(KeySeenBy::Program),
            };
            in_run.insert(
                name,
                if in_the_program {
                    KeyInRun::PressedInTheProgram
                } else {
                    KeyInRun::PressedWhereTheServerDecides
                },
            );
            bytes += size;
            run.push(KeyToSend {
                key,
                with_its_press: false,
            });
            if ends_the_run {
                break;
            }
        }
        run
    }

    fn send_run(
        &mut self,
        link: &HostLinkShared,
        inner: &SessionInner,
        mut run: Vec<KeyToSend>,
        keys: &mut VecDeque<QueuedKey>,
    ) {
        if let BottomReturn::UnlessBound(typed_after) = run[0].key.typed.bottom_return
            && (self.server_is_out_of_reach() || self.lane(inner, link).is_none())
        {
            self.keys_down
                .answered(&run[0].key.typed.params.key, KeySeenBy::Window);
            self.return_to_bottom(inner, typed_after);
            return;
        }
        let attachment = self.surface_attachment(run[0].key.typed.typed_for);
        let one_key_per_call = self.keys_per_call() == 1;
        let mut clock = self.server_clock;
        let Some(client) = self.lane(inner, link) else {
            self.run_lost(inner, link, run, None);
            return;
        };
        let asked = server_workspace(inner);
        if let Some(workspace) = asked {
            for sent in &mut run {
                sent.key.typed.params.workspace_id = workspace.0;
            }
        }
        let answers = if one_key_per_call && let [only] = run.as_mut_slice() {
            only.key.typed.params.attachment = Some(attachment);
            match client.call("client.key", serde_json::json!(only.key.typed.params)) {
                Err(error) if may_have_run(&error) => Err(error),
                answer => Ok(Some(vec![answer])),
            }
        } else {
            client.type_keys(&mut one_call(&run, attachment), &mut clock)
        };
        self.server_clock = clock;
        match answers {
            Ok(Some(answers)) if answers.is_empty() => self.run_lost(inner, link, run, None),
            Ok(Some(mut answers)) => {
                if matches!(answers.last(), Some(Err(error)) if follows_the_move(inner, asked, error))
                {
                    answers.pop();
                }
                let left = run.split_off(answers.len());
                for sent in left.into_iter().rev() {
                    keys.push_front(sent.key);
                }
                let mut owner = None;
                for (mut sent, answer) in run.into_iter().zip(answers) {
                    let refused = sent.key.typed.goes_to_the_program_if_refused
                        && answer.as_ref().is_ok_and(|reply| reply["bound"] != true);
                    if refused {
                        sent.key.refused_by_its_binding();
                        keys.push_front(sent.key);
                        continue;
                    }
                    owner = self.key_answered(inner, link, sent.key, answer).or(owner);
                }
                if let Some(owner) = owner {
                    self.owned_elsewhere(link, inner, &owner);
                }
            }
            Ok(None) => {
                self.one_key_per_call_on = self.known_link.as_ref().map(Link::connections);
                for sent in run.into_iter().rev() {
                    keys.push_front(sent.key);
                }
            }
            Err(error) => self.run_lost(inner, link, run, Some(&error)),
        }
    }

    fn key_answered(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        key: QueuedKey,
        answer: Result<serde_json::Value, HostClientError>,
    ) -> Option<String> {
        let pressed = key.pressed();
        let typed_unless_bound = key.returns_unless_bound();
        let TypedKey {
            params,
            bottom_return,
            selection_generation,
            typed_at,
            ..
        } = *key.typed;
        let (bound, written) = match &answer {
            Ok(reply) => (reply["bound"] == true, reply["written"] == true),
            Err(error) => (error.is_action_failure(), false),
        };
        if pressed {
            self.keys_down.answered(
                &params.key,
                if bound || params.shortcut_only {
                    KeySeenBy::Window
                } else {
                    KeySeenBy::Program
                },
            );
        } else {
            self.keys_down.released(&params.key.key);
        }
        match bottom_return {
            BottomReturn::WhenWritten(typed_after) if written => {
                self.return_to_bottom(inner, typed_after);
            }
            BottomReturn::UnlessBound(typed_after) if !bound => {
                self.return_to_bottom(inner, typed_after);
            }
            _ => {}
        }
        match answer {
            Ok(_) if key.kept_from_the_program => {
                if !bound {
                    self.refuse_unsent(inner, link, "key", BEHIND_A_LOSS, true, &TYPING_LOST);
                }
                None
            }
            Ok(mut reply) => {
                if !pressed {
                    return None;
                }
                if written {
                    drop_selection_typed_over(inner, selection_generation);
                    if interrupts(&params.key) {
                        lock_typing_gap(inner).line_dropped(typed_at);
                    }
                }
                input_delivered(inner);
                match reply["owner"].take() {
                    serde_json::Value::String(owner) => Some(owner),
                    _ => None,
                }
            }
            Err(error) => {
                self.note_input_failure(&error);
                let typed = pressed && !typed_unless_bound;
                if typed && !error.is_action_failure() {
                    lock_typing_gap(inner).open(typed_at, false);
                }
                refuse_after_call(inner, "key", &error, typed, &TYPING_LOST);
                None
            }
        }
    }

    fn run_lost(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        run: Vec<KeyToSend>,
        error: Option<&HostClientError>,
    ) {
        if let Some(error) = error {
            self.note_input_failure(error);
        }
        let ran = error.is_some_and(may_have_run);
        for KeyToSend { key, .. } in run {
            if !key.pressed() {
                let seen_by = self.keys_down.seen_by(key.name());
                self.keys_down.released(key.name());
                if seen_by != Some(KeySeenBy::Window) {
                    self.owe_release(key);
                }
                continue;
            }
            let params = &key.typed.params;
            let seen_by = if ran && !params.shortcut_only {
                KeySeenBy::Program
            } else {
                KeySeenBy::Window
            };
            self.keys_down.answered(&params.key, seen_by);
            let typed = if let BottomReturn::UnlessBound(typed_after) = key.typed.bottom_return {
                self.return_to_bottom(inner, typed_after);
                false
            } else {
                lock_typing_gap(inner).open(key.typed.typed_at, false);
                true
            };
            match error {
                Some(error) => refuse_after_call(inner, "key", error, typed, &TYPING_LOST),
                None => self.refuse_unsent(inner, link, "key", NOT_ATTACHED, typed, &TYPING_LOST),
            }
        }
    }

    fn send_surface_event(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        mut params: EventParams,
        bottom_return: BottomReturn,
        queued: Instant,
        typed_for: Option<u64>,
    ) {
        params.attachment = Some(self.surface_attachment(typed_for));
        let pasted = pasted(&params);
        let answer = loop {
            let Some(client) = self.lane(inner, link) else {
                self.lose_unsent(inner, link, "surface", queued, pasted, &PASTE_LOST);
                return;
            };
            let asked = server_workspace(inner);
            if let Some(workspace) = asked {
                params.workspace_id = workspace.0;
            }
            params.event = params.event.for_revision(client.revision());
            match client.call("surface.event", serde_json::json!(params)) {
                Err(error) if follows_the_move(inner, asked, &error) => {}
                answer => break answer,
            }
        };
        match answer {
            Ok(reply)
                if reply["sent"] == false
                    && matches!(
                        params.event,
                        SurfaceEvent::Paste {
                            require_bracketed: true,
                            ..
                        }
                    ) =>
            {
                lock_typing_gap(inner).open(queued, true);
                let _ = inner.events_tx.unbounded_send(GhosttyUiEvent::HostNotice(
                    "The program turned off bracketed paste. Paste again to confirm the lines."
                        .to_owned(),
                ));
            }
            Ok(_) => {
                if pasted {
                    input_delivered(inner);
                }
                if let BottomReturn::WhenWritten(typed_after) = bottom_return {
                    self.return_to_bottom(inner, typed_after);
                }
            }
            Err(error) => {
                self.note_input_failure(&error);
                if pasted {
                    lock_typing_gap(inner).open(queued, true);
                }
                refuse_after_call(inner, "surface", &error, pasted, &PASTE_LOST);
            }
        }
    }

    fn send_input(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        bytes: &[u8],
        origin: InputOrigin,
        queued: Instant,
        typed_for: Option<u64>,
    ) {
        if bytes.is_empty() {
            return;
        }
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let typed = origin == InputOrigin::Typed;
        let Some(client) = self.lane(inner, link) else {
            self.lose_unsent(inner, link, "host", queued, typed, &TYPING_LOST);
            return;
        };
        match client.input_aimed(&session, generation, bytes, origin, typed_for) {
            Ok(_) if typed => input_delivered(inner),
            Ok(_) => {}
            Err(error) => {
                if typed {
                    lock_typing_gap(inner).open(queued, false);
                }
                refuse_after_call(inner, "host", &error, typed, &TYPING_LOST);
                if !error.names_a_replaced_program() {
                    self.note_failure(&error);
                }
            }
        }
    }

    fn lose_unsent(
        &self,
        inner: &SessionInner,
        link: &HostLinkShared,
        input_kind: &'static str,
        typed_at: Instant,
        by_the_user: bool,
        lost: &LossNotices,
    ) {
        if by_the_user {
            lock_typing_gap(inner).open(typed_at, std::ptr::eq(lost, &PASTE_LOST));
        }
        self.refuse_unsent(inner, link, input_kind, NOT_ATTACHED, by_the_user, lost);
    }

    fn refuse_unsent(
        &self,
        inner: &SessionInner,
        link: &HostLinkShared,
        input_kind: &'static str,
        error: &str,
        by_the_user: bool,
        lost: &LossNotices,
    ) {
        if by_the_user && !self.gone && !link.stopped() && link.ended().is_none() {
            refuse_input(inner, input_kind, error, lost.not_sent);
        } else {
            reject_input(inner, input_kind, error);
        }
    }

    fn bind_runtime(&mut self, link: &HostLinkShared, runtime_id: Option<&'static str>) {
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let Some(client) = self.client(link) else {
            return;
        };
        if let Err(error) = client.bind_runtime(&session, generation, runtime_id) {
            log::debug!(
                target: "paneflow::terminal::ghostty",
                "the launch binding was refused: {error}"
            );
            self.note_failure(&error);
        }
    }

    fn apply_terminal_command(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        command: fn(
            &mut HostClient,
            &paneflow_config::schema::SessionId,
            paneflow_config::schema::SessionGeneration,
        ) -> Result<(), HostClientError>,
        refusal: &str,
    ) {
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let Some(client) = self.client(link) else {
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::HostNotice(refusal.to_owned()));
            return;
        };
        if let Err(error) = command(client, &session, generation) {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "the host refused a terminal command: {error}"
            );
            if !host_lacks_the_method(&error) {
                self.note_failure(&error);
            }
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::HostNotice(refusal.to_owned()));
        }
    }

    fn set_appearance(
        &mut self,
        link: &HostLinkShared,
        appearance: &paneflow_host::SessionAppearance,
    ) {
        if self.appearance_unsupported {
            return;
        }
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        self.colors_owed = true;
        let Some(client) = self.client(link) else {
            return;
        };
        match client.set_appearance(&session, generation, appearance) {
            Ok(()) => self.colors_owed = false,
            Err(error) if host_lacks_the_method(&error) => {
                self.appearance_unsupported = true;
                log::info!(
                    target: "paneflow::terminal::ghostty",
                    "the host does not support appearance updates; theme reports for session {session} keep the host defaults"
                );
            }
            Err(error) => {
                log::debug!(
                    target: "paneflow::terminal::ghostty",
                    "the host refused the theme update: {error}"
                );
                if !error.is_final_refusal() {
                    self.note_failure(&error);
                }
            }
        }
    }

    fn serve(
        &mut self,
        link: &HostLinkShared,
        inner: &SessionInner,
        request: ControlRequest,
    ) -> bool {
        self.follow_the_successor_of_a_cut_link();
        let request = match request {
            ControlRequest::WindowResize(at, queued) => {
                drop(queued);
                ControlRequest::Claim(at)
            }
            ControlRequest::Key(key, queued) => {
                self.serve_keys(link, inner, VecDeque::from([QueuedKey::new(key, queued)]));
                return true;
            }
            ControlRequest::Keys(keys) => {
                self.serve_keys(link, inner, keys);
                return true;
            }
            request => request,
        };
        let reattached = if matches!(request, ControlRequest::Resize(_)) {
            link.resize_after_reconnect.swap(false, Ordering::AcqRel)
        } else {
            self.send_the_size_after_a_reattach(link, inner);
            false
        };
        if matches!(request, ControlRequest::Resize(ResizeCause::Pane)) {
            self.laid_out = true;
            if let Some(desk) = &self.desk {
                lock_desk(desk).lay_out(self.view);
            }
        }
        if self.stands_behind_a_loss(inner, &request) {
            self.refuse_unsent(
                inner,
                link,
                "host",
                BEHIND_A_LOSS,
                true,
                request.loss_notices(),
            );
            return true;
        }
        self.until = request.deadline(self.budget, self.answered);
        if request.acts_on_the_pane() {
            self.claim(link, inner, matches!(request, ControlRequest::Claim(_)));
        }
        match request {
            ControlRequest::Input(bytes, origin, queued, typed_for) => {
                self.send_input(inner, link, &bytes, origin, queued, typed_for);
            }
            ControlRequest::Key(..) | ControlRequest::Keys(_) => {}
            ControlRequest::Surface(params, bottom_return, queued, typed_for) => {
                self.send_surface_event(inner, link, params, bottom_return, queued, typed_for);
            }
            ControlRequest::BindRuntime(runtime_id) => {
                self.bind_runtime(link, runtime_id);
            }
            ControlRequest::Resize(cause) => {
                let cause = if reattached {
                    self.colors_owed = true;
                    ResizeCause::Attach
                } else {
                    cause
                };
                self.resize(link, inner, cause);
            }
            ControlRequest::Appearance(appearance) => {
                self.set_appearance(link, &appearance);
            }
            ControlRequest::ClearHistory => {
                self.apply_terminal_command(
                    inner,
                    link,
                    HostClient::clear_history,
                    HOST_HISTORY_NOT_CLEARED,
                );
            }
            ControlRequest::Reset => {
                self.apply_terminal_command(inner, link, HostClient::reset, HOST_STATE_NOT_RESET);
            }
            ControlRequest::Claim(_)
            | ControlRequest::Touch(_)
            | ControlRequest::WindowResize(..) => {}
            ControlRequest::Release => {
                self.release();
                return false;
            }
        }
        if self.client.is_some() {
            self.answered = Some(Instant::now());
        }
        true
    }

    fn resize(&mut self, link: &HostLinkShared, inner: &SessionInner, cause: ResizeCause) {
        let size = requested_size(inner);
        self.size_owed = false;
        let Some(desk) = self.reach(link) else {
            self.size_owed = self.laid_out && self.client.is_none();
            return;
        };
        let send = {
            let mut desk = lock_desk(&desk);
            let drives = desk.drives(self.view);
            if cause == ResizeCause::Attach {
                desk.standing = Standing::Open;
                if drives {
                    desk.sent = None;
                }
            }
            drives && desk.laid_out(self.view) && desk.sent != Some(size)
        };
        if send {
            self.send_size(link, &desk, size);
        }
        if self.colors_owed && self.laid_out {
            self.set_appearance(link, &current_host_appearance());
        }
    }

    fn claim(&mut self, link: &HostLinkShared, inner: &SessionInner, discrete: bool) {
        if self.lane(inner, link).is_none() {
            return;
        }
        let size = requested_size(inner);
        let Some(desk) = self.reach(link) else {
            return;
        };
        let next = {
            let mut desk = lock_desk(&desk);
            let standing = desk.standing();
            let drove = desk.take_the_wheel(self.view);
            match standing {
                Standing::Refused(_) => None,
                Standing::Held if discrete => Some(Move::Take(size)),
                Standing::Held => (!drove || desk.sent != Some(size)).then_some(Move::Size(size)),
                Standing::Open => Some(Move::Take(size)),
            }
        };
        match next {
            Some(Move::Size(size)) => {
                if self.send_size(link, &desk, size) {
                    self.take(link, &desk, size);
                }
            }
            Some(Move::Take(size)) => self.take(link, &desk, size),
            None => {}
        }
    }

    fn owned_elsewhere(&mut self, link: &HostLinkShared, inner: &SessionInner, owner: &str) {
        let Some(desk) = self.desk.clone() else {
            return;
        };
        {
            let mut desk = lock_desk(&desk);
            if owner == desk.link.client_id() || matches!(desk.standing(), Standing::Refused(_)) {
                return;
            }
            desk.standing = Standing::Open;
        }
        self.take(link, &desk, requested_size(inner));
    }

    fn reach(&mut self, link: &HostLinkShared) -> Option<Arc<Mutex<Desk>>> {
        let host_instance = self.attachment.host_instance.clone();
        let client = self.client(link)?;
        if client.identity().host_instance != host_instance {
            return None;
        }
        self.desk.clone()
    }

    fn take(&mut self, link: &HostLinkShared, desk: &Mutex<Desk>, size: TerminalWindowSize) {
        let (cols, rows, cell) = host_grid(size);
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let Some(client) = self.client(link) else {
            return;
        };
        let scope = ownership_scope();
        let heard = lock_desk(desk).changes.heard();
        match client.take_ownership(&session, generation, cols, rows, Some(cell)) {
            Ok(owned) => {
                let mut desk = lock_desk(desk);
                desk.sent = Some(size);
                if !owned {
                    desk.settle(Standing::Open);
                } else if desk.changes.heard() == heard {
                    desk.settle(Standing::Held);
                } else {
                    desk.standing();
                }
            }
            Err(error) => {
                log::debug!(
                    target: "paneflow::terminal::ghostty",
                    "could not take terminal {session}: {error}"
                );
                if error.is_final_refusal() {
                    lock_desk(desk).standing = Standing::Refused(scope);
                }
                self.note_input_failure(&error);
            }
        }
    }

    fn send_size(
        &mut self,
        link: &HostLinkShared,
        desk: &Mutex<Desk>,
        size: TerminalWindowSize,
    ) -> bool {
        let (cols, rows, cell) = host_grid(size);
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let Some(client) = self.client(link) else {
            return false;
        };
        match client.resize_reporting_owner(&session, generation, cols, rows, Some(cell)) {
            Ok(owner) => {
                let mut desk = lock_desk(desk);
                desk.sent = Some(size);
                let elsewhere = owner.is_some_and(|owner| owner != desk.link.client_id());
                if elsewhere && desk.standing == Standing::Held {
                    desk.standing = Standing::Open;
                }
                elsewhere
            }
            Err(error) => {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "hosted resize to {cols}x{rows} was not applied by the host: {error}"
                );
                lock_desk(desk).sent = None;
                self.size_owed = error.is_connection_loss();
                self.note_failure(&error);
                false
            }
        }
    }
}

impl Drop for HostControl {
    fn drop(&mut self) {
        if let Some(desk) = self.desk.take() {
            lock_desk(&desk).leave(self.view);
        }
    }
}

fn requested_size(inner: &SessionInner) -> TerminalWindowSize {
    inner
        .resize
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requested
}

fn host_grid(size: TerminalWindowSize) -> (u16, u16, paneflow_host::CellSize) {
    let cols = u16::try_from(size.cols.clamp(1, usize::from(u16::MAX))).unwrap_or(u16::MAX);
    let rows = u16::try_from(size.rows.clamp(1, usize::from(u16::MAX))).unwrap_or(u16::MAX);
    let cell = paneflow_host::CellSize {
        width: size.cell_width.max(1),
        height: size.cell_height.max(1),
    };
    (cols, rows, cell)
}

fn host_lacks_the_method(error: &HostClientError) -> bool {
    error.code() == Some(paneflow_host::protocol::ERR_METHOD_NOT_FOUND)
}

pub(super) fn run_attached_runtime(
    inner: Arc<SessionInner>,
    mailbox: Arc<RuntimeMailbox>,
    attachment: HostAttachment,
    stream: HostStream,
    timings: RuntimeTimings,
    startup_tx: SyncSender<Result<(), String>>,
) {
    let _mailbox_close = MailboxCloseGuard(mailbox.clone());
    let HostStream {
        snapshot,
        stream,
        pending,
    } = stream;
    let initial_size = inner
        .resize
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requested;
    let restored = restore_terminal_from_checkpoint(
        snapshot.as_slice(),
        initial_size,
        inner.option_as_alt.load(Ordering::Acquire),
    );
    drop(snapshot);
    let mut terminal = match restored {
        Ok(terminal) => terminal,
        Err(error) => {
            stream.close(CLOSE_STREAM_DONE);
            let _ = startup_tx.send(Err(error));
            return;
        }
    };
    let mut publish_gate = PublishGate::new();
    if let Err(error) = publish_gate.publish_now(&inner, &mut terminal) {
        stream.close(CLOSE_STREAM_DONE);
        let _ = startup_tx.send(Err(error));
        return;
    }
    record_host_size(&inner, &mut terminal);

    let announcements = follow_announcements(&inner, &attachment);
    let link = Arc::new(HostLinkShared::default());
    link.attached.store(true, Ordering::Release);
    let control = match ControlLink::spawn(&attachment, link.clone(), inner.clone(), &timings) {
        Ok(control) => control,
        Err(error) => {
            stream.close(CLOSE_STREAM_DONE);
            let _ = startup_tx.send(Err(format!(
                "could not start the host control thread: {error}"
            )));
            return;
        }
    };
    {
        let follower_attachment = attachment.clone();
        let follower_mailbox = mailbox.clone();
        let follower_link = link.clone();
        let follower_inner = inner.clone();
        let follower_control = Arc::downgrade(&control.tx);
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-ghostty-follower".into())
            .spawn(move || {
                follow_host_stream(
                    follower_attachment,
                    stream,
                    pending,
                    follower_mailbox,
                    (follower_link, follower_inner),
                    follower_control,
                    ReconnectBackoff::new(timings),
                )
            })
        {
            let _ = startup_tx.send(Err(format!("could not start the host follower: {error}")));
            return;
        }
    }
    let _ = control.resize(ResizeCause::Attach);
    if startup_tx.send(Ok(())).is_err() {
        link.stop.store(true, Ordering::Release);
        return;
    }

    let mut no_writer: Option<Box<dyn Write + Send>> = None;
    let mut marks_scanner = Osc133Scanner::default();
    let mut service_output_tail = ServiceOutputTail::default();
    let mut last_recent_output_refresh = None;
    let mut recent_output_pending = false;
    let mut runtime_failed = false;
    let mut requests_seen = RequestsSeen::default();
    let mut last_autoscroll = Instant::now();
    let mut last_output_at = Instant::now();
    let mut paste_trace = BracketedPasteTrace::default();
    let mut recompression = super::recompression::HistoryRecompression::new(
        Instant::now(),
        timings.recompression_after,
    );

    loop {
        advance_selection_autoscroll(
            &inner,
            &mut terminal,
            &mut publish_gate,
            &mut last_autoscroll,
        );
        if inner.shutdown_sent.load(Ordering::Acquire) {
            break;
        }
        let wait = match publish_gate.next_wake(Instant::now()) {
            Some(wake) => Some(wake.clamp(Duration::from_millis(1), RUNTIME_IDLE_TICK)),
            None => {
                let recent_output = last_output_at.elapsed() < timings.quiet_after;
                let drag_live = lock_gesture(&inner).applied.is_some();
                (recent_output_pending || recent_output || drag_live).then_some(RUNTIME_IDLE_TICK)
            }
        };
        let wait = match recompression.next_wake(Instant::now()) {
            Some(idle) => {
                let idle = idle.max(Duration::from_millis(1));
                Some(wait.map_or(idle, |wait| wait.min(idle)))
            }
            None => wait,
        };
        let received = match mailbox.recv(wait) {
            Ok(message) => {
                if matches!(
                    &message,
                    RuntimeMessage::Input(_)
                        | RuntimeMessage::InputFor(..)
                        | RuntimeMessage::ProgramInput(_)
                        | RuntimeMessage::KeyInput(_)
                        | RuntimeMessage::Surface(..)
                ) {
                    publish_gate.interactive_until =
                        Some(Instant::now() + INTERACTIVE_OUTPUT_WINDOW);
                }
                let settles_engine_events = match &message {
                    RuntimeMessage::UpdateAppearance(appearance) => {
                        control.set_appearance(host_appearance(
                            *appearance,
                            &current_ghostty_palette(),
                        ));
                        true
                    }
                    RuntimeMessage::ClearScrollback => {
                        forget_command_marks(&inner);
                        control.forward(
                            &inner,
                            ControlRequest::ClearHistory,
                            HOST_HISTORY_NOT_CLEARED,
                        );
                        false
                    }
                    RuntimeMessage::ResetTerminal => {
                        forget_command_marks(&inner);
                        control.forward(&inner, ControlRequest::Reset, HOST_STATE_NOT_RESET);
                        true
                    }
                    _ => false,
                };
                match handle_terminal_command(&inner, &mut terminal, &mut publish_gate, message) {
                    CommandOutcome::Handled => {
                        if settles_engine_events
                            && let Err(error) =
                                handle_engine_events_to(&inner, &mut terminal, &mut |_| Ok(()))
                        {
                            log::warn!(
                                target: "paneflow::terminal::ghostty",
                                "the mirror could not settle its theme update or reset: {error}"
                            );
                        }
                        Ok(None)
                    }
                    CommandOutcome::Unhandled(message) => Ok(Some(message)),
                }
            }
            Err(error) => Err(error),
        };
        if received.is_ok() {
            recompression.touch(Instant::now());
        }
        match received {
            Ok(Some(RuntimeMessage::Output(bytes))) => {
                last_output_at = Instant::now();
                if let Err(error) = process_output_batch(
                    &inner,
                    &mailbox,
                    &mut terminal,
                    &mut no_writer,
                    &mut marks_scanner,
                    &mut service_output_tail,
                    &mut last_recent_output_refresh,
                    &mut recent_output_pending,
                    &mut publish_gate,
                    bytes,
                ) {
                    if !runtime_failed {
                        let _ = inner
                            .events_tx
                            .unbounded_send(GhosttyUiEvent::RuntimeFailed(error));
                    }
                    runtime_failed = true;
                }
                paste_trace.observe(&terminal);
            }
            Ok(Some(RuntimeMessage::Eof)) => {
                if recent_output_pending {
                    publish_recent_output_lines(
                        &inner,
                        &service_output_tail,
                        &mut recent_output_pending,
                    );
                    queue_service_output_ready(&inner);
                }
                let _ = publish_gate.publish_now(&inner, &mut terminal);
                if let Some(end) = link.ended() {
                    if let Some(announcements) = &announcements {
                        announcements.end();
                    }
                    stop_session_input(&inner);
                    control.release();
                    if let Some((code, signal)) = end.exit() {
                        publish_child_exit_once(&inner, code, signal);
                    }
                    let _ = inner
                        .events_tx
                        .unbounded_send(GhosttyUiEvent::HostLink(HostLinkState::Ended(end)));
                }
            }
            Ok(Some(RuntimeMessage::MissedRequests {
                missed,
                asked_for_at,
            })) => {
                deliver_missed_requests(
                    &inner,
                    requests_seen.on_last_stream(&terminal),
                    missed,
                    asked_for_at,
                );
                requests_seen.start_stream(&terminal);
            }
            Ok(Some(RuntimeMessage::ProgramFacts {
                facts,
                asked_for_at,
            })) => {
                inner.shows_the_remote_generation(facts.remote_generation);
                if let Some(lost) = facts.lost_inputs {
                    start_from_lost_inputs(&inner, lost);
                }
                show_program_facts(&inner, facts, asked_for_at);
            }
            Ok(Some(RuntimeMessage::HostStream(message))) => {
                apply_host_stream_message(&inner, &mut terminal, &mut publish_gate, &message);
            }
            Ok(Some(RuntimeMessage::RestoreCheckpoint { snapshot })) => {
                let size = inner
                    .resize
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .requested;
                let restored = restore_terminal_from_checkpoint(
                    snapshot.as_slice(),
                    size,
                    inner.option_as_alt.load(Ordering::Acquire),
                );
                drop(snapshot);
                match restored {
                    Ok(restored) => {
                        requests_seen.restore(&terminal, &restored);
                        terminal = restored;
                        recompression = super::recompression::HistoryRecompression::new(
                            Instant::now(),
                            timings.recompression_after,
                        );
                        apply_smooth_scroll_overscan(&inner, &mut terminal);
                        marks_scanner = Osc133Scanner::default();
                        forget_command_marks(&inner);
                        paste_trace = BracketedPasteTrace::default();
                        if let Err(error) = publish_gate.publish_now(&inner, &mut terminal) {
                            log::warn!(
                                target: "paneflow::terminal::ghostty",
                                "restored checkpoint could not be published: {error}"
                            );
                        }
                        record_host_size(&inner, &mut terminal);
                    }
                    Err(error) => {
                        log::error!(
                            target: "paneflow::terminal::ghostty",
                            "fresh checkpoint rejected, keeping the last rendered content: {error}"
                        );
                        link.stop.store(true, Ordering::Release);
                        let _ = inner.events_tx.unbounded_send(GhosttyUiEvent::HostLink(
                            HostLinkState::Ended(HostLinkEnd::attach_refused(error)),
                        ));
                    }
                }
            }
            Ok(Some(message)) if message.queued_input_bytes().is_some() => {
                if let RuntimeMessage::Surface(params, ..) = &message
                    && let SurfaceEvent::Paste { text, .. } = &params.event
                {
                    paste_trace.note_paste(text.len());
                }
                control.send_queued_input(&inner, message);
            }
            Ok(Some(RuntimeMessage::Resize(command))) => {
                let size = command.size;
                let resized = window_size(size)
                    .map_err(|error| error.to_string())
                    .and_then(|_| control.resize(ResizeCause::Pane));
                let resize_succeeded = match resized {
                    Ok(()) => true,
                    Err(error) => {
                        log::warn!(
                            target: "paneflow::terminal::ghostty",
                            "hosted resize to {}x{} failed: {error}",
                            size.cols,
                            size.rows,
                        );
                        false
                    }
                };
                complete_resize(&inner, command, resize_succeeded);
            }
            Ok(Some(RuntimeMessage::BindRuntime(runtime_id))) => {
                control.bind_runtime(runtime_id);
            }
            Ok(Some(RuntimeMessage::Claim(act))) => control.claim(act),
            Ok(Some(RuntimeMessage::Shutdown)) => break,
            Ok(Some(RuntimeMessage::WriteOutput { reply, .. })) => {
                let _ = reply.send(());
            }
            Ok(None) | Ok(Some(_)) => {}
            Err(MailboxRecvError::Disconnected) => break,
            Err(MailboxRecvError::Timeout) => {}
        }

        if let Err(error) = publish_gate.poll(&inner, &mut terminal) {
            if !runtime_failed {
                let _ = inner
                    .events_tx
                    .unbounded_send(GhosttyUiEvent::RuntimeFailed(error));
            }
            runtime_failed = true;
        }
        recompression.advance(&mut terminal, Instant::now());

        if refresh_recent_output_lines(
            &inner,
            &service_output_tail,
            &mut last_recent_output_refresh,
            &mut recent_output_pending,
        ) {
            queue_service_output_ready(&inner);
        }

        notify_command_capacity(&inner);
    }
    link.stop.store(true, Ordering::Release);
    while let Ok(message) = mailbox.recv(Some(Duration::ZERO)) {
        control.send_queued_input(&inner, message);
    }
    stop_session_input(&inner);
}

fn apply_host_stream_message(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    publish_gate: &mut PublishGate,
    message: &data_stream::StreamMessage,
) {
    let applied = match message {
        data_stream::StreamMessage::Resize {
            cols, rows, cell, ..
        } => {
            let current = terminal
                .snapshot()
                .map(|content| (content.cols, content.rows))
                .ok();
            let shared = terminal.cell_size();
            let (width, height) = if cell.width == 0 || cell.height == 0 {
                shared
            } else {
                (u32::from(cell.width), u32::from(cell.height))
            };
            let grid = (usize::from(*cols), usize::from(*rows));
            if current == Some(grid) && shared == (width, height) {
                Ok(())
            } else {
                ghostty::WindowSize::new(grid.0, grid.1, width, height)
                    .and_then(|size| terminal.resize(size))
                    .map_err(|error| error.to_string())
            }
        }
        data_stream::StreamMessage::Clear { rows_above_cursor } => {
            forget_command_marks(inner);
            terminal
                .clear_history_keeping(*rows_above_cursor)
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        data_stream::StreamMessage::Reset => {
            forget_command_marks(inner);
            terminal.reset();
            handle_engine_events_to(inner, terminal, &mut |_| Ok(())).map(|_| ())
        }
        data_stream::StreamMessage::Theme(_)
        | data_stream::StreamMessage::ChildExited { .. }
        | data_stream::StreamMessage::Missed(_)
        | data_stream::StreamMessage::Facts(_)
        | data_stream::StreamMessage::Unknown => return,
        data_stream::StreamMessage::InputLost { number } => {
            hear_of_lost_input(inner, *number);
            return;
        }
    };
    if let Err(error) = applied {
        log::warn!(
            target: "paneflow::terminal::ghostty",
            "the mirror could not apply a host stream message: {error}"
        );
        return;
    }
    if let Err(error) = publish_gate.publish_now(inner, terminal) {
        log::warn!(
            target: "paneflow::terminal::ghostty",
            "the mirror could not publish a host stream message: {error}"
        );
    }
}

fn push_host_output(mailbox: &RuntimeMailbox, bytes: &[u8]) -> bool {
    for chunk in bytes.chunks(OUTPUT_CHUNK_BYTES) {
        let Some(mut buffer) = mailbox.take_output_buffer() else {
            return false;
        };
        buffer.clear();
        buffer.extend_from_slice(chunk);
        if !mailbox.send_output(buffer) {
            return false;
        }
    }
    true
}

fn send_control_when_there_is_room(
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
    mut message: RuntimeMessage,
) -> bool {
    loop {
        match mailbox.try_send_control(message) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(returned)) => {
                if link.stopped() {
                    return false;
                }
                message = returned;
                std::thread::sleep(CONTROL_SEND_RETRY);
            }
        }
    }
}

fn finish_host_link(link: &HostLinkShared, mailbox: &RuntimeMailbox, end: HostLinkEnd) {
    link.attached.store(false, Ordering::Release);
    *link
        .ended
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(end);
    mailbox.send_eof();
}

fn end_from_host(client: &mut HostClient, attachment: &HostAttachment) -> Option<HostLinkEnd> {
    let owner = client.identity().host_instance.clone();
    Some(match client.inspect(&attachment.session) {
        Ok(summary) => {
            let generation = summary.manifest.generation;
            let candidate = summary.resume_candidate.clone();
            if generation != attachment.generation {
                return Some(
                    HostLinkEnd::from_reconnection(summary.reconnection(&owner), generation)
                        .with_resume_candidate(candidate),
                );
            }
            match summary.reconnection(&owner) {
                paneflow_host::SessionReconnection::Live
                | paneflow_host::SessionReconnection::Starting => HostLinkEnd::attach_refused(
                    "The local host stopped streaming this session.".to_string(),
                ),
                other => HostLinkEnd::from_reconnection(other, generation)
                    .with_resume_candidate(candidate),
            }
        }
        Err(error)
            if matches!(
                error.code(),
                Some(
                    paneflow_host::protocol::ERR_SESSION_NOT_FOUND
                        | paneflow_host::worker_lane::ERR_NOT_FOUND
                )
            ) =>
        {
            HostLinkEnd::missing()
        }
        Err(error) if error.is_connection_loss() => return None,
        Err(error) => HostLinkEnd::attach_refused(format!(
            "The local host could not report the session state: {error}"
        )),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterClose {
    Finish,
    Reopen,
    Resume,
}

fn after_close(close: Option<u16>) -> AfterClose {
    match close {
        Some(data_stream::CLOSE_SURFACE_CLOSED) => AfterClose::Finish,
        Some(data_stream::CLOSE_RECONNECT) => AfterClose::Reopen,
        _ => AfterClose::Resume,
    }
}

enum Forwarded {
    Streaming,
    Exited,
    SinkClosed,
}

fn forward_stream_bytes(
    decoder: &mut StreamDecoder,
    bytes: &[u8],
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
) -> Forwarded {
    let mut exited = false;
    for piece in decoder.scanner.feed(bytes) {
        match piece {
            Piece::Bytes(bytes) => {
                if !push_host_output(mailbox, &bytes) {
                    return Forwarded::SinkClosed;
                }
            }
            Piece::Message(message) => match data_stream::parse_message(&message) {
                data_stream::StreamMessage::ChildExited { .. } => exited = true,
                data_stream::StreamMessage::Unknown => {}
                message => {
                    let message = match message {
                        data_stream::StreamMessage::Missed(missed) => {
                            decoder.behind = None;
                            RuntimeMessage::MissedRequests {
                                missed,
                                asked_for_at: decoder.asked_for_at,
                            }
                        }
                        data_stream::StreamMessage::Facts(facts) => RuntimeMessage::ProgramFacts {
                            facts,
                            asked_for_at: decoder.asked_for_at,
                        },
                        message => RuntimeMessage::HostStream(message),
                    };
                    if !send_control_when_there_is_room(mailbox, link, message) {
                        return Forwarded::SinkClosed;
                    }
                }
            },
        }
    }
    if exited {
        Forwarded::Exited
    } else {
        Forwarded::Streaming
    }
}

fn settled_end(attachment: &HostAttachment, link: &HostLinkShared) -> Option<HostLinkEnd> {
    let mut deadline = Instant::now() + EXIT_SETTLE_BUDGET;
    let mut ask_for_access_at = Instant::now();
    loop {
        if link.stopped() {
            return None;
        }
        if attachment.route.is_cut() {
            if Instant::now() >= ask_for_access_at {
                if attachment.route.access_was_removed() {
                    return Some(HostLinkEnd::access_removed());
                }
                ask_for_access_at = Instant::now() + ACCESS_QUESTION_INTERVAL;
            }
            deadline = Instant::now() + EXIT_SETTLE_BUDGET;
        } else if let Ok(mut client) = attachment.route.client(&attachment.hello) {
            let still_live = client.inspect(&attachment.session).is_ok_and(|summary| {
                summary.live && summary.manifest.generation == attachment.generation
            });
            if !still_live || Instant::now() >= deadline {
                let end = end_from_host(&mut client, attachment);
                if end.is_some() || !attachment.route.is_cut() {
                    return end;
                }
            }
        } else if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(FOLLOW_RECONNECT_SLICE);
    }
}

fn finish_after_close(
    attachment: &HostAttachment,
    link: &HostLinkShared,
    mailbox: &RuntimeMailbox,
) {
    let end = settled_end(attachment, link).unwrap_or_else(HostLinkEnd::missing);
    finish_and_follow_the_verdict(attachment, link, mailbox, end);
}

fn finish_and_follow_the_verdict(
    attachment: &HostAttachment,
    link: &HostLinkShared,
    mailbox: &RuntimeMailbox,
    mut end: HostLinkEnd,
) {
    finish_host_link(link, mailbox, end.clone());
    while end.kind == HostLinkEndKind::Unverified && !link.stopped() {
        let Ok(control) = attachment.route.link() else {
            std::thread::sleep(VERDICT_STOP_CHECK);
            continue;
        };
        let (told, news) = std::sync::mpsc::channel();
        let _watch = control.watch_with(
            SURFACE_EVENT,
            "session",
            serde_json::json!(attachment.session.as_str()),
            move |news| {
                let may_settle = match news {
                    News::Event(event) => event["type"] == TERMINAL_EXITED,
                    News::Connected => true,
                    News::Lost => false,
                };
                if may_settle {
                    let _ = told.send(());
                }
            },
        );
        let mut asks = true;
        while end.kind == HostLinkEndKind::Unverified && !link.stopped() && !control.is_closed() {
            let later = asks
                .then(|| attachment.route.client(&attachment.hello).ok())
                .flatten()
                .and_then(|mut client| end_from_host(&mut client, attachment))
                .filter(|later| *later != end && later.kind != HostLinkEndKind::AttachRefused);
            if let Some(later) = later {
                end = later;
                finish_host_link(link, mailbox, end.clone());
            }
            asks = news.recv_timeout(VERDICT_STOP_CHECK).is_ok();
        }
        if control.is_closed() {
            std::thread::sleep(VERDICT_STOP_CHECK);
        }
    }
}

fn end_resumable_stream(attachment: &HostAttachment, token: data_stream::Token, count: u64) {
    let give_up = Instant::now() + ABANDONED_STREAM_DEADLINE;
    loop {
        match DataStream::resume(
            attachment.route.endpoint(),
            data_stream::TERMINAL_SUBPROTOCOL,
            token,
            count,
            ABANDONED_STREAM_DEADLINE,
        ) {
            Ok(stream) => {
                stream.close(CLOSE_STREAM_DONE);
                return;
            }
            Err(paneflow_wire::data::OpenError::Rejected(
                paneflow_wire::data::Reject::AlreadyConnected,
                _,
            )) if Instant::now() < give_up => std::thread::sleep(ABANDONED_STREAM_RETRY),
            Err(_) => return,
        }
    }
}

fn lose_link(link: &HostLinkShared, announce: &dyn Fn(HostLinkState)) {
    if link.attached.swap(false, Ordering::AcqRel) {
        announce(HostLinkState::Reconnecting);
    }
}

fn regain_link(link: &HostLinkShared, announce: &dyn Fn(HostLinkState)) {
    if !link.attached.swap(true, Ordering::AcqRel) {
        announce(HostLinkState::CatchingUp);
    }
}

fn server_answered(error: &data_stream::StreamOpenError) -> bool {
    use data_stream::StreamOpenError;
    matches!(
        error,
        StreamOpenError::SessionGone(_)
            | StreamOpenError::Refused(_)
            | StreamOpenError::Undecided(_)
            | StreamOpenError::Rejected(_)
            | StreamOpenError::Closed(Some(_))
    )
}

fn without_last_screen(mut end: HostLinkEnd) -> HostLinkEnd {
    end.note_final_output(Some(&crate::terminal::host_link::FinalText {
        text: String::new(),
        available: false,
        complete: false,
    }));
    end
}

fn reopen_host_stream(
    attachment: &HostAttachment,
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
    lost: LostStream,
    backoff: &mut ReconnectBackoff,
    announce: &dyn Fn(HostLinkState),
) -> Option<(DataStream, StreamDecoder)> {
    let behind = lost.decoder.last_stream_heard(lost.token);
    let mut resume = lost
        .resumable
        .then_some((lost.token, lost.received, lost.decoder));
    let mut held_by_the_server = None;
    let mut last_screen_deadline = None;
    loop {
        if link.stopped() {
            if let Some((token, count, _)) = resume.or(held_by_the_server) {
                end_resumable_stream(attachment, token, count);
            }
            return None;
        }
        if let Some((token, count, decoder)) = resume.take() {
            match DataStream::resume(
                attachment.route.endpoint(),
                data_stream::TERMINAL_SUBPROTOCOL,
                token,
                count,
                STREAM_RESUME_DEADLINE,
            ) {
                Ok(stream) => return Some((stream, decoder)),
                Err(paneflow_wire::data::OpenError::Rejected(
                    data_stream::Reject::AlreadyConnected | data_stream::Reject::Limit,
                    _,
                )) => held_by_the_server = Some((token, count, decoder)),
                Err(paneflow_wire::data::OpenError::Rejected(reason, _))
                    if reason != data_stream::Reject::Undecided => {}
                Err(error) if error.refuses_an_unpaired_device() => {
                    finish_host_link(link, mailbox, HostLinkEnd::access_removed());
                    return None;
                }
                Err(_) => {
                    resume = Some((token, count, decoder));
                    backoff.wait(link);
                }
            }
            continue;
        }
        let mut client = match attachment.route.client(&attachment.hello) {
            Ok(client) => client,
            Err(HostClientError::Incompatible(message)) => {
                finish_host_link(link, mailbox, HostLinkEnd::incompatible(message));
                return None;
            }
            Err(_) => {
                lose_link(link, announce);
                if attachment.route.access_was_removed() {
                    finish_host_link(link, mailbox, HostLinkEnd::access_removed());
                    return None;
                }
                if !backoff.wait(link) {
                    return None;
                }
                continue;
            }
        };
        let same_host = client.identity().host_instance == attachment.host_instance;
        let inspected = client
            .inspect(&attachment.session)
            .ok()
            .filter(|summary| same_host && summary.manifest.generation == attachment.generation);
        let ended = if inspected.as_ref().is_some_and(|summary| summary.live) {
            None
        } else {
            let Some(end) = end_from_host(&mut client, attachment) else {
                lose_link(link, announce);
                if !backoff.wait(link) {
                    return None;
                }
                continue;
            };
            if inspected.is_none() {
                finish_and_follow_the_verdict(attachment, link, mailbox, end);
                return None;
            }
            Some(end)
        };
        drop(client);
        let asked_for_at = Instant::now();
        match attachment
            .route
            .open_stream_behind(&attachment.session, Some(behind), &|| link.stopped())
        {
            Ok(opened) => {
                let HostStream {
                    snapshot,
                    stream,
                    pending,
                } = opened;
                if !send_control_when_there_is_room(
                    mailbox,
                    link,
                    RuntimeMessage::RestoreCheckpoint { snapshot },
                ) {
                    stream.close(CLOSE_STREAM_DONE);
                    return None;
                }
                let mut decoder = StreamDecoder::new(&stream, Some(behind), asked_for_at);
                match forward_stream_bytes(&mut decoder, &pending, mailbox, link) {
                    Forwarded::Streaming => return Some((stream, decoder)),
                    Forwarded::Exited => {
                        stream.close(CLOSE_STREAM_DONE);
                        finish_after_close(attachment, link, mailbox);
                        return None;
                    }
                    Forwarded::SinkClosed => {
                        stream.close(CLOSE_STREAM_DONE);
                        return None;
                    }
                }
            }
            Err(error) if error.surface_closed() => {
                finish_after_close(attachment, link, mailbox);
                return None;
            }
            Err(error) => {
                let gone = matches!(error, data_stream::StreamOpenError::SessionGone(_));
                let answered = server_answered(&error);
                if gone || (answered && ended.is_some()) {
                    let give_up = *last_screen_deadline
                        .get_or_insert_with(|| Instant::now() + EXIT_SETTLE_BUDGET);
                    if (gone && ended.is_some()) || Instant::now() >= give_up {
                        let end = ended.map_or_else(HostLinkEnd::missing, without_last_screen);
                        finish_host_link(link, mailbox, end);
                        return None;
                    }
                }
                if !answered {
                    lose_link(link, announce);
                } else if !gone && ended.is_none() {
                    regain_link(link, announce);
                }
                if !backoff.wait(link) {
                    return None;
                }
                resume = held_by_the_server.take();
            }
        }
    }
}

fn follow_host_stream(
    attachment: HostAttachment,
    stream: DataStream,
    pending: Vec<u8>,
    mailbox: Arc<RuntimeMailbox>,
    (link, inner): (Arc<HostLinkShared>, Arc<SessionInner>),
    control: Weak<SyncSender<ControlRequest>>,
    mut backoff: ReconnectBackoff,
) {
    let (inner, link) = (&inner, &link);
    let announce = |state: HostLinkState| {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::HostLink(state));
    };
    let mut decoder = StreamDecoder::new(&stream, None, Instant::now());
    let mut stream = stream;
    match forward_stream_bytes(&mut decoder, &pending, &mailbox, link) {
        Forwarded::Streaming => {}
        Forwarded::Exited => {
            stream.close(CLOSE_STREAM_DONE);
            finish_after_close(&attachment, link, &mailbox);
            return;
        }
        Forwarded::SinkClosed => {
            stream.close(CLOSE_STREAM_DONE);
            return;
        }
    }
    loop {
        if link.stopped() {
            stream.close(CLOSE_STREAM_DONE);
            return;
        }
        let resumable = match stream.read(FOLLOW_READ_SLICE) {
            StreamRead::Idle => continue,
            StreamRead::Bytes(bytes) => {
                match forward_stream_bytes(&mut decoder, &bytes, &mailbox, link) {
                    Forwarded::Streaming => continue,
                    Forwarded::Exited => {
                        stream.close(CLOSE_STREAM_DONE);
                        finish_after_close(&attachment, link, &mailbox);
                        return;
                    }
                    Forwarded::SinkClosed => {
                        stream.close(CLOSE_STREAM_DONE);
                        return;
                    }
                }
            }
            StreamRead::Closed(reason) => {
                match after_close(reason.as_ref().map(|(code, _)| *code)) {
                    AfterClose::Finish => {
                        finish_after_close(&attachment, link, &mailbox);
                        return;
                    }
                    AfterClose::Reopen => false,
                    AfterClose::Resume => true,
                }
            }
            StreamRead::Dropped => true,
        };
        if resumable {
            lose_link(link, &announce);
        } else {
            announce(HostLinkState::CatchingUp);
        }
        let lost = LostStream {
            token: stream.token(),
            received: stream.received(),
            decoder,
            resumable,
        };
        stream.drop_without_close();
        match reopen_host_stream(&attachment, &mailbox, link, lost, &mut backoff, &announce) {
            Some((reopened, reopened_decoder)) => {
                stream = reopened;
                decoder = reopened_decoder;
                link.attached.store(true, Ordering::Release);
                link.resize_after_reconnect.store(true, Ordering::Release);
                if let Some(control) = control.upgrade() {
                    let _ = control.try_send(ControlRequest::Resize(ResizeCause::Attach));
                }
                backoff.reset();
                announce(HostLinkState::Attached);
            }
            None => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paneflow_config::schema::TerminalSurfaceProfile;
    use paneflow_host::{ClientHello, HostClient};

    static CHECKPOINT_ACCOUNTING: Mutex<()> = Mutex::new(());

    #[test]
    fn reconnect_waits_start_at_a_quarter_second_and_double_up_to_five_seconds() {
        let mut backoff = ReconnectBackoff::new(RuntimeTimings::default());
        let waits: Vec<u128> = (0..8).map(|_| backoff.next_delay().as_millis()).collect();
        assert_eq!(waits, [250, 500, 1000, 2000, 4000, 5000, 5000, 5000]);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_millis(250));
    }

    #[test]
    fn a_surface_closed_stream_ends_the_link_and_only_other_closes_reconnect() {
        assert_eq!(
            after_close(Some(data_stream::CLOSE_SURFACE_CLOSED)),
            AfterClose::Finish
        );
        assert_eq!(
            after_close(Some(data_stream::CLOSE_RECONNECT)),
            AfterClose::Reopen
        );
        for close in [None, Some(1000), Some(1001), Some(1008), Some(1011)] {
            assert_eq!(after_close(close), AfterClose::Resume, "{close:?}");
        }
    }

    fn checkpoint_accounting_lock() -> std::sync::MutexGuard<'static, ()> {
        CHECKPOINT_ACCOUNTING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn test_attachment(
        endpoint: &std::path::Path,
        hello: &paneflow_host::ClientHello,
        created: &paneflow_host::SessionSummary,
    ) -> (HostAttachment, HostStream) {
        let session = &created.manifest.session;
        let stream = crate::terminal::host_link::open_host_stream(endpoint, session, None)
            .expect("the data stream opens");
        (
            HostAttachment {
                route: crate::terminal::host_link::HostRoute::Local(endpoint.to_path_buf()),
                hello: hello.clone(),
                session: session.clone(),
                generation: created.manifest.generation,
                host_instance: created.manifest.host_instance.clone(),
            },
            stream,
        )
    }

    fn read_through(mut output: data_stream::TerminalOutput, marker: &str) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut bytes = Vec::new();
        while Instant::now() < deadline && !String::from_utf8_lossy(&bytes).contains(marker) {
            bytes.extend(
                output
                    .read(Duration::from_millis(100))
                    .unwrap()
                    .expect("the program stays live"),
            );
        }
        output.close();
        bytes
    }

    fn attached_host_endpoint(home: &std::path::Path) -> std::path::PathBuf {
        let unique = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        );
        #[cfg(windows)]
        {
            let _ = home;
            std::path::PathBuf::from(format!(r"\\.\pipe\paneflow-attach-test-{unique}"))
        }
        #[cfg(unix)]
        {
            home.join(format!("attach-test-{unique}.sock"))
        }
    }

    #[test]
    fn an_attached_mirror_restores_the_checkpoint_then_streams_only_later_bytes() {
        use crate::terminal::host_link::HostLinkEndKind;
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::data::UNSEALED_NONCE;

        let _accounting = checkpoint_accounting_lock();

        let home = tempfile::tempdir().expect("host home");
        std::fs::write(
            home.path().join("before.txt"),
            b"MIRROR_BEFORE\r\nREADY_SIGNAL",
        )
        .expect("before fixture");
        std::fs::write(home.path().join("after.txt"), b"MIRROR_AFTER\r\n").expect("after fixture");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args, before_command) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            "type before.txt&set /p PF_PROBE=&type after.txt&set /p PF_PROBE=\r",
        );
        #[cfg(unix)]
        let (shell, args, before_command) = (
            "/bin/sh",
            Vec::<String>::new(),
            "cat before.txt; read -r PF_PROBE; cat after.txt; read -r PF_PROBE\r",
        );
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(home.path().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        let output = client.terminal(&endpoint, &session).unwrap().into_output();
        client
            .input(&session, generation, before_command.as_bytes())
            .expect("input before the checkpoint");
        let drained = read_through(output, "READY_SIGNAL");
        assert!(
            String::from_utf8_lossy(&drained).contains("READY_SIGNAL"),
            "the program reaches the input barrier before the checkpoint"
        );

        assert_eq!(client.identity().host_instance, *host.instance());
        let journal = host.data_source(&session, Some(generation)).unwrap().2;
        let deadline = Instant::now() + Duration::from_secs(30);
        let (later, offset) = loop {
            let offset = journal.end_offset();
            let attempt = client.terminal(&endpoint, &session).unwrap();
            if journal.end_offset() == offset {
                break (attempt, offset);
            }
            attempt.into_output().close();
            assert!(
                Instant::now() < deadline,
                "the observer could not capture a checkpoint at a stable journal offset"
            );
        };
        let checkpoint = data_stream::restore_snapshot(
            &later.snapshot,
            paneflow_host::CellSize {
                width: 8,
                height: 16,
            },
            1_000,
            ghostty::TerminalAppearance::default(),
        )
        .expect("observer decodes its checkpoint")
        .format(ghostty::FormatterOptions::plain_text())
        .expect("observer checkpoint text");
        assert!(
            checkpoint.contains("MIRROR_BEFORE") && !checkpoint.contains("MIRROR_AFTER"),
            "the observer checkpoint contains the first output: {checkpoint:?}"
        );
        let later = later.into_output();
        let size = TerminalWindowSize::new(80, 24, 8, 16);
        let (mirror, pending, mut events_rx) = GhosttySession::pending(size);
        let test_attachment = test_attachment(&endpoint, &hello, &created);
        let checkpoint_bytes = test_attachment.1.snapshot.as_slice().len();
        assert_eq!(
            crate::terminal::host_link::retained_checkpoint_bytes(),
            checkpoint_bytes,
            "the one-shot payload is the only retained copy"
        );
        mirror
            .start_attached(pending, test_attachment.0.clone(), test_attachment.1)
            .expect("attached mirror");
        mirror.promote();
        assert_eq!(
            crate::terminal::host_link::retained_checkpoint_bytes(),
            0,
            "the checkpoint payload is released after decoding"
        );

        let restored = mirror.screen_text().unwrap_or_default();
        assert!(
            restored.matches("MIRROR_BEFORE").count() == 1 && !restored.contains("MIRROR_AFTER"),
            "the checkpoint restores the host screen: {restored:?}"
        );

        assert!(
            mirror.write(b"proceed\r".to_vec()).is_sent(),
            "the mirror accepts input while attached"
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut mirrored = String::new();
        while Instant::now() < deadline {
            mirrored = mirror.screen_text().unwrap_or_default();
            if mirrored.contains("MIRROR_AFTER") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            mirrored.matches("MIRROR_BEFORE").count() == 1
                && mirrored.matches("MIRROR_AFTER").count() == 1
                && mirrored.find("MIRROR_BEFORE") < mirrored.find("MIRROR_AFTER"),
            "the mirror displays both outputs once and in order: {mirrored:?}"
        );
        let streamed = read_through(later, "MIRROR_AFTER");
        assert!(
            String::from_utf8_lossy(&streamed).contains("MIRROR_AFTER"),
            "the tail past the checkpoint carries the later output: {:?}",
            String::from_utf8_lossy(&streamed)
        );
        let tail = journal
            .read(offset, usize::MAX)
            .expect("the fixture journal retains the checkpoint offset");
        let mut published = Vec::new();
        for piece in InbandScanner::new(UNSEALED_NONCE).feed(&tail.data) {
            if let Piece::Bytes(bytes) = piece {
                published.extend(bytes);
            }
        }
        assert!(
            published.starts_with(&streamed),
            "observer output must start at journal byte {offset}: expected {:?}, received {:?}",
            String::from_utf8_lossy(&published),
            String::from_utf8_lossy(&streamed)
        );

        client
            .stop(&session, Some(generation))
            .expect("explicit session stop");
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut ended = None;
        while Instant::now() < deadline && ended.is_none() {
            while let Ok(event) = events_rx.try_recv() {
                if let GhosttyUiEvent::HostLink(HostLinkState::Ended(end)) = event {
                    ended = Some(end);
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let ended = ended.expect("the follower reports the end of the session");
        assert!(
            matches!(
                ended.kind,
                HostLinkEndKind::Exited { .. } | HostLinkEndKind::Lost
            ),
            "{ended:?}"
        );
        assert!(!HostLinkState::Ended(ended).accepts_input());
        crate::control_link::forget(&endpoint);
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.active_connections() > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            server.active_connections(),
            1,
            "US-009: a passive final view keeps no host connection besides the test's own client and the app's shared control link"
        );

        mirror.shutdown();
        server.stop().expect("server stop");
    }

    #[test]
    fn a_host_without_the_appearance_method_is_recognized_from_its_reply() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, HostClient, SessionHost};

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let mut client =
            HostClient::connect(&endpoint, &ClientHello::local("paneflow-desktop-test"))
                .expect("control connection");

        let unknown = client
            .call("session.appearance.v0", serde_json::json!({}))
            .expect_err("an older host has no such method");
        assert!(host_lacks_the_method(&unknown), "{unknown:?}");
        let missing = client
            .set_appearance(
                &paneflow_config::schema::SessionId::new(),
                paneflow_config::schema::SessionGeneration::FIRST,
                &current_host_appearance(),
            )
            .expect_err("no such session");
        assert!(!host_lacks_the_method(&missing), "{missing:?}");

        server.stop().expect("server stop");
    }

    fn method_not_found(
        _: &mut HostClient,
        _: &paneflow_config::schema::SessionId,
        _: paneflow_config::schema::SessionGeneration,
    ) -> Result<(), HostClientError> {
        Err(HostClientError::Rpc {
            code: paneflow_host::protocol::ERR_METHOD_NOT_FOUND,
            message: "method not found: session.clear_history".to_owned(),
            data: None,
        })
    }

    fn clears_the_selection(session: &GhosttySession) -> bool {
        session
            .inner
            .mailbox
            .drain()
            .iter()
            .any(|message| matches!(message, RuntimeMessage::ClearSelection))
    }

    struct KeyedPane {
        _stream: HostStream,
        client: HostClient,
        attachment: HostAttachment,
        wire: Link,
        workspace: serde_json::Value,
        surface: serde_json::Value,
        _server: crate::test_server::TestServer,
        _home: tempfile::TempDir,
    }

    impl KeyedPane {
        const WAIT: Duration = Duration::from_secs(30);

        fn open(init_lua: &str) -> Self {
            use serde_json::json;

            let home = tempfile::tempdir().unwrap();
            let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
            std::fs::write(
                home.path().join("paneflow.json"),
                json!({
                    "default_shell": shell,
                    "shell_integration": false
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(home.path().join("init.lua"), init_lua).unwrap();
            let server = crate::test_server::TestServer::start(home.path());
            let wire = crate::control_link::link(&server.endpoint).unwrap();
            let call = |method, params| wire.call(method, params, Self::WAIT).unwrap();
            call("workspace.attach_all", json!({}));
            call("workspace.create", json!({"name":"keys","cwd":home.path()}));
            let workspace =
                call("workspace.list", json!({}))["workspaces"][0]["workspace_id"].clone();
            let deadline = Instant::now() + Self::WAIT;
            let surface = loop {
                let view = call("workspace.view", json!({"workspace_id":workspace}));
                let surface = &view["tabs"][0]["panes"][0]["surface"];
                if surface["session"].is_string() {
                    break surface.clone();
                }
                assert!(Instant::now() < deadline, "{view}");
                std::thread::sleep(Duration::from_millis(50));
            };
            let hello = paneflow_host::ClientHello::local("paneflow-desktop-test");
            let mut client = crate::control_link::client(&server.endpoint, &hello).unwrap();
            let session = serde_json::from_value(surface["session"].clone()).unwrap();
            let generation = client.inspect(&session).unwrap().manifest.generation;
            let stream =
                crate::terminal::host_link::open_host_stream(&server.endpoint, &session, None)
                    .unwrap();
            let attachment = HostAttachment {
                route: crate::terminal::host_link::HostRoute::Local(server.endpoint.clone()),
                hello,
                session,
                generation,
                host_instance: client.identity().host_instance.clone(),
            };
            Self {
                _stream: stream,
                client,
                attachment,
                wire,
                workspace,
                surface,
                _server: server,
                _home: home,
            }
        }

        fn key(&self, letter: &str, mods: &str) -> ClientKeyParams {
            let text = if mods.is_empty() { letter } else { "" };
            serde_json::from_value(serde_json::json!({
                "workspace_id":self.workspace,"surface_id":self.surface["surface_id"],
                "key":{"key":format!("key_{letter}"),"mods":mods,"consumed_mods":"","text":text,
                       "unshifted_codepoint":0,"composing":false,"action":"press"}
            }))
            .unwrap()
        }

        fn eventually_shows(&mut self, line: &str) {
            let deadline = Instant::now() + Self::WAIT;
            loop {
                let text = self.client.text(&self.attachment.session).unwrap().text;
                if text.lines().any(|shown| shown.trim() == line) {
                    return;
                }
                assert!(Instant::now() < deadline, "{text}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    const UNDO_CLOSE: &str = if cfg!(target_os = "macos") {
        "shift+super"
    } else {
        "shift+ctrl"
    };

    #[test]
    fn a_shortcut_the_server_refuses_never_says_the_key_was_lost_and_the_next_key_arrives() {
        let mut keyed = KeyedPane::open(
            r#"
paneflow.action{ name = 'spin', title = 'Spin', run = function() while true do end end }
paneflow.bind('z','spin')
"#,
        );
        let remote = HostAttachment {
            route: crate::terminal::host_link::HostRoute::Remote(keyed.wire.clone()),
            ..keyed.attachment.clone()
        };
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        for (attachment, typed) in [(keyed.attachment.clone(), "a"), (remote, "b")] {
            let (pane, _pending, mut events) =
                GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
            let mut control = HostControl::new(&attachment, Weak::new());
            let queued = Instant::now();
            for (letter, mods, refused) in
                [("t", UNDO_CLOSE, true), ("z", "", true), (typed, "", false)]
            {
                let key = Box::new(pane.type_key(keyed.key(letter, mods)));
                assert!(control.serve(&link, &pane.inner, ControlRequest::Key(key, queued)));
                assert_eq!(
                    clears_the_selection(&pane),
                    !refused,
                    "only a key the program received clears the selection: {mods} {letter}"
                );
                let answered: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
                assert!(
                    answered
                        .iter()
                        .all(|event| matches!(event, GhosttyUiEvent::InputRejected(_))),
                    "the server received {mods} {letter}: {answered:?}"
                );
                assert_eq!(
                    answered.len(),
                    usize::from(refused),
                    "{letter}: {answered:?}"
                );
            }
            assert!(!control.gone, "a refused shortcut leaves the terminal open");
        }
        let (session, generation) = (
            keyed.attachment.session.clone(),
            keyed.attachment.generation,
        );
        keyed.client.input(&session, generation, b"\r").unwrap();
        let deadline = Instant::now() + KeyedPane::WAIT;
        while !keyed.client.text(&session).unwrap().text.contains("ab") {
            assert!(Instant::now() < deadline, "the next keys were lost");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn moves_to_a_workspace_of_its_own(keyed: &KeyedPane) -> WorkspaceId {
        let call = |method, params| keyed.wire.call(method, params, KeyedPane::WAIT).unwrap();
        let made = call("workspace.create", serde_json::json!({"name": "beside"}));
        let asked = serde_json::json!({"workspace_id": keyed.workspace});
        let tab = call("workspace.view", asked)["tabs"][0]["tab_id"].clone();
        let to = made["workspace_id"].clone();
        let op = serde_json::json!({"op": "move_tab", "tab": tab, "workspace": to});
        call("layout.apply", serde_json::json!({"ops": [op]}));
        WorkspaceId(to.as_u64().unwrap())
    }

    fn typed_run(
        keyed: &KeyedPane,
        pane: &GhosttySession,
        keys: &[(&str, &str)],
    ) -> ControlRequest {
        let typed = keys.iter().map(|(letter, mods)| {
            QueuedKey::new(
                Box::new(pane.type_key(keyed.key(letter, mods))),
                Instant::now(),
            )
        });
        ControlRequest::Keys(typed.collect())
    }

    #[test]
    fn keys_after_a_failed_shortcut_arrive_once_when_the_terminal_moves_meanwhile() {
        let mut keyed = KeyedPane::open("");
        let started_in = WorkspaceId(keyed.workspace.as_u64().unwrap());
        let (pane, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        pane.is_in_the_server_workspace(started_in);
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = HostControl::new(&keyed.attachment, Weak::new());
        let (session, generation) = (
            keyed.attachment.session.clone(),
            keyed.attachment.generation,
        );
        keyed
            .client
            .input(&session, generation, b"echo PF")
            .unwrap();
        let run = typed_run(&keyed, &pane, &[("t", UNDO_CLOSE), ("e", ""), ("f", "")]);
        std::thread::scope(|threads| {
            let served = threads.spawn(|| control.serve(&link, &pane.inner, run));
            let deadline = Instant::now() + KeyedPane::WAIT;
            while !keyed.client.text(&session).unwrap().text.contains("PFef") {
                assert!(Instant::now() < deadline, "the keys never arrived");
                std::thread::sleep(Duration::from_millis(5));
            }
            pane.is_in_the_server_workspace(moves_to_a_workspace_of_its_own(&keyed));
            assert!(served.join().unwrap());
        });
        assert!(control.serve(&link, &pane.inner, typed_run(&keyed, &pane, &[("g", "")])));
        keyed.client.input(&session, generation, b"END\r").unwrap();
        keyed.eventually_shows("PFefgEND");
    }

    #[test]
    fn a_failed_shortcut_leaves_the_keys_of_a_later_move_protected() {
        let mut keyed = KeyedPane::open("");
        let started_in = WorkspaceId(keyed.workspace.as_u64().unwrap());
        let (pane, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        pane.is_in_the_server_workspace(started_in);
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = HostControl::new(&keyed.attachment, Weak::new());
        let (session, generation) = (
            keyed.attachment.session.clone(),
            keyed.attachment.generation,
        );
        keyed
            .client
            .input(&session, generation, b"echo PF")
            .unwrap();
        let failed = typed_run(&keyed, &pane, &[("t", UNDO_CLOSE)]);
        assert!(control.serve(&link, &pane.inner, failed));
        moves_to_a_workspace_of_its_own(&keyed);
        for keys in [&[("b", ""), ("u", "")][..], &[("t", UNDO_CLOSE), ("r", "")]] {
            assert!(control.serve(&link, &pane.inner, typed_run(&keyed, &pane, keys)));
        }
        keyed.client.input(&session, generation, b"END\r").unwrap();
        keyed.eventually_shows("PFburEND");
    }

    #[test]
    fn lua_failures_keep_the_next_key_on_the_attached_terminal() {
        let mut keyed = KeyedPane::open(
            r#"
paneflow.action{ name = 'broken', title = 'Broken', run = function() error('broken key') end }
paneflow.bind('y','broken')
"#,
        );
        let wire = keyed.wire.clone();
        let (session, generation) = (
            keyed.attachment.session.clone(),
            keyed.attachment.generation,
        );
        let mut control = HostControl::new(&keyed.attachment, Weak::new());
        let (mirror, _pending, mut events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let id = wire.client_id();
        keyed
            .client
            .input(&session, generation, b"echo PF")
            .unwrap();
        for letter in ["y", "a"] {
            assert!(control.serve(
                &link,
                &mirror.inner,
                ControlRequest::Key(
                    Box::new(mirror.type_key(keyed.key(letter, ""))),
                    Instant::now()
                )
            ));
        }
        let event = events.try_recv().unwrap();
        assert!(
            matches!(&event, GhosttyUiEvent::InputRejected(message) if message.contains("broken key")),
            "{event:?}"
        );
        assert!(events.try_recv().is_err(), "the next key was lost");
        keyed.client.input(&session, generation, b"END\r").unwrap();
        keyed.eventually_shows("PFaEND");
        assert_eq!(wire.client_id(), id);
        assert!(control.last_failure.is_none());
        wire.close();
        let lost = mirror.type_key(keyed.key("q", ""));
        send_key(&mut control, &link, &mirror.inner, lost);
        let event = events.try_recv().unwrap();
        assert!(
            matches!(&event, GhosttyUiEvent::InputRejected(message) if message.contains("input not resent")),
            "{event:?}"
        );
        assert!(control.client.is_none());
    }

    #[test]
    fn an_older_host_without_clear_or_reset_yields_a_notice_and_no_program_input() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<String>::new());
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_string()),
                args,
                cwd: Some(std::env::temp_dir().display().to_string()),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();

        let (host_attachment, _payload) = test_attachment(&endpoint, &hello, &created);
        let (mirror, _pending, mut events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = HostControl::new(&host_attachment, Weak::new());

        control.apply_terminal_command(
            &mirror.inner,
            &link,
            method_not_found,
            HOST_HISTORY_NOT_CLEARED,
        );

        match events_rx.try_recv() {
            Ok(GhosttyUiEvent::HostNotice(message)) => {
                assert_eq!(message, HOST_HISTORY_NOT_CLEARED);
            }
            other => panic!("expected a host notice, got {other:?}"),
        }
        host.stop(&session, None).expect("stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn a_pane_resize_right_after_a_reattach_sends_the_size_again() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::client::{Control, Opened, hello};
        use serde_json::json;

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).expect("checkpoint");
            (checkpoint.cols, checkpoint.rows)
        };
        let (attachment, _stream) = test_attachment(&endpoint, &greeting, &created);
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = HostControl::new(&attachment, Weak::new());
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Attach)
        ));
        assert_eq!(
            grid(),
            (80, 24),
            "a view that was never laid out sends no size when it attaches"
        );
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        assert_eq!(grid(), (90, 27));

        let Opened::Welcome(mut other) =
            Control::open(&endpoint, &hello(1, 1, None), Duration::from_secs(10))
                .expect("another control connection")
        else {
            panic!("no welcome")
        };
        let issued = other
            .call("data.connect", json!({"session": session}))
            .expect("a ticket");
        let ticket = data_stream::Ticket::decode(issued["payload"]["ticket"].as_str().unwrap())
            .expect("a ticket");
        let _other_stream = data_stream::DataStream::hello(
            &endpoint,
            data_stream::TERMINAL_SUBPROTOCOL,
            ticket,
            Duration::from_secs(10),
        )
        .expect("another data stream");
        other
            .call(
                "terminal.resize",
                json!({"session": session, "cols": 84, "rows": 24}),
            )
            .expect("the other size");
        assert_eq!(grid(), (84, 24));

        link.resize_after_reconnect.store(true, Ordering::Release);
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        assert_eq!(
            grid(),
            (90, 27),
            "a pane resize right after a reattach sends the view's size again"
        );

        drop(control);
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    struct Tap {
        reader: Mutex<paneflow_wire::transport::RecvHalf>,
        writer: Mutex<paneflow_wire::transport::SendHalf>,
        peer: paneflow_wire::Peer,
        swallow: Arc<std::sync::atomic::AtomicBool>,
        refuse_hello: Arc<std::sync::atomic::AtomicBool>,
        hellos: Arc<std::sync::atomic::AtomicUsize>,
        sent: Arc<TapCounts>,
    }

    #[derive(Default)]
    struct TapCounts {
        busy_own: std::sync::atomic::AtomicBool,
        lose_answers: std::sync::atomic::AtomicBool,
        full_input_queue: std::sync::atomic::AtomicBool,
        hold_own: std::sync::atomic::AtomicBool,
        program_replaced: std::sync::atomic::AtomicBool,
        meant_for: Mutex<Vec<(String, serde_json::Value)>>,
        held: Mutex<Option<serde_json::Value>>,
        owns: std::sync::atomic::AtomicUsize,
        resizes: std::sync::atomic::AtomicUsize,
        asked: std::sync::atomic::AtomicUsize,
        answers: Mutex<std::collections::VecDeque<u8>>,
    }

    impl TapCounts {
        fn answer(&self, message: &serde_json::Value) {
            self.answers
                .lock()
                .unwrap()
                .extend(server_text_frame(&message.to_string()));
        }
    }

    fn server_text_frame(text: &str) -> Vec<u8> {
        let bytes = text.as_bytes();
        let mut frame = vec![0x81];
        match u16::try_from(bytes.len()) {
            Ok(short) if short < 126 => frame.push(u8::try_from(short).unwrap_or(0)),
            Ok(medium) => {
                frame.push(126);
                frame.extend_from_slice(&medium.to_be_bytes());
            }
            Err(_) => panic!("an injected answer fits one frame"),
        }
        frame.extend_from_slice(bytes);
        frame
    }

    impl paneflow_wire::transport::RemoteStream for Tap {
        fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            let deadline = Instant::now() + timeout;
            loop {
                {
                    let mut answers = self.sent.answers.lock().unwrap();
                    if !answers.is_empty() {
                        let count = buffer.len().min(answers.len());
                        for (slot, byte) in buffer.iter_mut().zip(answers.drain(..count)) {
                            *slot = byte;
                        }
                        return Ok(count);
                    }
                }
                let slice = deadline.min(Instant::now() + Duration::from_millis(20));
                match self.reader.lock().unwrap().recv(buffer, slice) {
                    Err(error)
                        if paneflow_wire::transport::is_timeout(&error)
                            && Instant::now() < deadline => {}
                    Ok(_) if self.sent.lose_answers.load(Ordering::Acquire) => {}
                    read => return read,
                }
            }
        }

        fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
            let (at, data) = crate::test_server::frame_content(payload);
            let request = serde_json::from_slice::<serde_json::Value>(&data).ok();
            let method = request
                .as_ref()
                .and_then(|request| request["method"].as_str())
                .unwrap_or_default();
            if method == "host.hello" {
                self.sent.asked.fetch_add(1, Ordering::Relaxed);
            }
            if self.swallow.load(Ordering::Acquire) {
                return Ok(());
            }
            if matches!(method, "client.keys" | "session.input" | "surface.event")
                && self.sent.program_replaced.load(Ordering::Acquire)
                && let Some(request) = &request
            {
                let asked = &request["payload"];
                let meant_for = match method {
                    "session.input" => &asked["remote_generation"],
                    _ => &asked["attachment"]["remote_generation"],
                };
                let seen = (method.to_owned(), meant_for.clone());
                self.sent.meant_for.lock().unwrap().push(seen);
                self.sent.answer(&serde_json::json!({
                    "type": "response",
                    "id": request["id"],
                    "error": {"code": "conflict", "message": "the program has ended",
                              "data": {"reason": "program_replaced"}},
                }));
                return Ok(());
            }
            if matches!(method, "client.key" | "client.keys")
                && self.sent.full_input_queue.load(Ordering::Acquire)
            {
                self.sent.answer(&serde_json::json!({
                    "type": "response",
                    "id": request.as_ref().map(|request| request["id"].clone()),
                    "error": {
                        "code": "internal",
                        "message": "pty error: the child is not reading its input; the input queue is full",
                    },
                }));
                return Ok(());
            }
            if method == "surface.own" {
                self.sent.owns.fetch_add(1, Ordering::Relaxed);
                let id = request
                    .as_ref()
                    .map_or(serde_json::Value::Null, |request| request["id"].clone());
                if self.sent.hold_own.swap(false, Ordering::AcqRel) {
                    *self.sent.held.lock().unwrap() = Some(id);
                    return Ok(());
                }
                if self.sent.busy_own.load(Ordering::Acquire) {
                    self.sent.answer(&serde_json::json!({
                        "type": "response",
                        "id": id,
                        "error": {"code": "refused", "message": "busy", "data": {"reason": "busy"}},
                    }));
                    return Ok(());
                }
            }
            if method.ends_with(".resize") {
                self.sent.resizes.fetch_add(1, Ordering::Relaxed);
            }
            let hello = data.windows(10).position(|window| window == b"host.hello");
            let Some(found) = hello.filter(|_| self.refuse_hello.load(Ordering::Acquire)) else {
                return self.writer.lock().unwrap().send_all(payload, timeout);
            };
            self.hellos.fetch_add(1, Ordering::Relaxed);
            let mut renamed = payload.to_vec();
            renamed[at + found + 9] ^= b'o' ^ b'x';
            self.writer.lock().unwrap().send_all(&renamed, timeout)
        }

        fn break_off(&self) {
            self.peer.break_off();
        }
    }

    struct TappedHost {
        _home: tempfile::TempDir,
        host: Arc<paneflow_host::SessionHost>,
        server: Option<paneflow_host::server::ServerHandle>,
        session: paneflow_config::schema::SessionId,
        attachment: HostAttachment,
        swallow: Arc<std::sync::atomic::AtomicBool>,
        refuse_hello: Arc<std::sync::atomic::AtomicBool>,
        hellos: Arc<std::sync::atomic::AtomicUsize>,
        sent: Arc<TapCounts>,
    }

    impl TappedHost {
        fn open() -> Self {
            use paneflow_host::server::ServerHandle;
            use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
            use paneflow_wire::link::LinkHello;
            use std::sync::atomic::{AtomicBool, AtomicUsize};

            let home = tempfile::tempdir().expect("host home");
            let endpoint = attached_host_endpoint(home.path());
            let host = SessionHost::open(
                home.path(),
                &endpoint,
                paneflow_host::HostTimings::default(),
            )
            .expect("session host");
            let server =
                ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
            let greeting = ClientHello::local("paneflow-desktop-test");
            let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
            #[cfg(windows)]
            let shell = "cmd.exe";
            #[cfg(unix)]
            let shell = "/bin/sh";
            let created = client
                .create(&CreateSession {
                    shell: Some(shell.to_owned()),
                    cwd: Some(home.path().display().to_string()),
                    cols: Some(80),
                    rows: Some(24),
                    ..CreateSession::default()
                })
                .expect("hosted session");
            let swallow = Arc::new(AtomicBool::new(false));
            let refuse_hello = Arc::new(AtomicBool::new(false));
            let hellos = Arc::new(AtomicUsize::new(0));
            let sent = Arc::new(TapCounts::default());
            let tunnel = {
                let (path, swallow, refuse_hello, hellos, sent) = (
                    endpoint.clone(),
                    Arc::clone(&swallow),
                    Arc::clone(&refuse_hello),
                    Arc::clone(&hellos),
                    Arc::clone(&sent),
                );
                paneflow_wire::Endpoint::remote("lab", move |timeout| {
                    let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                    let peer = duplex.peer();
                    let (reader, writer) = duplex.split();
                    Ok(Tap {
                        reader: Mutex::new(reader),
                        writer: Mutex::new(writer),
                        peer,
                        swallow: Arc::clone(&swallow),
                        refuse_hello: Arc::clone(&refuse_hello),
                        hellos: Arc::clone(&hellos),
                        sent: Arc::clone(&sent),
                    })
                })
                .expect("a remote endpoint")
            };
            let link = Link::open(
                tunnel,
                LinkHello::new(
                    crate::control_link::APP_KIND,
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                ),
                |_, _| {},
            )
            .expect("a link through the tap");
            let attachment = HostAttachment {
                route: crate::terminal::host_link::HostRoute::Remote(link),
                hello: greeting,
                session: created.manifest.session.clone(),
                generation: created.manifest.generation,
                host_instance: created.manifest.host_instance.clone(),
            };
            Self {
                _home: home,
                host,
                server: Some(server),
                session: created.manifest.session,
                attachment,
                swallow,
                refuse_hello,
                hellos,
                sent,
            }
        }

        fn control(&self, timings: &RuntimeTimings) -> HostControl {
            HostControl::new(&self.attachment, Weak::new()).timed(timings)
        }
    }

    impl Drop for TappedHost {
        fn drop(&mut self) {
            self.swallow.store(false, Ordering::Release);
            let _ = self.host.stop(&self.session, None);
            if let Some(server) = self.server.take() {
                let _ = server.stop();
            }
        }
    }

    struct CuttableHost {
        _home: tempfile::TempDir,
        host: Arc<paneflow_host::SessionHost>,
        server: Option<paneflow_host::server::ServerHandle>,
        endpoint: std::path::PathBuf,
        attachment: HostAttachment,
        view_link: Link,
        view: GhosttySession,
        events: UnboundedReceiver<GhosttyUiEvent>,
        connections: Arc<Mutex<Vec<paneflow_wire::Peer>>>,
        offline: Arc<AtomicBool>,
    }

    impl CuttableHost {
        fn with_a_pane_never_laid_out(timings: RuntimeTimings) -> Self {
            use paneflow_host::server::ServerHandle;
            use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
            use paneflow_wire::link::LinkHello;
            use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};

            struct Wire {
                reader: Mutex<RecvHalf>,
                writer: Mutex<SendHalf>,
                peer: paneflow_wire::Peer,
            }

            impl RemoteStream for Wire {
                fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
                    self.reader
                        .lock()
                        .unwrap()
                        .recv(buffer, Instant::now() + timeout)
                }

                fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
                    self.writer.lock().unwrap().send_all(payload, timeout)
                }

                fn break_off(&self) {
                    self.peer.break_off();
                }
            }

            let home = tempfile::tempdir().unwrap();
            let endpoint = attached_host_endpoint(home.path());
            let host = SessionHost::open(
                home.path(),
                &endpoint,
                paneflow_host::HostTimings::default(),
            )
            .unwrap();
            let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
            let hello = ClientHello::local("paneflow-desktop-test");
            let created = HostClient::connect(&endpoint, &hello)
                .unwrap()
                .create(&CreateSession {
                    shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.to_owned()),
                    cwd: Some(home.path().display().to_string()),
                    cols: Some(80),
                    rows: Some(24),
                    ..CreateSession::default()
                })
                .unwrap();
            let connections = Arc::new(Mutex::new(Vec::new()));
            let offline = Arc::new(AtomicBool::new(false));
            let (path, opened, down) = (
                endpoint.clone(),
                Arc::clone(&connections),
                Arc::clone(&offline),
            );
            let cuttable = paneflow_wire::Endpoint::remote("lab", move |timeout| {
                if down.load(Ordering::Acquire) {
                    return Err(std::io::Error::other("the network is down"));
                }
                let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                let peer = duplex.peer();
                opened.lock().unwrap().push(peer.clone());
                let (reader, writer) = duplex.split();
                Ok(Wire {
                    reader: Mutex::new(reader),
                    writer: Mutex::new(writer),
                    peer,
                })
            })
            .unwrap();
            let view_link = Link::open(
                cuttable,
                LinkHello::new(
                    crate::control_link::APP_KIND,
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                ),
                |_, _| {},
            )
            .unwrap();
            let attachment = HostAttachment {
                route: crate::terminal::host_link::HostRoute::Remote(view_link.clone()),
                hello,
                session: created.manifest.session.clone(),
                generation: created.manifest.generation,
                host_instance: created.manifest.host_instance.clone(),
            };
            let stream = attachment.route.open_stream(&attachment.session).unwrap();
            let (view, pending, events) =
                GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
            view.start_attached(pending.with_timings(timings), attachment.clone(), stream)
                .unwrap();
            view.promote();
            Self {
                _home: home,
                host,
                server: Some(server),
                endpoint,
                attachment,
                view_link,
                view,
                events,
                connections,
                offline,
            }
        }

        fn cut_the_stream(&mut self) {
            self.offline.store(true, Ordering::Release);
            for data in &self.connections.lock().unwrap()[1..] {
                data.break_off();
            }
            self.wait_for_state(&HostLinkState::Reconnecting);
        }

        fn cut_the_control_link(&self) {
            self.offline.store(true, Ordering::Release);
            self.connections.lock().unwrap()[0].break_off();
            eventually("the control link never noticed the cut", || {
                !self.view_link.is_connected()
            });
        }

        fn bring_the_network_back(&self) {
            self.offline.store(false, Ordering::Release);
        }

        fn wait_for_state(&mut self, wanted: &HostLinkState) {
            let events = &mut self.events;
            eventually_or_else(
                || format!("the pane never showed {wanted:?}"),
                || {
                    std::iter::from_fn(|| events.try_recv().ok()).any(
                        |event| matches!(event, GhosttyUiEvent::HostLink(state) if state == *wanted),
                    )
                },
            );
        }

        fn program_grid(&self) -> (u16, u16) {
            let checkpoint = self
                .host
                .checkpoint(&self.attachment.session, None)
                .unwrap();
            (checkpoint.cols, checkpoint.rows)
        }

        fn drawn_grid(&self, size: TerminalWindowSize) -> (usize, usize) {
            let (content, _) = self.view.render_content(size, 0, 30, false);
            (content.cols, content.rows)
        }

        fn wait_for_the_size(&self, size: TerminalWindowSize) {
            let program = (
                u16::try_from(size.cols).unwrap(),
                u16::try_from(size.rows).unwrap(),
            );
            eventually_or_else(
                || {
                    format!(
                        "the program has {:?} and the pane draws {:?} instead of {program:?}",
                        self.program_grid(),
                        self.drawn_grid(size)
                    )
                },
                || {
                    self.program_grid() == program
                        && self.drawn_grid(size) == (size.cols, size.rows)
                },
            );
        }
    }

    impl Drop for CuttableHost {
        fn drop(&mut self) {
            self.view.shutdown();
            self.view_link.close();
            let _ = self.host.stop(&self.attachment.session, None);
            if let Some(server) = self.server.take() {
                let _ = server.stop();
            }
        }
    }

    fn quick_reconnects() -> RuntimeTimings {
        RuntimeTimings {
            first_reconnect_delay: Duration::from_millis(10),
            longest_reconnect_delay: Duration::from_millis(50),
            control_retry: Duration::from_millis(50),
            ..RuntimeTimings::default()
        }
    }

    use paneflow_api::methods::hosts::Host;

    type OpenLink<'a> = dyn FnMut(paneflow_wire::Endpoint) -> Result<Link, String> + 'a;

    struct Crowd {
        home: tempfile::TempDir,
        server: crate::test_server::TestServer,
        host: std::cell::RefCell<crate::app::layout_bridge::sync::DialedHost>,
        attachment: HostAttachment,
        panes: Vec<(GhosttySession, UnboundedReceiver<GhosttyUiEvent>)>,
    }

    fn quick_to_notice_a_silent_path() -> paneflow_wire::SilenceLimits {
        paneflow_wire::SilenceLimits {
            ping_after: Duration::from_secs(1),
            probe_after: Duration::from_secs(2),
            path: Duration::from_secs(5),
            ..paneflow_wire::SilenceLimits::default()
        }
    }

    fn dialed_as_the_window_does(
        home: std::path::PathBuf,
    ) -> impl Fn(&Host, &mut OpenLink<'_>) -> Result<Link, String> {
        move |host: &Host, open: &mut OpenLink<'_>| {
            let unattended = paneflow_host::ssh::Questions::unattended();
            paneflow_host::remote::connect(host, &home, &unattended, open).map(|(link, _, _)| link)
        }
    }

    impl Crowd {
        fn open<D>(
            count: usize,
            config: &serde_json::Value,
            host: impl FnOnce(&crate::test_server::TestServer) -> (Host, D),
        ) -> Self
        where
            D: Fn(&Host, &mut OpenLink<'_>) -> Result<Link, String> + Send + Sync + 'static,
        {
            Self::open_with(quick_to_notice_a_silent_path(), count, config, host)
        }

        fn of_a_paired_device(
            limits: paneflow_wire::SilenceLimits,
            count: usize,
        ) -> (Self, crate::test_server::Network, tempfile::TempDir) {
            use crate::test_server::{Network, pair_through, pairing_address};

            let laptop = tempfile::tempdir().unwrap();
            let address = pairing_address();
            let network = Network::to(address);
            let config =
                serde_json::json!({"server": {"pairing": {"listen": [address.to_string()]}}});
            let crowd = Self::open_with(limits, count, &config, |server| {
                let entry = pair_through(&network, server, laptop.path()).0;
                (
                    network.saved_as_a_host(&entry),
                    dialed_as_the_window_does(laptop.path().to_owned()),
                )
            });
            (crowd, network, laptop)
        }

        fn of_a_direct_address(
            limits: paneflow_wire::SilenceLimits,
            count: usize,
        ) -> (Self, crate::test_server::Network, tempfile::TempDir) {
            use crate::test_server::{Network, pairing_address};

            let laptop = tempfile::tempdir().unwrap();
            let address = pairing_address();
            let network = Network::to(address);
            let config = serde_json::json!({
                "server": {"listen": [format!("tcp://{address}")], "allow_anonymous": true}
            });
            let crowd = Self::open_with(limits, count, &config, |_| {
                (
                    network.saved_as_a_direct_address("studio"),
                    dialed_as_the_window_does(laptop.path().to_owned()),
                )
            });
            (crowd, network, laptop)
        }

        fn open_with<D>(
            limits: paneflow_wire::SilenceLimits,
            count: usize,
            config: &serde_json::Value,
            host: impl FnOnce(&crate::test_server::TestServer) -> (Host, D),
        ) -> Self
        where
            D: Fn(&Host, &mut OpenLink<'_>) -> Result<Link, String> + Send + Sync + 'static,
        {
            use paneflow_host::{ClientHello, CreateSession, HostClient};

            let home = tempfile::tempdir().unwrap();
            std::fs::write(home.path().join("paneflow.json"), config.to_string()).unwrap();
            let server = if config["server"]["listen"].is_null() {
                crate::test_server::TestServer::start(home.path())
            } else {
                crate::test_server::TestServer::start_with_its_listeners(home.path())
            };
            let hello = ClientHello::local("paneflow-desktop-test");
            let created = HostClient::connect(&server.endpoint, &hello)
                .unwrap()
                .create(&CreateSession {
                    shell: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.to_owned()),
                    cwd: Some(home.path().display().to_string()),
                    cols: Some(80),
                    rows: Some(24),
                    ..CreateSession::default()
                })
                .unwrap();
            let (saved, dial) = host(&server);
            let mut host =
                crate::app::layout_bridge::sync::DialedHost::connect(saved, move |saved, open| {
                    dial(&saved, &mut |endpoint| {
                        open(endpoint.with_silence_limits(limits))
                    })
                });
            let mut link = None;
            eventually("the host is connected", || {
                link = host.live_link();
                link.is_some()
            });
            let link = link.unwrap();
            let attachment = HostAttachment {
                route: crate::terminal::host_link::HostRoute::Remote(link.clone()),
                hello,
                session: created.manifest.session.clone(),
                generation: created.manifest.generation,
                host_instance: created.manifest.host_instance.clone(),
            };
            let panes = (0..count)
                .map(|_| {
                    let stream = attachment.route.open_stream(&attachment.session).unwrap();
                    let (view, pending, events) =
                        GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
                    view.start_attached(
                        pending.with_timings(quick_reconnects()),
                        attachment.clone(),
                        stream,
                    )
                    .unwrap();
                    view.promote();
                    (view, events)
                })
                .collect();
            Self {
                home,
                server,
                host: host.into(),
                attachment,
                panes,
            }
        }

        fn control_link(&self) -> Option<Link> {
            self.host.borrow_mut().live_link()
        }

        fn is_connected(&self) -> bool {
            self.control_link().is_some()
        }

        fn print(&self, marker: &str) {
            self.server
                .host()
                .input(
                    &self.attachment.session,
                    None,
                    format!("echo {marker}\r").into(),
                )
                .unwrap();
        }

        fn showing(&self, marker: &str) -> usize {
            self.is_connected();
            self.panes
                .iter()
                .filter(|(view, _)| shown_by(view).matches(marker).count() >= 2)
                .count()
        }

        fn wait_until_all_show(&self, marker: &str) {
            eventually_or_else(
                || format!("only {} panes show {marker}", self.showing(marker)),
                || self.showing(marker) == self.panes.len(),
            );
        }

        fn wait_until_all_reconnect(&mut self) {
            for (_, events) in &mut self.panes {
                eventually("every pane shows that its connection was lost", || {
                    self.host.borrow_mut().live_link();
                    std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
                        matches!(event, GhosttyUiEvent::HostLink(HostLinkState::Reconnecting))
                    })
                });
            }
        }

        fn leave_after_showing_once(self, markers: &[&str]) {
            for (view, _) in &self.panes {
                let text = shown_by(view);
                for marker in markers {
                    assert_eq!(text.matches(marker).count(), 2, "{text}");
                }
            }
            for (view, _) in &self.panes {
                view.shutdown();
            }
            drop(self.panes);
            drop(self.host);
            let _ = self.server.host().stop(&self.attachment.session, None);
            drop(self.attachment);
            self.server.stop();
            drop(self.home);
        }
    }

    fn a_host_through(
        relay: &Arc<crate::test_server::Relay>,
        server: &crate::test_server::TestServer,
    ) -> (
        Host,
        impl Fn(&Host, &mut OpenLink<'_>) -> Result<Link, String> + use<>,
    ) {
        let (relay, server) = (Arc::clone(relay), server.endpoint.clone());
        let saved = Host {
            id: "lab".into(),
            label: "Lab".into(),
            endpoints: vec!["ssh://lab".into()],
            ..Default::default()
        };
        (saved, move |_: &Host, open: &mut OpenLink<'_>| {
            open(relay.to("lab", &server, paneflow_wire::SilenceLimits::default()))
        })
    }

    #[test]
    fn a_paired_device_gets_every_pane_back_twice_from_a_server_that_missed_the_cut() {
        let _accounting = checkpoint_accounting_lock();
        let (mut crowd, network, _laptop) =
            Crowd::of_a_paired_device(quick_to_notice_a_silent_path(), 70);
        for marker in ["first-cut", "second-cut"] {
            network.go_silent();
            crowd.print(marker);
            crowd.wait_until_all_reconnect();
            network.speak_again();
            crowd.wait_until_all_show(marker);
        }
        crowd.print("afterwards");
        crowd.wait_until_all_show("afterwards");
        crowd.leave_after_showing_once(&["first-cut", "second-cut", "afterwards"]);
        network.cut();
    }

    fn quick_to_give_up_an_unanswered_ping() -> paneflow_wire::SilenceLimits {
        paneflow_wire::SilenceLimits {
            unanswered: Duration::from_secs(3),
            ..quick_to_notice_a_silent_path()
        }
    }

    fn panes_come_back_after_short_cuts_that_kill_open_connections(
        (mut crowd, network, _laptop): (Crowd, crate::test_server::Network, tempfile::TempDir),
    ) {
        let idle_for_longer_than_the_patience = Duration::from_secs(9);
        for marker in ["first-cut", "second-cut"] {
            for (_, events) in &mut crowd.panes {
                while events.try_recv().is_ok() {}
            }
            std::thread::sleep(idle_for_longer_than_the_patience);
            for (_, events) in &mut crowd.panes {
                let cut = std::iter::from_fn(|| events.try_recv().ok())
                    .find(|event| matches!(event, GhosttyUiEvent::HostLink(_)));
                assert!(cut.is_none(), "an idle healthy pane was cut: {cut:?}");
            }
            let killed = crowd.control_link().expect("an idle healthy control link");

            network.kill_open_connections_silently();
            crowd.print(marker);
            crowd.wait_until_all_reconnect();
            crowd.wait_until_all_show(marker);
            eventually("the killed control link is replaced", || {
                killed.is_closed() && crowd.control_link().is_some_and(|link| !link.is_closed())
            });
        }
        crowd.print("afterwards");
        crowd.wait_until_all_show("afterwards");
        crowd.leave_after_showing_once(&["first-cut", "second-cut", "afterwards"]);
        network.cut();
    }

    #[test]
    fn a_paired_device_gets_its_panes_back_after_a_short_cut_that_kills_open_connections() {
        let _accounting = checkpoint_accounting_lock();
        panes_come_back_after_short_cuts_that_kill_open_connections(Crowd::of_a_paired_device(
            quick_to_give_up_an_unanswered_ping(),
            10,
        ));
    }

    #[test]
    fn a_direct_address_gives_its_panes_back_after_a_short_cut_that_kills_open_connections() {
        let _accounting = checkpoint_accounting_lock();
        panes_come_back_after_short_cuts_that_kill_open_connections(Crowd::of_a_direct_address(
            quick_to_give_up_an_unanswered_ping(),
            10,
        ));
    }

    fn panes_cut_again_before_their_control_link_is_back(
        hold_back: impl Fn(&crate::test_server::Relay) -> &AtomicBool,
    ) {
        let _accounting = checkpoint_accounting_lock();
        let relay = Arc::new(crate::test_server::Relay::default());
        let mut crowd = Crowd::open(10, &serde_json::json!({}), |server| {
            a_host_through(&relay, server)
        });
        let held_back = hold_back(&relay);
        held_back.store(true, Ordering::Release);
        let cuts = ["first-cut", "second-cut", "third-cut"];
        for marker in cuts {
            relay.mute.store(true, Ordering::Release);
            crowd.print(marker);
            crowd.wait_until_all_reconnect();
            relay.mute.store(false, Ordering::Release);
            crowd.wait_until_all_show(marker);
            assert!(!crowd.is_connected());
        }
        held_back.store(false, Ordering::Release);
        eventually("the control link is back", || crowd.is_connected());
        crowd.print("afterwards");
        crowd.wait_until_all_show("afterwards");
        crowd.leave_after_showing_once(&[cuts[0], cuts[1], cuts[2], "afterwards"]);
    }

    #[test]
    fn a_second_cut_between_two_attempts_to_reopen_the_control_link_shows_in_the_panes() {
        panes_cut_again_before_their_control_link_is_back(|relay| &relay.drops_new_control_links);
    }

    #[test]
    fn a_second_cut_while_the_control_link_waits_for_an_answer_shows_in_the_panes() {
        panes_cut_again_before_their_control_link_is_back(|relay| &relay.ignores_new_control_links);
    }

    #[test]
    fn more_panes_than_an_older_server_has_room_for_twice_all_come_back() {
        use crate::test_server::Relay;

        let _accounting = checkpoint_accounting_lock();
        let relay = Arc::new(Relay::default());
        relay
            .server_refuses_a_held_stream
            .store(true, Ordering::Release);
        let mut crowd = Crowd::open(70, &serde_json::json!({}), |server| {
            a_host_through(&relay, server)
        });
        relay.mute.store(true, Ordering::Release);
        crowd.print("meanwhile");
        crowd.wait_until_all_reconnect();
        relay.mute.store(false, Ordering::Release);
        eventually("the panes the server has room for come back", || {
            crowd.showing("meanwhile") > crowd.panes.len() / 2
        });
        assert!(
            crowd.showing("meanwhile") < crowd.panes.len(),
            "the server had room for every pane twice"
        );
        relay.tell_the_server_who_hung_up();
        crowd.wait_until_all_show("meanwhile");
        crowd.print("afterwards");
        crowd.wait_until_all_show("afterwards");
        crowd.leave_after_showing_once(&["meanwhile", "afterwards"]);
    }

    #[test]
    fn a_pane_gives_its_colors_with_its_first_size_and_again_after_a_cut() {
        let _accounting = checkpoint_accounting_lock();
        let mut pane = CuttableHost::with_a_pane_never_laid_out(quick_reconnects());
        let session = pane.attachment.session.clone();
        assert_eq!(pane.host.appearance_of(&session), None);
        let laid_out = TerminalWindowSize::new(101, 31, 8, 16);
        pane.view.resize(laid_out);
        let has_its_colors = |pane: &CuttableHost| {
            pane.host.appearance_of(&session) == Some(current_host_appearance())
        };
        eventually("the pane gives its colors", || has_its_colors(&pane));

        let mut other = current_host_appearance();
        other.background = [1, 2, 3];
        pane.host
            .set_appearance(&session, None, other)
            .expect("other colors");
        pane.cut_the_stream();
        pane.bring_the_network_back();
        eventually("the pane gives its colors again", || has_its_colors(&pane));
    }

    #[test]
    fn a_pane_first_laid_out_while_its_stream_is_cut_gives_its_program_that_size() {
        let _accounting = checkpoint_accounting_lock();
        let mut pane = CuttableHost::with_a_pane_never_laid_out(quick_reconnects());
        let laid_out = TerminalWindowSize::new(101, 31, 8, 16);
        pane.cut_the_stream();
        pane.view.resize(laid_out);
        pane.bring_the_network_back();
        pane.wait_for_the_size(laid_out);
    }

    #[test]
    fn a_pane_first_laid_out_during_a_cut_never_resizes_a_terminal_another_client_took() {
        let _accounting = checkpoint_accounting_lock();
        let mut pane = CuttableHost::with_a_pane_never_laid_out(quick_reconnects());
        let laid_out = TerminalWindowSize::new(101, 31, 8, 16);
        pane.cut_the_stream();
        let owner_link = Link::open(
            pane.endpoint.as_path(),
            paneflow_wire::link::LinkHello::new(
                crate::control_link::APP_KIND,
                crate::terminal::host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .unwrap();
        let route = crate::terminal::host_link::HostRoute::Remote(owner_link.clone());
        let owner_stream = route.open_stream(&pane.attachment.session).unwrap();
        assert!(
            route
                .client(&pane.attachment.hello)
                .unwrap()
                .take_ownership(
                    &pane.attachment.session,
                    pane.attachment.generation,
                    90,
                    27,
                    None,
                )
                .unwrap()
        );
        pane.view.resize(laid_out);
        let asked = pane.view_link.requests_sent();
        pane.bring_the_network_back();
        eventually("the pane never sent its size", || {
            pane.view_link.requests_sent() > asked
        });
        pane.view_link
            .call(
                "server.status",
                serde_json::json!({}),
                Duration::from_secs(30),
            )
            .unwrap();
        assert_eq!(pane.program_grid(), (90, 27), "the owner keeps its size");
        owner_stream.stream.close(CLOSE_STREAM_DONE);
        owner_link.close();
        pane.wait_for_the_size(laid_out);
    }

    #[test]
    fn a_pane_resized_while_its_control_link_is_down_sends_that_size_once_it_is_back() {
        let _accounting = checkpoint_accounting_lock();
        let mut pane = CuttableHost::with_a_pane_never_laid_out(RuntimeTimings {
            control_retry: Duration::from_secs(1),
            control_budget: Duration::from_millis(200),
            ..quick_reconnects()
        });
        let first = TerminalWindowSize::new(90, 28, 8, 16);
        pane.view.resize(first);
        pane.wait_for_the_size(first);
        pane.cut_the_control_link();
        let resized = TerminalWindowSize::new(101, 31, 8, 16);
        assert!(pane.view.write(b"lost\r".to_vec()).is_sent());
        pane.view.resize(resized);
        let events = &mut pane.events;
        eventually("the pane never noticed its server is out of reach", || {
            std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, GhosttyUiEvent::HostNotice(_)))
        });
        std::thread::sleep(Duration::from_millis(200));
        pane.bring_the_network_back();
        pane.wait_for_the_size(resized);
    }

    fn served_within(
        mut control: HostControl,
        link: Arc<HostLinkShared>,
        inner: Arc<SessionInner>,
        requests: Vec<ControlRequest>,
    ) -> Vec<Duration> {
        let (served, waits) = std::sync::mpsc::channel();
        let count = requests.len();
        let stopper = Arc::clone(&link);
        std::thread::spawn(move || {
            for request in requests {
                let started = Instant::now();
                control.serve(&link, &inner, request);
                let _ = served.send(started.elapsed());
            }
        });
        (0..count)
            .map(|_| {
                let waited = waits.recv_timeout(Duration::from_secs(30));
                if waited.is_err() {
                    stopper.stop.store(true, Ordering::Release);
                }
                waited.expect("the control thread serves every request")
            })
            .collect()
    }

    fn send_key(
        control: &mut HostControl,
        link: &HostLinkShared,
        inner: &SessionInner,
        key: TypedKey,
    ) {
        let run = vec![KeyToSend {
            key: QueuedKey::new(Box::new(key), Instant::now()),
            with_its_press: false,
        }];
        control.send_run(link, inner, run, &mut VecDeque::new());
    }

    fn key(letter: &str, mods: &str, action: &str) -> ClientKeyParams {
        serde_json::from_value(serde_json::json!({
            "workspace_id": 1, "surface_id": 1,
            "key": {"key": format!("key_{letter}"), "mods": mods, "consumed_mods": "",
                    "text": if mods.is_empty() { letter } else { "" },
                    "unshifted_codepoint": 0, "composing": false, "action": action}
        }))
        .unwrap()
    }

    #[test]
    fn a_full_queue_refuses_keys_and_still_takes_ctrl_c_and_releases() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let control = ControlLink::spawn(
            &tapped.attachment,
            Arc::clone(&link),
            Arc::clone(&pane.inner),
            &RuntimeTimings {
                control_budget: Duration::from_secs(60),
                ..RuntimeTimings::default()
            },
        )
        .expect("the control thread");
        tapped.sent.hold_own.store(true, Ordering::Release);
        control.claim(ClaimAct::Discrete);
        eventually("the click never asked for the terminal", || {
            tapped.sent.held.lock().unwrap().is_some()
        });
        let request = |letter: &str, mods: &str, action: &str| {
            let key = pane.type_key(key(letter, mods, action));
            ControlRequest::Key(Box::new(key), Instant::now())
        };
        for _ in 0..TYPED_KEY_SLOTS {
            control.enqueue_input(&pane.inner, request("a", "", "press"));
        }
        take_events(&mut state, &mut events);
        assert!(state.pending_host_notices.is_empty(), "every key has room");
        control.enqueue_input(&pane.inner, request("b", "", "press"));
        take_events(&mut state, &mut events);
        assert_eq!(state.pending_host_notices, [TYPING_LOST.not_sent]);
        assert!(control.queue(request("a", "", "release")).is_ok());
        assert!(control.queue(request("c", "ctrl", "press")).is_ok());
        assert!(control.queue(request("c", "", "press")).is_err());
        link.stop.store(true, Ordering::Release);
    }

    #[test]
    fn input_names_the_program_shown_when_it_was_typed_and_its_refusal_is_shown() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let control = ControlLink::spawn(
            &tapped.attachment,
            Arc::clone(&link),
            Arc::clone(&pane.inner),
            &RuntimeTimings::default(),
        )
        .expect("the control thread");
        tapped.sent.program_replaced.store(true, Ordering::Release);
        let paste: EventParams = serde_json::from_value(serde_json::json!({
            "workspace_id": 1, "surface_id": 1,
            "event": {"type": "paste", "payload": {"text": "pasted"}}
        }))
        .unwrap();
        type Typing<'a> = &'a dyn Fn() -> GhosttyInputSendResult;
        let typings: [(&str, &str, Typing<'_>); 3] = [
            ("client.keys", TYPING_LOST.not_sent, &|| {
                pane.write_key(pane.type_key(key("a", "", "press")))
            }),
            ("session.input", TYPING_LOST.not_sent, &|| {
                pane.write(b"b".to_vec())
            }),
            ("surface.event", PASTE_LOST.not_sent, &|| {
                pane.write_surface_event(paste.clone(), BottomReturn::NotNeeded)
            }),
        ];
        for (method, notice, typing) in typings {
            pane.inner.shows_the_remote_generation(Some(4));
            assert!(typing().is_sent(), "{method}");
            pane.inner.shows_the_remote_generation(Some(5));
            for message in pane.inner.mailbox.drain() {
                control.send_queued_input(&pane.inner, message);
            }
            eventually("the refusal was never shown", || {
                take_events(&mut state, &mut events);
                !state.pending_host_notices.is_empty()
            });
            assert_eq!(state.pending_host_notices, [notice], "{method}");
            state.pending_host_notices.clear();
            lock_losses_shown(&pane.inner).clear();
            lock_typing_gap(&pane.inner).close();
            let meant_for = std::mem::take(&mut *tapped.sent.meant_for.lock().unwrap());
            assert_eq!(meant_for, [(method.to_owned(), serde_json::json!(4))]);
        }
        link.stop.store(true, Ordering::Release);
    }

    fn typed(text: &str) -> ControlRequest {
        ControlRequest::Input(
            text.as_bytes().to_vec(),
            InputOrigin::Typed,
            Instant::now(),
            None,
        )
    }

    #[test]
    fn a_request_on_a_stalled_link_gives_up_within_its_budget_admit_included() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let (mirror, _pending, mut events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let budget = Duration::from_millis(400);
        let control = tapped.control(&RuntimeTimings {
            control_budget: budget,
            control_retry: Duration::from_millis(50),
            ..RuntimeTimings::default()
        });
        tapped.swallow.store(true, Ordering::Release);
        let waits = served_within(
            control,
            link,
            Arc::clone(&mirror.inner),
            vec![typed("first"), typed("second"), typed("third")],
        );
        assert!(
            waits[0] < Duration::from_millis(2500),
            "a request on a stalled link gives up within its budget, admit included: it waited {:?}",
            waits[0]
        );
        assert_eq!(
            tapped.sent.asked.load(Ordering::Relaxed),
            1,
            "once the lane gave up, the requests still queued are rejected without a new hello: {waits:?}"
        );
        let mut rejected = 0;
        let mut not_ready = false;
        while let Ok(event) = events.try_recv() {
            match event {
                GhosttyUiEvent::InputRejected(_) => rejected += 1,
                GhosttyUiEvent::ControlLane(false) => not_ready = true,
                _ => {}
            }
        }
        assert_eq!(rejected, 3, "every request is rejected, none is kept");
        assert!(not_ready, "the view shows it is not ready");
    }

    #[test]
    fn typed_input_that_is_refused_or_unconfirmed_is_shown_once_and_never_sent_twice() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let link = HostLinkShared::default();
        let mut control = tapped.control(&RuntimeTimings {
            control_budget: Duration::from_secs(2),
            control_retry: Duration::from_millis(50),
            ..RuntimeTimings::default()
        });
        let mut serve = |request| assert!(control.serve(&link, &pane.inner, request));

        serve(typed("NEVER_SENT\r"));
        serve(typed("NEVER_SENT\r"));
        take_events(&mut state, &mut events);
        assert_eq!(state.pending_host_notices, [TYPING_LOST.not_sent]);

        link.attached.store(true, Ordering::Release);
        lock_typing_gap(&pane.inner).close();
        serve(typed(&prints_once("PF_DELIVERED")));
        let text = || {
            tapped
                .host
                .text(&tapped.session)
                .map(|answer| answer.text)
                .unwrap_or_default()
        };
        eventually("the delivered command never ran", || {
            text().contains("PF_DELIVERED")
        });
        tapped.sent.lose_answers.store(true, Ordering::Release);
        serve(typed(&prints_once("PF_UNCONFIRMED")));
        tapped.sent.lose_answers.store(false, Ordering::Release);
        take_events(&mut state, &mut events);
        assert_eq!(
            state.pending_host_notices,
            [TYPING_IS_BACK, TYPING_LOST.unconfirmed]
        );
        eventually("the connection never came back", || {
            lock_typing_gap(&pane.inner).close();
            serve(typed(&prints_once("PF_AFTER")));
            text().contains("PF_AFTER")
        });
        eventually("the unconfirmed command never ran", || {
            text().contains("PF_UNCONFIRMED")
        });
        let text = text();
        assert!(!text.contains("NEVER_SENT"), "{text}");
        assert_eq!(text.matches("PF_UNCONFIRMED").count(), 1, "{text}");
    }

    #[test]
    fn input_lost_after_the_first_notice_left_the_screen_is_shown_again() {
        let _accounting = checkpoint_accounting_lock();
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let tapped = TappedHost::open();
        let link = HostLinkShared::default();
        let mut control = tapped.control(&RuntimeTimings::default());
        for expected in [1, 1, 2] {
            if expected == 2 {
                for (_, at) in lock_losses_shown(&pane.inner).iter_mut() {
                    *at = at
                        .checked_sub(LOSS_NOTICE_ON_SCREEN)
                        .expect("an earlier time");
                }
            }
            assert!(control.serve(&link, &pane.inner, typed("LOST\r")));
            take_events(&mut state, &mut events);
            assert_eq!(
                state.pending_host_notices,
                vec![TYPING_LOST.not_sent.to_owned(); expected]
            );
        }
    }

    #[test]
    fn input_a_remote_terminal_lost_is_shown_once_even_when_the_stream_was_opened_again() {
        let _accounting = checkpoint_accounting_lock();
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let inner = state.ghostty_session().inner.clone();
        let mut events = state.take_backend_events();
        let mut terminal = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 8, 16).expect("a size"),
            0,
            ghostty::TerminalAppearance::default(),
        )
        .expect("a mirror");
        let mut gate = PublishGate::new();
        let mut told = |state: &mut crate::terminal::pty_session::TerminalState| {
            take_events(state, &mut events);
            std::mem::take(&mut state.pending_host_notices)
        };

        start_from_lost_inputs(&inner, 3);
        assert!(
            told(&mut state).is_empty(),
            "a loss from before this window"
        );
        let lost = data_stream::StreamMessage::InputLost { number: 4 };
        apply_host_stream_message(&inner, &mut terminal, &mut gate, &lost);
        assert_eq!(told(&mut state), [TYPING_LOST.unconfirmed]);
        assert!(lock_typing_gap(&inner).is_open());
        start_from_lost_inputs(&inner, 4);
        assert!(told(&mut state).is_empty(), "the same loss, told again");
        lock_losses_shown(&inner).clear();
        start_from_lost_inputs(&inner, 5);
        assert_eq!(told(&mut state), [TYPING_LOST.unconfirmed]);
    }

    #[test]
    fn input_typed_after_a_full_queue_is_refused_until_the_typing_pauses() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let control = ControlLink::spawn(
            &tapped.attachment,
            Arc::clone(&link),
            Arc::clone(&pane.inner),
            &RuntimeTimings {
                control_budget: Duration::from_secs(60),
                ..RuntimeTimings::default()
            },
        )
        .expect("the control thread");
        let view = tapped.attachment.route.link().expect("the view's link");
        let next_held_take = || {
            let mut held = None;
            eventually("the click never asked for the terminal", || {
                held = tapped.sent.held.lock().unwrap().take();
                held.is_some()
            });
            held.unwrap()
        };
        let answer = |id: serde_json::Value| {
            tapped.sent.answer(&serde_json::json!({
                "type": "response",
                "id": id,
                "payload": {"owner": view.client_id()},
            }));
        };

        tapped.sent.hold_own.store(true, Ordering::Release);
        control.claim(ClaimAct::Discrete);
        let first = next_held_take();
        control.send_input(&pane.inner, b"q");
        control.claim(ClaimAct::Discrete);
        for _ in 2..CONTROL_REQUEST_SLOTS {
            control.send_input(&pane.inner, b"q");
        }
        take_events(&mut state, &mut events);
        assert!(state.pending_host_notices.is_empty(), "every key has room");
        control.send_input(&pane.inner, b"X");
        take_events(&mut state, &mut events);
        assert_eq!(state.pending_host_notices, [TYPING_LOST.not_sent]);

        tapped.sent.hold_own.store(true, Ordering::Release);
        answer(first);
        let second = next_held_take();
        control.send_input(&pane.inner, b"Y");
        answer(second);
        eventually("the queued keys never left", || {
            control.waiting.others.load(Ordering::Acquire) == 0
        });
        std::thread::sleep(TYPING_PAUSE);
        control.send_input(&pane.inner, b"Z");
        let text = || {
            let answer = tapped.host.text(&tapped.session);
            answer
                .map(|answer| answer.text.replace(['\r', '\n'], ""))
                .unwrap_or_default()
        };
        eventually("the key typed after the pause never came", || {
            text()
                .split_once("qq")
                .is_some_and(|(_, typed)| typed.contains('Z'))
        });
        let typed = "q".repeat(CONTROL_REQUEST_SLOTS - 1) + "Z";
        assert!(text().contains(&typed), "{}", text());
    }

    #[test]
    fn a_key_the_program_has_no_room_for_shows_that_it_was_refused() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let pane = state.ghostty_session();
        let mut events = state.take_backend_events();
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = tapped.control(&RuntimeTimings::default());
        tapped.sent.full_input_queue.store(true, Ordering::Release);
        let key = key("a", "", "press");
        send_key(&mut control, &link, &pane.inner, pane.type_key(key));
        take_events(&mut state, &mut events);
        assert_eq!(state.pending_host_notices, [TYPING_LOST.not_sent]);
        assert!(
            !clears_the_selection(&pane),
            "a key that did not arrive leaves the selection"
        );
    }

    #[test]
    fn end_leaves_the_history_at_once_when_the_server_is_out_of_reach() {
        let _accounting = checkpoint_accounting_lock();
        let mut tapped = TappedHost::open();
        let (mirror, _pending, mut events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let mut control = tapped.control(&RuntimeTimings {
            control_budget: Duration::from_secs(2),
            ..RuntimeTimings::default()
        });
        control.serve(&link, &mirror.inner, ControlRequest::Touch(Instant::now()));
        assert!(control.client.is_some());
        let route = tapped.attachment.route.link().unwrap();
        let _ = tapped.server.take().expect("a server").stop();
        eventually("the connection never went down", || !route.is_connected());

        let mut end = mirror.type_key(
            serde_json::from_value(serde_json::json!({
                "workspace_id": 1, "surface_id": 1, "shortcut_only": true,
                "key": {"key":"end","mods":"","consumed_mods":"","text":"",
                        "unshifted_codepoint":0,"composing":false,"action":"press"}
            }))
            .unwrap(),
        );
        end.bottom_return = BottomReturn::UnlessBound(UserScroll::default());
        control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Key(Box::new(end), Instant::now()),
        );
        let mut returned = false;
        while let Ok(event) = events.try_recv() {
            returned |= matches!(event, GhosttyUiEvent::ReturnToBottom(_));
        }
        assert!(returned);
        assert!(
            control.client.is_some() && !control.stalled,
            "End waited out a call to a server it cannot reach"
        );
    }

    #[test]
    fn a_held_key_the_program_saw_once_is_released_in_the_program() {
        use paneflow_api::client_key::{ClientKey, KeyAction};

        let key = |action| {
            let mut key: ClientKey = serde_json::from_value(serde_json::json!({
                "key":"key_a","mods":"","consumed_mods":"","text":"a",
                "unshifted_codepoint":0,"composing":false,"action":"press"
            }))
            .unwrap();
            key.action = action;
            key
        };
        for (held, stays_in_the_window) in [
            (vec![(KeyAction::Press, KeySeenBy::Window)], true),
            (vec![(KeyAction::Repeat, KeySeenBy::Window)], true),
            (vec![], false),
            (vec![(KeyAction::Press, KeySeenBy::Program)], false),
            (
                vec![
                    (KeyAction::Press, KeySeenBy::Program),
                    (KeyAction::Repeat, KeySeenBy::Window),
                ],
                false,
            ),
            (
                vec![
                    (KeyAction::Press, KeySeenBy::Window),
                    (KeyAction::Repeat, KeySeenBy::Program),
                    (KeyAction::Repeat, KeySeenBy::Window),
                ],
                false,
            ),
            (
                vec![
                    (KeyAction::Press, KeySeenBy::Program),
                    (KeyAction::Press, KeySeenBy::Window),
                ],
                false,
            ),
        ] {
            let mut keys = KeysDown::default();
            for (action, seen_by) in &held {
                keys.answered(&key(*action), *seen_by);
            }
            assert_eq!(
                keys.seen_by("key_a") == Some(KeySeenBy::Window),
                stays_in_the_window
            );
            keys.released("key_a");
            assert!(keys.seen_by("key_a").is_none());
        }
    }

    #[test]
    fn a_server_that_refuses_the_control_hello_sees_a_bounded_number_of_them() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let retry = Duration::from_millis(200);
        let budget = Duration::from_millis(1000);
        let control = tapped.control(&RuntimeTimings {
            control_retry: retry,
            control_budget: budget,
            ..RuntimeTimings::default()
        });
        tapped.refuse_hello.store(true, Ordering::Release);
        let started = Instant::now();
        served_within(
            control,
            link,
            Arc::clone(&mirror.inner),
            vec![typed("refused")],
        );
        let elapsed = started.elapsed();
        let hellos = tapped.hellos.load(Ordering::Relaxed);
        let bound = usize::try_from(elapsed.as_millis() / retry.as_millis()).unwrap_or(0) + 2;
        assert!(hellos >= 1, "the lane asks at least once");
        assert!(
            hellos <= bound,
            "a server that refuses the control hello sees a bounded number of them: {hellos} in {elapsed:?}"
        );
    }

    fn owned_by_the_view(tapped: &TappedHost) -> (Link, Watch) {
        let view_link = tapped.attachment.route.link().expect("the view's link");
        let heard = view_link.watch(
            SURFACE_OWNER_CHANGED,
            "session",
            serde_json::json!(tapped.session.as_str()),
        );
        (view_link, heard)
    }

    fn hears_the_view_take(view_link: &Link, heard: &Watch, what: &str) {
        let viewer = serde_json::json!(view_link.client_id());
        let deadline = Instant::now() + Duration::from_secs(15);
        while heard.take().is_none_or(|change| change["owner"] != viewer) {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_busy_refusal_of_a_take_leaves_the_next_click_free_to_take_the_terminal() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = tapped.control(&RuntimeTimings {
            control_budget: Duration::from_millis(500),
            ..RuntimeTimings::default()
        });
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        let (view_link, heard) = owned_by_the_view(&tapped);

        tapped.sent.busy_own.store(true, Ordering::Release);
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        assert!(
            tapped.sent.owns.load(Ordering::Relaxed) >= 1,
            "the click asked for the terminal"
        );
        tapped.sent.busy_own.store(false, Ordering::Release);
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        hears_the_view_take(
            &view_link,
            &heard,
            "a click after a busy refusal of a take takes the terminal",
        );
    }

    #[test]
    fn wheel_ticks_while_the_view_owns_send_no_take_and_no_resize() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = tapped.control(&RuntimeTimings::default());
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        let (view_link, heard) = owned_by_the_view(&tapped);
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        hears_the_view_take(&view_link, &heard, "the first click takes the terminal");

        tapped.sent.owns.store(0, Ordering::Release);
        tapped.sent.resizes.store(0, Ordering::Release);
        for _ in 0..20 {
            assert!(control.serve(&link, &mirror.inner, ControlRequest::Touch(Instant::now())));
        }
        assert_eq!(
            (
                tapped.sent.owns.load(Ordering::Relaxed),
                tapped.sent.resizes.load(Ordering::Relaxed)
            ),
            (0, 0),
            "wheel ticks while the view owns the terminal send no take and no resize"
        );
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        assert_eq!(
            (
                tapped.sent.owns.load(Ordering::Relaxed),
                tapped.sent.resizes.load(Ordering::Relaxed)
            ),
            (1, 0),
            "a click while the view owns the terminal sends one take and no resize"
        );
    }

    #[test]
    fn window_size_events_behind_a_slow_server_wait_as_one_take() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let control = ControlLink::spawn(
            &tapped.attachment,
            Arc::clone(&link),
            Arc::clone(&mirror.inner),
            &RuntimeTimings::default(),
        )
        .expect("the control thread");
        let (view_link, heard) = owned_by_the_view(&tapped);
        control
            .resize(ResizeCause::Pane)
            .expect("the first pane resize");
        control.claim(ClaimAct::Discrete);
        hears_the_view_take(&view_link, &heard, "the first click takes the terminal");

        tapped.sent.hold_own.store(true, Ordering::Release);
        control.claim(ClaimAct::WindowResize);
        let deadline = Instant::now() + Duration::from_secs(15);
        let held = loop {
            if let Some(id) = tapped.sent.held.lock().unwrap().take() {
                break id;
            }
            assert!(
                Instant::now() < deadline,
                "the first window size event never asked"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        tapped.sent.owns.store(0, Ordering::Release);
        tapped.sent.resizes.store(0, Ordering::Release);
        for _ in 0..CONTROL_REQUEST_SLOTS * 2 {
            control.claim(ClaimAct::WindowResize);
        }
        assert!(
            control.tx.try_send(ControlRequest::Release).is_ok(),
            "window size events behind a slow server leave room for the next key"
        );
        tapped.sent.answer(&serde_json::json!({
            "type": "response",
            "id": held,
            "payload": {"owner": view_link.client_id()},
        }));
        while Arc::strong_count(&link) > 1 {
            assert!(
                Instant::now() < deadline,
                "the control thread never reached its release"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            (
                tapped.sent.owns.load(Ordering::Relaxed),
                tapped.sent.resizes.load(Ordering::Relaxed)
            ),
            (1, 0),
            "the window size events that came behind a slow server ask once, for the last one"
        );
    }

    #[test]
    fn a_reattach_resize_after_a_spent_budget_still_reaches_the_host() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = TappedHost::open();
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the view's stream");
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = tapped.control(&RuntimeTimings::default());
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        let (view_link, heard) = owned_by_the_view(&tapped);
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        hears_the_view_take(&view_link, &heard, "the click takes the terminal");

        control.client = None;
        control.until = Some(Instant::now() - Duration::from_secs(1));
        mirror
            .inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested = TerminalWindowSize::new(101, 31, 8, 16);
        link.resize_after_reconnect.store(true, Ordering::Release);
        assert!(control.serve(&link, &mirror.inner, ControlRequest::ClearHistory));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let checkpoint = tapped
                .host
                .checkpoint(&tapped.session, None)
                .expect("a checkpoint");
            if (checkpoint.cols, checkpoint.rows) == (101, 31) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "a reattach resize after a spent budget still reaches the host: the grid is {}x{}",
                checkpoint.cols,
                checkpoint.rows
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_take_reply_after_a_newer_owner_change_never_leaves_a_shared_desk_held() {
        let _accounting = checkpoint_accounting_lock();
        let tapped = Arc::new(TappedHost::open());
        let _stream = tapped
            .attachment
            .route
            .open_stream(&tapped.session)
            .expect("the views' stream");
        let size = TerminalWindowSize::new(90, 27, 8, 16);
        let (first, _first_pending, _first_events) = GhosttySession::pending(size);
        let (second, _second_pending, _second_events) = GhosttySession::pending(size);
        let link = Arc::new(HostLinkShared::default());
        link.attached.store(true, Ordering::Release);
        let quick = RuntimeTimings {
            control_budget: Duration::from_millis(500),
            ..RuntimeTimings::default()
        };
        let mut viewing = tapped.control(&quick);
        let mut sharing = tapped.control(&quick);
        assert!(viewing.serve(
            &link,
            &first.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        assert!(sharing.serve(
            &link,
            &second.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        let (view_link, heard) = owned_by_the_view(&tapped);

        tapped.sent.hold_own.store(true, Ordering::Release);
        let taking = {
            let (link, inner) = (Arc::clone(&link), Arc::clone(&first.inner));
            std::thread::spawn(move || {
                assert!(viewing.serve(&link, &inner, ControlRequest::Claim(Instant::now())));
                viewing
            })
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        let held = loop {
            if let Some(id) = tapped.sent.held.lock().unwrap().take() {
                break id;
            }
            assert!(Instant::now() < deadline, "the first view never asked");
            std::thread::sleep(Duration::from_millis(5));
        };
        tapped.sent.answer(&serde_json::json!({
            "type": "event",
            "payload": {
                "type": SURFACE_OWNER_CHANGED,
                "payload": {
                    "session": tapped.session.as_str(),
                    "owner": "client:other",
                    "reason": "take",
                },
            },
        }));
        while heard
            .take()
            .is_none_or(|change| change["owner"] != serde_json::json!("client:other"))
        {
            assert!(Instant::now() < deadline, "the other take never arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
        tapped.sent.busy_own.store(true, Ordering::Release);
        assert!(sharing.serve(&link, &second.inner, ControlRequest::Claim(Instant::now())));
        tapped.sent.busy_own.store(false, Ordering::Release);
        tapped.sent.answer(&serde_json::json!({
            "type": "response",
            "id": held,
            "payload": {"owner": view_link.client_id()},
        }));
        let mut viewing = taking.join().expect("the first view's take");

        tapped.sent.owns.store(0, Ordering::Release);
        assert!(viewing.serve(&link, &first.inner, ControlRequest::Touch(Instant::now())));
        assert!(
            tapped.sent.owns.load(Ordering::Relaxed) >= 1,
            "a take reply read after a newer owner change never leaves a shared desk held: the next act took nothing"
        );
        drop((viewing, sharing));
    }

    #[test]
    fn a_take_queued_before_an_owner_change_arrives_still_takes_the_terminal() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::client::{Control, Opened, hello};
        use serde_json::json;

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let (attachment, _stream) = test_attachment(&endpoint, &greeting, &created);
        let (mirror, _pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(90, 27, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let mut control = HostControl::new(&attachment, Weak::new());
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        let seen = attachment.route.link().expect("the view's link").watch(
            SURFACE_OWNER_CHANGED,
            "session",
            json!(session.as_str()),
        );

        let Opened::Welcome(mut other) =
            Control::open(&endpoint, &hello(1, 1, None), Duration::from_secs(10))
                .expect("another control connection")
        else {
            panic!("no welcome")
        };
        let issued = other
            .call("data.connect", json!({"session": session}))
            .expect("a ticket");
        let ticket = data_stream::Ticket::decode(issued["payload"]["ticket"].as_str().unwrap())
            .expect("a ticket");
        let _other_stream = data_stream::DataStream::hello(
            &endpoint,
            data_stream::TERMINAL_SUBPROTOCOL,
            ticket,
            Duration::from_secs(10),
        )
        .expect("another data stream");
        let other_id = other.client_id().to_owned();
        let mut owner = |mode: &str| {
            other
                .call("surface.own", json!({"session": session, "mode": mode}))
                .expect("surface.own")["payload"]["owner"]
                .clone()
        };

        let queued = Instant::now();
        assert_eq!(owner("take"), json!(other_id));
        let deadline = Instant::now() + Duration::from_secs(30);
        while seen.take().is_none() {
            assert!(
                Instant::now() < deadline,
                "the view never heard the other take"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(queued)));
        assert_ne!(
            owner("request"),
            json!(other_id),
            "a take queued before an owner change arrives still takes the terminal: the last act wins"
        );

        let viewer = attachment
            .route
            .link()
            .expect("the view's link")
            .client_id();
        assert_eq!(owner("take"), json!(other_id));
        while seen
            .take()
            .is_none_or(|change| change["owner"] != json!(other_id))
        {
            assert!(
                Instant::now() < deadline,
                "the view never heard the second take"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let desk = control.desk.clone().expect("the view's desk");
        let _still_on_its_way = lock_desk(&desk).changes.take();
        assert!(control.serve(&link, &mirror.inner, ControlRequest::Claim(Instant::now())));
        assert_eq!(
            owner("request"),
            json!(viewer),
            "a click while another client's take is still on its way takes the terminal: the last act wins"
        );

        assert_eq!(owner("take"), json!(other_id));
        keep_owner_change_on_its_way(&session, &other_id, Duration::from_secs(30));
        let queued = QueuedWindowResize::unless_one_waits(&Arc::default())
            .expect("no window size event waits");
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::WindowResize(Instant::now(), queued)
        ));
        assert_eq!(
            owner("request"),
            json!(viewer),
            "a window size event that keeps the grid takes the terminal while another client's take is still on its way: the last act wins"
        );

        assert_eq!(owner("take"), json!(other_id));
        keep_owner_change_on_its_way(&session, &other_id, Duration::from_secs(30));
        assert_eq!(
            lock_desk(&desk).standing,
            Standing::Held,
            "the view still believes it owns the terminal"
        );
        mirror
            .inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested = TerminalWindowSize::new(101, 31, 8, 16);
        assert!(control.serve(
            &link,
            &mirror.inner,
            ControlRequest::Resize(ResizeCause::Pane)
        ));
        assert_eq!(
            owner("request"),
            json!(other_id),
            "a pane resize without a user act leaves the terminal to its owner, even while that owner's take is still on its way"
        );

        drop(control);
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    #[test]
    fn clearing_history_reaches_the_host_and_survives_a_reattach_and_the_final_output() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");
        #[cfg(windows)]
        let (shell, args, flood, after) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            "for /L %i in (1,1,60) do @echo SECRET_%i\r\n",
            "echo AFTER_^CLEAR\r\n",
        );
        #[cfg(unix)]
        let (shell, args, flood, after) = (
            "/bin/sh",
            Vec::<String>::new(),
            "i=1; while [ $i -le 60 ]; do echo SECRET_$i; i=$((i+1)); done\r\n",
            "echo AFTER_\"CLEAR\"\r\n",
        );
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_string()),
                args,
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, host_attachment, payload)
            .expect("attached mirror");
        mirror.promote();

        let wait_until = |what: &str, check: &mut dyn FnMut() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                if check() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("timed out waiting for {what}");
        };
        let mirrored = |mirror: &GhosttySession| {
            format!(
                "{}{}",
                mirror.extract_scrollback().unwrap_or_default(),
                mirror.screen_text().unwrap_or_default()
            )
        };

        assert!(mirror.write(flood.as_bytes().to_vec()).is_sent());
        wait_until("the flood in the mirror", &mut || {
            mirrored(&mirror).contains("SECRET_60")
        });
        mirror.clear_history();
        wait_until("the host to forget the history", &mut || {
            client
                .text(&session)
                .is_ok_and(|reply| !reply.text.contains("SECRET_"))
        });
        assert!(
            !mirrored(&mirror).contains("SECRET_"),
            "{}",
            mirrored(&mirror)
        );
        assert!(mirror.write(after.as_bytes().to_vec()).is_sent());
        wait_until("output after the clear", &mut || {
            mirrored(&mirror).contains("AFTER_CLEAR")
        });

        let (second, second_pending, _second_events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (second_attachment, second_payload) = test_attachment(&endpoint, &hello, &created);
        second
            .start_attached(second_pending, second_attachment, second_payload)
            .expect("second mirror");
        let restored = mirrored(&second);
        assert!(restored.contains("AFTER_CLEAR"), "{restored:?}");
        assert!(!restored.contains("SECRET_"), "{restored:?}");

        mirror.shutdown();
        second.shutdown();
        host.stop(&session, Some(generation)).expect("stop");
        let mut final_output = None;
        wait_until("the final output file", &mut || {
            final_output = paneflow_host::cold_text::read(home.path(), &session);
            final_output.is_some()
        });
        let final_output = final_output.unwrap_or_default();
        assert!(final_output.contains("AFTER_CLEAR"), "{final_output:?}");
        assert!(!final_output.contains("SECRET_"), "{final_output:?}");
        server.stop().expect("server stop");
    }

    #[test]
    fn two_attached_views_display_the_owner_grid_then_the_requested_grid() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::client::{Control, Opened, hello};
        use serde_json::json;
        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().unwrap();
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .unwrap();
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).unwrap();
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).unwrap();
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .unwrap();
        let session = created.manifest.session.clone();
        let Opened::Welcome(mut owner) =
            Control::open(&endpoint, &hello(1, 1, None), Duration::from_secs(10)).unwrap()
        else {
            panic!("no control connection")
        };
        let issued = owner
            .call("data.connect", json!({"session":session}))
            .unwrap();
        let ticket =
            data_stream::Ticket::decode(issued["payload"]["ticket"].as_str().unwrap()).unwrap();
        let _owner_stream = data_stream::DataStream::hello(
            &endpoint,
            data_stream::TERMINAL_SUBPROTOCOL,
            ticket,
            Duration::from_secs(10),
        )
        .unwrap();
        let taken = owner
            .call("surface.own", json!({"session":session,"mode":"take"}))
            .unwrap();
        assert_eq!(taken["payload"]["owner"], owner.client_id());
        let size = TerminalWindowSize::new(95, 29, 9, 17);
        let attach = || {
            let (target, stream) = test_attachment(&endpoint, &greeting, &created);
            let (mirror, pending, events) = GhosttySession::pending(size);
            mirror.start_attached(pending, target, stream).unwrap();
            mirror.promote();
            mirror.resize(size);
            (mirror, events)
        };
        let (first, _events1) = attach();
        let (second, _events2) = attach();
        let changed = owner
            .call(
                "terminal.resize",
                json!({"session":session,"cols":110,"rows":31}),
            )
            .unwrap();
        assert_eq!(changed["payload"]["cols"], 110);
        let wait_for = |expected| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let grids = [&first, &second].map(|view| {
                    let grid = view.render_content(size, 0, 29, false).0;
                    (grid.cols, grid.rows)
                });
                if grids == [expected; 2] {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "expected {expected:?}, saw {grids:?}"
                );
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        wait_for((110, 31));
        owner.close();
        wait_for((95, 29));
        first.shutdown();
        second.shutdown();
        host.stop(&session, None).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn a_view_takes_the_terminal_when_its_user_acts_and_the_server_hands_it_back() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::link::{Link, LinkHello};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
        #[cfg(windows)]
        let (shell, command) = ("cmd.exe", "echo HAND^OFF_READY\r\n");
        #[cfg(unix)]
        let (shell, command) = ("/bin/sh", "echo HAND'OFF_READY'\r\n");
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let other_client = Link::open(
            endpoint.as_path(),
            LinkHello::new(
                crate::control_link::APP_KIND,
                crate::terminal::host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .expect("an independent control client");
        let route = crate::terminal::host_link::HostRoute::Remote(other_client.clone());
        let other_stream = route.open_stream(&session).expect("its data stream opens");
        let other_target = HostAttachment {
            route,
            hello: greeting.clone(),
            session: session.clone(),
            generation: created.manifest.generation,
            host_instance: created.manifest.host_instance.clone(),
        };
        let open = |target, stream, size| {
            let (view, pending, events) = GhosttySession::pending(size);
            view.start_attached(pending, target, stream)
                .expect("attached view");
            view.promote();
            view.resize(size);
            (view, events)
        };
        let first_size = TerminalWindowSize::new(90, 27, 8, 16);
        let second_size = TerminalWindowSize::new(95, 29, 9, 17);
        let moved_size = TerminalWindowSize::new(86, 25, 8, 16);
        let grid = |view: &GhosttySession| {
            let content = view.render_content(second_size, 0, 29, false).0;
            (content.cols, content.rows)
        };
        let wait_for = |views: &[&GhosttySession], expected: (usize, usize), what: &str| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let grids: Vec<_> = views.iter().map(|view| grid(view)).collect();
                if grids.iter().all(|seen| *seen == expected) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{what}: expected {expected:?}, saw {grids:?}"
                );
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        let key = ClientKeyParams {
            window_id: None,
            workspace_id: 0,
            surface_id: Some(0),
            attachment: None,
            key: paneflow_api::client_key::ClientKey {
                key: "shift_left".to_owned(),
                mods: "shift".to_owned(),
                consumed_mods: String::new(),
                text: String::new(),
                unshifted_codepoint: 0,
                composing: false,
                action: paneflow_api::client_key::KeyAction::Press,
            },
            option_as_meta: false,
            shortcut_only: false,
            prefix: Vec::new(),
            binding: None,
            program_only: false,
        };

        let (first, _first_events) = open(other_target, other_stream, first_size);
        wait_for(&[&first], (90, 27), "nobody owns the terminal yet");
        let (target, stream) = test_attachment(&endpoint, &greeting, &created);
        let (second, _second_events) = open(target, stream, second_size);
        wait_for(
            &[&first, &second],
            (95, 29),
            "a view that only opened must not own the terminal",
        );

        first.resize(moved_size);
        first.claim(ClaimAct::Discrete);
        wait_for(
            &[&first, &second],
            (86, 25),
            "a view whose user acts takes the terminal with its size",
        );
        assert!(second.write_key(second.type_key(key.clone())).is_sent());
        wait_for(
            &[&first, &second],
            (95, 29),
            "a key takes the terminal for its view",
        );
        first.resize(first_size);
        first.claim(ClaimAct::Discrete);
        wait_for(
            &[&first, &second],
            (90, 27),
            "a view that heard it lost the terminal takes it back",
        );
        let release = ClientKeyParams {
            key: paneflow_api::client_key::ClientKey {
                action: paneflow_api::client_key::KeyAction::Release,
                ..key.key.clone()
            },
            ..key.clone()
        };
        assert!(second.write_key(second.type_key(release)).is_sent());
        std::thread::sleep(TYPING_PAUSE);
        assert!(second.write(b"echo PF_RELEASED\r".to_vec()).is_sent());
        let deadline = Instant::now() + Duration::from_secs(30);
        while !second
            .screen_text()
            .is_some_and(|screen| screen.contains("PF_RELEASED"))
        {
            assert!(
                Instant::now() < deadline,
                "the input after the release never echoed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let checkpoint = host.checkpoint(&session, None).expect("checkpoint");
        assert_eq!(
            (checkpoint.cols, checkpoint.rows),
            (90, 27),
            "a key release does not take the terminal"
        );
        assert!(second.write_key(second.type_key(key)).is_sent());
        wait_for(
            &[&first, &second],
            (95, 29),
            "the other view heard it lost the terminal too",
        );
        assert!(first.write(command.as_bytes().to_vec()).is_sent());
        let deadline = Instant::now() + Duration::from_secs(30);
        while [&first, &second].iter().any(|view| {
            !view
                .screen_text()
                .is_some_and(|screen| screen.contains("HANDOFF_READY"))
        }) {
            assert!(
                Instant::now() < deadline,
                "the first view's earlier requests never settled"
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        let requests = other_client.requests_sent();
        second.shutdown();
        wait_for(
            &[&first],
            (90, 27),
            "the server restores the remaining client's grid when the owner closes",
        );
        assert_eq!(
            other_client.requests_sent(),
            requests,
            "the remaining view sent nothing at the handoff"
        );
        first.shutdown();
        other_client.close();
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    #[test]
    fn a_view_back_from_a_dropped_link_learns_the_owner_and_never_outranks_a_later_take() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::link::{LinkEvent, LinkHello};
        use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};
        use serde_json::{Value, json};
        use std::sync::atomic::AtomicBool;

        #[derive(Default)]
        struct Wire {
            peer: Mutex<Option<paneflow_wire::Peer>>,
            reader: Mutex<Option<RecvHalf>>,
            writer: Mutex<Option<SendHalf>>,
            swallow: AtomicBool,
        }

        impl Wire {
            fn cut(&self) {
                if let Some(peer) = self.peer.lock().unwrap().take() {
                    peer.break_off();
                }
                self.reader.lock().unwrap().take();
                self.writer.lock().unwrap().take();
            }
        }

        struct Tunnel(Arc<Wire>, Arc<AtomicBool>);

        fn cut_off() -> std::io::Error {
            std::io::Error::from(std::io::ErrorKind::BrokenPipe)
        }

        impl RemoteStream for Tunnel {
            fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
                self.0
                    .reader
                    .lock()
                    .unwrap()
                    .as_mut()
                    .ok_or_else(cut_off)?
                    .recv(buffer, Instant::now() + timeout)
            }

            fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
                let resume = payload.len() == 6 + paneflow_wire::data::RESUME_BYTES
                    && payload[0] == 0x82
                    && usize::from(payload[1]) == 0x80 | paneflow_wire::data::RESUME_BYTES
                    && payload[6] ^ payload[2] == paneflow_wire::data::RESUME;
                if self.0.swallow.load(Ordering::Acquire) {
                    return Ok(());
                }
                let mut sent = payload.to_vec();
                if resume && self.1.swap(false, Ordering::AcqRel) {
                    sent[7] ^= 0xff;
                }
                self.0
                    .writer
                    .lock()
                    .unwrap()
                    .as_mut()
                    .ok_or_else(cut_off)?
                    .send_all(&sent, timeout)
            }

            fn break_off(&self) {
                self.0.cut();
            }
        }

        fn attached_change(
            ui: &mut futures::channel::mpsc::UnboundedReceiver<GhosttyUiEvent>,
            attached: &mut bool,
        ) -> bool {
            match ui.try_recv() {
                Ok(GhosttyUiEvent::HostLink(HostLinkState::Attached)) => *attached = true,
                Ok(GhosttyUiEvent::HostLink(HostLinkState::Reconnecting)) => *attached = false,
                Ok(_) => {}
                Err(_) => return false,
            }
            true
        }

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let offline = Arc::new(AtomicBool::new(false));
        let refuse_resume = Arc::new(AtomicBool::new(false));
        let wires = Arc::new(Mutex::new(Vec::<Arc<Wire>>::new()));
        let tunnel = {
            let (path, offline, wires, refuse) = (
                endpoint.clone(),
                Arc::clone(&offline),
                Arc::clone(&wires),
                Arc::clone(&refuse_resume),
            );
            paneflow_wire::Endpoint::remote("lab", move |timeout| {
                if offline.load(Ordering::Acquire) {
                    return Err(std::io::Error::other("the link is down"));
                }
                let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                let peer = duplex.peer();
                let (reader, writer) = duplex.split();
                let wire = Arc::new(Wire {
                    peer: Mutex::new(Some(peer)),
                    reader: Mutex::new(Some(reader)),
                    writer: Mutex::new(Some(writer)),
                    swallow: AtomicBool::new(false),
                });
                wires.lock().unwrap().push(Arc::clone(&wire));
                Ok(Tunnel(wire, Arc::clone(&refuse)))
            })
            .expect("a remote endpoint")
        };
        let hello = || {
            LinkHello::new(
                crate::control_link::APP_KIND,
                crate::terminal::host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            )
        };
        let (away_link, away_events) =
            Link::open_with_channel(tunnel, hello()).expect("the client whose link drops");
        let staying_link =
            Link::open(endpoint.as_path(), hello(), |_, _| {}).expect("the client that stays");
        let open = |link: &Link, size, timings| {
            let route = crate::terminal::host_link::HostRoute::Remote(link.clone());
            let stream = route.open_stream(&session).expect("its data stream opens");
            let target = HostAttachment {
                route,
                hello: greeting.clone(),
                session: session.clone(),
                generation: created.manifest.generation,
                host_instance: created.manifest.host_instance.clone(),
            };
            let (view, pending, events) = GhosttySession::pending(size);
            view.start_attached(pending.with_timings(timings), target, stream)
                .expect("attached view");
            view.promote();
            view.resize(size);
            (view, events)
        };
        let patience = Duration::from_secs(30);
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).expect("checkpoint");
            (checkpoint.cols, checkpoint.rows)
        };
        let wait_for_grid = |expected: (u16, u16), what: &str| {
            let deadline = Instant::now() + patience;
            while grid() != expected {
                assert!(
                    Instant::now() < deadline,
                    "{what}: the grid is {:?}",
                    grid()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let owners = staying_link.watch(SURFACE_OWNER_CHANGED, "session", json!(session.as_str()));
        let wait_for_owner = |owner: Value, what: &str| {
            let deadline = Instant::now() + patience;
            while !owners.take().is_some_and(|change| change["owner"] == owner) {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let shows = |view: &GhosttySession, marker: &str| {
            assert!(
                view.write(format!("echo {marker}\r").into_bytes())
                    .is_sent()
            );
            let deadline = Instant::now() + patience;
            while !view
                .screen_text()
                .is_some_and(|screen| screen.contains(marker))
            {
                assert!(
                    Instant::now() < deadline,
                    "{marker} never appeared: {:?}",
                    view.screen_text()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let drop_away_link =
            |ui: &mut futures::channel::mpsc::UnboundedReceiver<GhosttyUiEvent>| {
                while ui.try_recv().is_ok() {}
                offline.store(true, Ordering::Release);
                for wire in wires.lock().unwrap().drain(..) {
                    wire.cut();
                }
            };
        let bring_back_away_link =
            |view: &GhosttySession,
             ui: &mut futures::channel::mpsc::UnboundedReceiver<GhosttyUiEvent>,
             marker: &str| {
                offline.store(false, Ordering::Release);
                let deadline = Instant::now() + patience;
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    match away_events.recv_timeout(left) {
                        Ok(LinkEvent::Connected { resumed: true, .. }) => break,
                        Ok(_) => {}
                        Err(error) => panic!("the dropped link never resumed: {error}"),
                    }
                }
                while !matches!(
                    ui.try_recv(),
                    Ok(GhosttyUiEvent::HostLink(HostLinkState::Attached))
                ) {
                    assert!(
                        Instant::now() < deadline,
                        "the view never attached its stream again"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                shows(view, marker);
            };
        let away_size = TerminalWindowSize::new(90, 27, 8, 16);
        let staying_size = TerminalWindowSize::new(95, 29, 9, 17);
        let held_backoff = RuntimeTimings {
            control_retry: Duration::from_secs(3600),
            ..RuntimeTimings::default()
        };
        let (away, mut away_ui) = open(&away_link, away_size, held_backoff);
        let (staying, _staying_events) =
            open(&staying_link, staying_size, RuntimeTimings::default());
        let (away_id, staying_id) = (away_link.client_id(), staying_link.client_id());
        shows(&away, "PF_AWAY_OPENED");
        shows(&staying, "PF_STAYING_OPENED");

        let control_wire = Arc::clone(&wires.lock().unwrap()[0]);
        control_wire.swallow.store(true, Ordering::Release);
        let calls = away_link.requests_sent();
        away.claim(ClaimAct::Discrete);
        let deadline = Instant::now() + patience;
        while away_link.requests_sent() == calls {
            assert!(Instant::now() < deadline, "the view never sent its take");
            std::thread::sleep(Duration::from_millis(10));
        }
        control_wire.cut();
        loop {
            match away_events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(LinkEvent::Connected { resumed: true, .. }) => break,
                Ok(_) => {}
                Err(error) => panic!("the control link never resumed: {error}"),
            }
        }
        let mut attached = true;
        while attached_change(&mut away_ui, &mut attached) {}
        while !attached {
            assert!(Instant::now() < deadline, "the view never attached again");
            std::thread::sleep(Duration::from_millis(10));
            while attached_change(&mut away_ui, &mut attached) {}
        }
        shows(&away, "PF_TYPED_RIGHT_AFTER_A_FAILED_CALL");

        away.claim(ClaimAct::Discrete);
        wait_for_owner(json!(away_id), "the first view takes the terminal");
        wait_for_grid((90, 27), "the first view's size applies");
        drop_away_link(&mut away_ui);
        wait_for_owner(Value::Null, "the server notices the dropped link");
        staying.claim(ClaimAct::Discrete);
        wait_for_owner(json!(staying_id), "the other view takes the terminal");
        bring_back_away_link(&away, &mut away_ui, "PF_AWAY_BACK");
        away.claim(ClaimAct::Discrete);
        wait_for_grid(
            (90, 27),
            "a view whose link came back quietly takes the terminal when its user acts",
        );

        wait_for_owner(json!(away_id), "the first view owns the terminal again");
        drop_away_link(&mut away_ui);
        wait_for_owner(json!(staying_id), "the server hands the terminal over");
        wait_for_grid((95, 29), "the remaining view's size applies");
        staying.claim(ClaimAct::Discrete);
        shows(&staying, "PF_STAYING_ACTED");
        bring_back_away_link(&away, &mut away_ui, "PF_AWAY_BACK_AGAIN");
        assert_eq!(
            grid(),
            (95, 29),
            "a user who acted after the owner left keeps the terminal when the owner comes back"
        );

        away.claim(ClaimAct::Discrete);
        wait_for_owner(
            json!(away_id),
            "the first view takes the terminal once more",
        );
        wait_for_grid((90, 27), "the first view's size applies once more");
        refuse_resume.store(true, Ordering::Release);
        drop_away_link(&mut away_ui);
        wait_for_owner(
            json!(staying_id),
            "the server hands the terminal over again",
        );
        wait_for_grid((95, 29), "the remaining view's size applies again");
        bring_back_away_link(&away, &mut away_ui, "PF_AWAY_ON_A_FRESH_STREAM");
        assert!(
            !refuse_resume.load(Ordering::Acquire),
            "the view asked to resume its stream and opened a fresh one"
        );
        away.claim(ClaimAct::Discrete);
        wait_for_grid(
            (90, 27),
            "a view back on a fresh stream takes the terminal when its user acts",
        );
        wait_for_owner(
            json!(away_id),
            "the view on a fresh stream owns the terminal",
        );

        away.shutdown();
        staying.shutdown();
        away_link.close();
        staying_link.close();
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    #[test]
    fn views_on_one_link_follow_the_view_whose_user_acted() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let greeting = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &greeting).expect("control connection");
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let attach_unlaid = |size| {
            let (target, stream) = test_attachment(&endpoint, &greeting, &created);
            let (view, pending, events) = GhosttySession::pending(size);
            view.start_attached(pending, target, stream)
                .expect("attached view");
            view.promote();
            (view, events)
        };
        let attach = |size| {
            let (view, events) = attach_unlaid(size);
            view.resize(size);
            (view, events)
        };
        let patience = Duration::from_secs(30);
        let seats = || {
            DESKS
                .lock()
                .unwrap()
                .iter()
                .filter(|((_, key, _), _)| key == session.as_str())
                .filter_map(|(_, desk)| desk.upgrade())
                .map(|desk| lock_desk(&desk).seats.len())
                .sum::<usize>()
        };
        let grid = || {
            let checkpoint = host.checkpoint(&session, None).expect("checkpoint");
            (checkpoint.cols, checkpoint.rows)
        };
        let wait_for_grid = |expected: (u16, u16), what: &str| {
            let deadline = Instant::now() + patience;
            while grid() != expected {
                assert!(
                    Instant::now() < deadline,
                    "{what}: the grid is {:?}",
                    grid()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let shows = |view: &GhosttySession, marker: &str| {
            assert!(
                view.write(format!("echo {marker}\r").into_bytes())
                    .is_sent()
            );
            let deadline = Instant::now() + patience;
            while !view
                .screen_text()
                .is_some_and(|screen| screen.contains(marker))
            {
                assert!(
                    Instant::now() < deadline,
                    "{marker} never appeared: {:?}",
                    view.screen_text()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        let (first, _first_events) = attach(TerminalWindowSize::new(90, 27, 8, 16));
        wait_for_grid((90, 27), "the first view sets the size");
        first.claim(ClaimAct::Discrete);
        let (second, _second_events) = attach(TerminalWindowSize::new(95, 29, 9, 17));
        shows(&second, "PF_SECOND_OPENED");
        assert_eq!(
            grid(),
            (90, 27),
            "a second view on the same link that only opened leaves the size alone"
        );
        second.claim(ClaimAct::Discrete);
        wait_for_grid(
            (95, 29),
            "the view whose user acted sets the size, though its link already owns the terminal",
        );
        first.resize(TerminalWindowSize::new(86, 25, 8, 16));
        shows(&first, "PF_FIRST_RESIZED");
        assert_eq!(
            grid(),
            (95, 29),
            "a view resized without its user acting leaves the size alone"
        );
        first.claim(ClaimAct::Discrete);
        wait_for_grid((86, 25), "the first view's user acts and its size applies");

        first.shutdown();
        wait_for_grid(
            (95, 29),
            "when the driving view closes, the other view of the session sets the size",
        );
        let (third, _third_events) = attach_unlaid(TerminalWindowSize::new(70, 20, 8, 16));
        shows(&third, "PF_THIRD_OPENED");
        assert_eq!(seats(), 2, "the second and third views share the desk");
        second.shutdown();
        let deadline = Instant::now() + patience;
        while seats() != 1 {
            assert!(Instant::now() < deadline, "the second view never left");
            std::thread::sleep(Duration::from_millis(10));
        }
        shows(&third, "PF_SECOND_CLOSED");
        assert_eq!(
            grid(),
            (95, 29),
            "a view that was never laid out sends no size when the driving view closes"
        );
        third.shutdown();
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    #[test]
    fn a_take_reply_never_hides_a_newer_owner_change() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::link::LinkHello;

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let mut client = HostClient::connect(&endpoint, &ClientHello::local("settle-race"))
            .expect("control connection");
        #[cfg(windows)]
        let shell = "cmd.exe";
        #[cfg(unix)]
        let shell = "/bin/sh";
        let session = client
            .create(&CreateSession {
                shell: Some(shell.to_owned()),
                cwd: Some(home.path().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session")
            .manifest
            .session;
        let open = || {
            let link = Link::open(
                endpoint.as_path(),
                LinkHello::new(
                    crate::control_link::APP_KIND,
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                ),
                |_, _| {},
            )
            .expect("a control client");
            let stream = crate::terminal::host_link::HostRoute::Remote(link.clone())
                .open_stream(&session)
                .expect("its data stream opens");
            (link, stream)
        };
        let (mine, _mine_stream) = open();
        let (other, _other_stream) = open();
        let mut desk = Desk::new(mine.clone(), &session);
        let observer = mine.watch(
            SURFACE_OWNER_CHANGED,
            "session",
            serde_json::json!(session.as_str()),
        );
        let take = |link: &Link| {
            link.call(
                "surface.own",
                serde_json::json!({"session": session, "mode": "take"}),
                Duration::from_secs(10),
            )
            .expect("the take is accepted")
        };
        let wait_for_owner = |owner: String| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if observer
                    .take()
                    .is_some_and(|change| change["owner"].as_str() == Some(owner.as_str()))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{owner} never became the owner");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        take(&mine);
        wait_for_owner(mine.client_id());
        take(&other);
        wait_for_owner(other.client_id());
        desk.settle(Standing::Held);
        assert_eq!(
            desk.standing(),
            Standing::Open,
            "a take reply read after a newer change must not claim the terminal back"
        );

        mine.close();
        other.close();
        host.stop(&session, None).expect("stop session");
        server.stop().expect("stop server");
    }

    #[test]
    fn a_theme_update_on_a_session_created_without_one_leaves_the_pane_clean() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args, command) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            "echo THEMED_^OK\r\n",
        );
        #[cfg(unix)]
        let (shell, args, command) = ("/bin/sh", Vec::<String>::new(), "echo THEMED_\"OK\"\r\n");
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("a session created by an app without theme reports");
        let session = created.manifest.session.clone();

        let (mirror, pending, mut events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, host_attachment, payload)
            .expect("attached mirror");
        mirror.promote();
        assert!(mirror.refresh_appearance(), "the theme update is queued");
        mirror.resize(TerminalWindowSize::new(90, 28, 9, 19));
        assert!(mirror.write(command.as_bytes().to_vec()).is_sent());

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut screen = String::new();
        while Instant::now() < deadline {
            screen = mirror.screen_text().unwrap_or_default();
            if screen.contains("THEMED_OK") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            screen.contains("THEMED_OK"),
            "the pane still works: {screen:?}"
        );
        assert!(
            !screen.contains("[?997;") && !screen.contains("rgb:"),
            "no report leaks into the pane: {screen:?}"
        );
        while let Ok(event) = events_rx.try_recv() {
            assert!(
                !matches!(event, GhosttyUiEvent::RuntimeFailed(_)),
                "the mirror keeps running: {event:?}"
            );
        }

        host.stop(&session, None).expect("stop");
        mirror.shutdown();
        server.stop().expect("server stop");
    }

    #[cfg(unix)]
    #[test]
    fn a_manual_reset_clears_the_attached_pane_title_and_progress_without_further_output() {
        use paneflow_host::{ClientHello, CreateSession, HostClient};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let server = crate::test_server::TestServer::start(home.path());
        let endpoint = server.endpoint.clone();
        crate::control_link::link(&endpoint)
            .expect("the link of the window")
            .call(
                "workspace.attach_all",
                serde_json::json!({"event_scope": "all"}),
                Duration::from_secs(30),
            )
            .expect("the window hears its server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some("/bin/sh".to_string()),
                args: Vec::new(),
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("session");
        let session = created.manifest.session.clone();

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, host_attachment, payload)
            .expect("attached mirror");
        mirror.promote();
        assert!(
            mirror
                .write(b"printf '\\033]2;htop\\007\\033]9;4;3\\007'\r".to_vec())
                .is_sent()
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut titled = false;
        while Instant::now() < deadline && !titled {
            titled = mirror.inner.ui_events.take_title().as_deref() == Some("htop");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(titled, "the program title reached the attached pane");
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut progressed = false;
        while Instant::now() < deadline && !progressed {
            progressed = mirror
                .inner
                .ui_events
                .take_progress()
                .is_some_and(|progress| {
                    progress.report.state == ghostty::ProgressState::Indeterminate
                });
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(progressed, "the program progress reached the attached pane");
        let _ = mirror.inner.ui_events.take_title();

        mirror.reset_terminal();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reset = (None, None);
        while Instant::now() < deadline && (reset.0.is_none() || reset.1.is_none()) {
            reset.0 = reset.0.or_else(|| mirror.inner.ui_events.take_title());
            reset.1 = reset.1.or_else(|| {
                mirror
                    .inner
                    .ui_events
                    .take_progress()
                    .map(|progress| progress.report.state)
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            reset,
            (Some(String::new()), Some(ghostty::ProgressState::Remove))
        );

        server.host().stop(&session, None).expect("stop");
        mirror.shutdown();
        drop(client);
        server.stop();
    }

    #[test]
    fn the_first_render_resize_keeps_the_restored_scrollback_of_an_attached_mirror() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<String>::new());
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        #[cfg(windows)]
        let command = b"for /L %i in (1,1,60) do @echo SCROLL_LINE_%i\r\n".as_slice();
        #[cfg(unix)]
        let command =
            b"i=1; while [ $i -le 60 ]; do echo SCROLL_LINE_$i; i=$((i+1)); done\r\n".as_slice();
        let output = client.terminal(&endpoint, &session).unwrap().into_output();
        client
            .input(&session, generation, command)
            .expect("scrollback filler");
        let drained = read_through(output, "SCROLL_LINE_60");
        assert!(String::from_utf8_lossy(&drained).contains("SCROLL_LINE_60"));

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let test_attachment = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, test_attachment.0.clone(), test_attachment.1)
            .expect("attached mirror");
        mirror.promote();
        let restored = mirror.extract_scrollback().unwrap_or_default();
        assert!(
            restored.contains("SCROLL_LINE_1"),
            "the checkpoint carries the host scrollback: {restored:?}"
        );

        let first_render = TerminalWindowSize::new(100, 30, 8, 16);
        let (_, clear_consumed) = mirror.render_content(first_render, 0, 30, true);
        assert!(
            clear_consumed,
            "the first render requests the initial clear"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let (content, _) = mirror.render_content(first_render, 0, 30, false);
            if content.cols == 100 && content.rows == 30 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let after = mirror.extract_scrollback().unwrap_or_default();
        assert!(
            after.contains("SCROLL_LINE_1"),
            "the first render resize must not wipe the restored scrollback: {after:?}"
        );

        mirror.shutdown();
        client
            .stop(&session, Some(generation))
            .expect("explicit session stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn repeated_attach_and_detach_with_filled_scrollback_retains_no_checkpoint_bytes() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args, fill) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            "for /L %i in (1,1,300) do @echo FILL-LINE-%i\r\n",
        );
        #[cfg(unix)]
        let (shell, args, fill) = (
            "/bin/sh",
            Vec::<String>::new(),
            "i=0; while [ $i -lt 300 ]; do i=$((i+1)); echo FILL-LINE-$i; done\n",
        );
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        let output = client.terminal(&endpoint, &session).unwrap().into_output();
        client
            .input(&session, generation, fill.as_bytes())
            .expect("fill the scrollback");
        let drained = read_through(output, "FILL-LINE-300");
        assert!(
            String::from_utf8_lossy(&drained).contains("FILL-LINE-300"),
            "the scrollback is filled before the attach cycles start"
        );
        assert_eq!(crate::terminal::host_link::retained_checkpoint_bytes(), 0);

        for cycle in 0..5 {
            let (mirror, pending, _events_rx) =
                GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
            let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
            assert!(
                !payload.snapshot.as_slice().is_empty(),
                "cycle {cycle}: the filled scrollback produces a checkpoint"
            );
            mirror
                .start_attached(pending, host_attachment, payload)
                .expect("attached mirror");
            mirror.promote();
            assert_eq!(
                crate::terminal::host_link::retained_checkpoint_bytes(),
                0,
                "US-008: cycle {cycle} releases its checkpoint after decoding"
            );
            let restored = mirror.screen_text().unwrap_or_default();
            assert!(
                restored.contains("FILL-LINE-300"),
                "US-008: cycle {cycle} restores the filled screen: {restored:?}"
            );
            mirror.shutdown();
            drop(mirror);
        }
        assert_eq!(
            crate::terminal::host_link::retained_checkpoint_bytes(),
            0,
            "US-008: five attach/detach cycles leave no serialized checkpoint resident"
        );

        let (host_attachment, genuine) = test_attachment(&endpoint, &hello, &created);
        let HostStream {
            snapshot: genuine_snapshot,
            stream: genuine_stream,
            ..
        } = genuine;
        drop(genuine_snapshot);
        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let corrupt = HostStream {
            snapshot: CheckpointPayload::new(vec![0xFF; 96]),
            stream: genuine_stream,
            pending: Vec::new(),
        };
        let refused = mirror.start_attached(pending, host_attachment, corrupt);
        assert!(
            refused.is_err(),
            "US-008: an undecodable checkpoint is refused instead of restoring stale state"
        );
        assert_eq!(
            crate::terminal::host_link::retained_checkpoint_bytes(),
            0,
            "US-008: a rejected checkpoint releases its payload"
        );
        drop(mirror);
        let after = client.inspect(&session).expect("the record survives");
        assert!(
            after.live && after.owned,
            "a rejected checkpoint never stops the host session: {after:?}"
        );

        client
            .stop(&session, Some(generation))
            .expect("explicit session stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn a_closed_view_reattaches_to_the_same_process_with_its_links_style_and_cursor() {
        use crate::terminal::types::{CellFlags, Content};
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();
        let home = tempfile::tempdir().expect("host home");
        let fixture = home.path().join("styled-output.txt");
        std::fs::write(
            &fixture,
            b"\x1b]8;;https://example.com/doc\x1b\\link\x1b]8;;\x1b\\ \x1b[1mbold\x1b[0m\r\n",
        )
        .expect("styled fixture");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");
        #[cfg(windows)]
        let (shell, args, show) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            format!("type \"{}\" & set /p _=PF_^DONE\r", fixture.display()),
        );
        #[cfg(unix)]
        let (shell, args, show) = (
            "/bin/sh",
            Vec::<String>::new(),
            format!(
                "cat '{}'; printf 'PF_%s' DONE; read -r _\r",
                fixture.display()
            ),
        );
        let created = client
            .create(&CreateSession {
                shell: Some(shell.to_string()),
                args,
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(80),
                rows: Some(24),
                ..CreateSession::default()
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        let pid = created.manifest.process.map(|process| process.pid);
        let size = TerminalWindowSize::new(80, 24, 8, 16);

        let wait_until = |what: &str, check: &mut dyn FnMut() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                if check() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("timed out waiting for {what}");
        };
        let content = |mirror: &GhosttySession| mirror.render_content(size, 0, 23, false).0;
        let styled = |content: &Content| {
            let link = content
                .cells
                .iter()
                .find(|cell| cell.hyperlink)
                .map(|cell| (cell.c, cell.point));
            let bold = content
                .cells
                .iter()
                .any(|cell| cell.c == 'b' && cell.flags.contains(CellFlags::BOLD));
            (link, bold)
        };

        let (first, first_pending, _first_events) = GhosttySession::pending(size);
        let (first_attachment, first_payload) = test_attachment(&endpoint, &hello, &created);
        first
            .start_attached(first_pending, first_attachment, first_payload)
            .expect("first mirror");
        first.promote();
        assert!(first.write(show.into_bytes()).is_sent());
        wait_until("the styled output in the first view", &mut || {
            let (link, bold) = styled(&content(&first));
            link.is_some() && bold
        });
        let mut settled = content(&first).cursor.point;
        wait_until("the cursor after the sentinel", &mut || {
            let shown = content(&first);
            settled = shown.cursor.point;
            let row: String = shown
                .cells
                .iter()
                .filter(|cell| {
                    cell.point.line == settled.line && cell.point.column < settled.column
                })
                .map(|cell| cell.c)
                .collect();
            row.trim_end().ends_with("PF_DONE")
                && shown
                    .cells
                    .iter()
                    .filter(|cell| {
                        cell.point.line == settled.line && cell.point.column >= settled.column
                    })
                    .all(|cell| cell.c == ' ' || cell.c == '\0')
        });

        first.shutdown();
        drop(first);
        let held = client
            .inspect(&session)
            .expect("the record survives the close");
        assert!(held.live && held.owned, "{held:?}");

        let (second, second_pending, mut second_events) = GhosttySession::pending(size);
        let (second_attachment, second_payload) = test_attachment(&endpoint, &hello, &created);
        second
            .start_attached(second_pending, second_attachment, second_payload)
            .expect("second mirror");
        second.promote();
        wait_until("the restored cursor", &mut || {
            content(&second).cursor.point == settled
        });
        let (link, bold) = styled(&content(&second));
        assert!(bold, "the bold cell survives the reattach");
        let (link_char, link_point) = link.expect("the OSC 8 cell survives the reattach");
        assert_eq!(link_char, 'l');
        let seen = second
            .published_rows()
            .cell_at(link_point.line.0, link_point.column.0)
            .expect("the row of the link");
        assert!(second.request_hyperlink_at(link_point, seen));
        let mut uri = None;
        wait_until("the hyperlink lookup", &mut || {
            while let Ok(event) = second_events.try_recv() {
                if let GhosttyUiEvent::HyperlinkResolved { link, .. } = event {
                    uri = link.map(|link| link.uri);
                    return true;
                }
            }
            false
        });
        assert_eq!(uri.as_deref(), Some("https://example.com/doc"));
        assert_eq!(
            client
                .inspect(&session)
                .expect("inspect")
                .manifest
                .process
                .map(|process| process.pid),
            pid,
            "the undo reaches the process that was running before the close"
        );
        assert!(
            client.inspect(&session).expect("inspect").live,
            "the session outlives the closed view"
        );

        second.shutdown();
        host.stop(&session, Some(generation)).expect("stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn an_idle_attached_mirror_blocks_on_its_mailbox_and_a_close_ends_it_promptly() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<String>::new());
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        let idle = RuntimeTimings {
            quiet_after: Duration::from_millis(100),
            recompression_after: Duration::from_millis(100),
            ..RuntimeTimings::default()
        };
        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let test_attachment = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(
                pending.with_timings(idle),
                test_attachment.0.clone(),
                test_attachment.1,
            )
            .expect("attached mirror");
        mirror.promote();

        host.input(
            &session,
            Some(generation),
            prints_once("PF_SHELL_IS_QUIET").into_bytes(),
        )
        .expect("the shell reads a command");
        eventually("the mirror never showed the shell's last output", || {
            mirror
                .screen_text()
                .is_some_and(|screen| screen.contains("PF_SHELL_IS_QUIET"))
        });
        eventually("a mirror with nothing to do still wakes on a timer", || {
            mirror.inner.mailbox.only_a_message_can_wake_the_runtime()
        });

        mirror.shutdown();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !mirror.runtime_finished_for_test() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            mirror.runtime_finished_for_test(),
            "closing the pane ends a mirror blocked on its mailbox"
        );

        drop(mirror);
        host.stop(&session, Some(generation)).expect("stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn a_follower_whose_resume_was_evicted_waits_out_full_checkpoint_staging() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};

        let _accounting = checkpoint_accounting_lock();

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings {
                checkpoint_admission_deadline: Duration::from_millis(50),
                output_tail_bytes: 64 * 1024,
                ..paneflow_host::HostTimings::default()
            },
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args, wake) = (
            "cmd.exe",
            vec!["/Q".to_string(), "/D".to_string()],
            "echo WAKE\r\n",
        );
        #[cfg(unix)]
        let (shell, args, wake) = ("/bin/sh", Vec::<String>::new(), "echo WAKE\r\n");
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(home.path().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;

        drop(client);
        let (mirror, pending, mut events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let test_attachment = test_attachment(&endpoint, &hello, &created);
        let quick_reconnect = RuntimeTimings {
            first_reconnect_delay: Duration::from_millis(10),
            longest_reconnect_delay: Duration::from_millis(50),
            ..RuntimeTimings::default()
        };
        mirror
            .start_attached(
                pending.with_timings(quick_reconnect),
                test_attachment.0.clone(),
                test_attachment.1,
            )
            .expect("attached mirror");
        mirror.promote();

        let held = [
            host.checkpoint(&session, None).expect("first staging slot"),
            host.checkpoint(&session, None)
                .expect("second staging slot"),
        ];
        server.stop().expect("server stop");
        host.input(&session, Some(generation), wake.as_bytes().to_vec())
            .expect("output that wakes the follower stream");

        let mut seen = Vec::new();
        let mut drain = |seen: &mut Vec<HostLinkState>| {
            while let Ok(event) = events_rx.try_recv() {
                if let GhosttyUiEvent::HostLink(state) = event {
                    seen.push(state);
                }
            }
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !seen.contains(&HostLinkState::Reconnecting) && Instant::now() < deadline {
            drain(&mut seen);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            seen.contains(&HostLinkState::Reconnecting),
            "the follower loses its link when the server stops: {seen:?}"
        );
        let line = format!("{}\r\n", "e".repeat(126));
        let print = print_file(
            home.path(),
            "evict",
            &(line.repeat(256 * 1024 / line.len()) + "EVICTED_END\r\n"),
        ) + "\r\n";
        host.input(&session, Some(generation), print.into_bytes())
            .expect("output past the resume window");
        let printed = Instant::now() + Duration::from_secs(180);
        while !host
            .text(&session)
            .is_ok_and(|text| text.text.contains("EVICTED_END"))
        {
            assert!(
                Instant::now() < printed,
                "the session never printed the eviction file: {:?}",
                host.text(&session).map(|text| text.text)
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let serving_again = Instant::now() + Duration::from_secs(30);
        let mut respawned = None;
        while respawned.is_none() && Instant::now() < serving_again {
            match ServerHandle::spawn(Arc::clone(&host), endpoint.clone()) {
                Ok(server) => respawned = Some(server),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        let server = respawned.expect("the server serves the same host again");

        let refusal_seen = Instant::now() + Duration::from_secs(30);
        while host.resource_report().checkpoints.refused == 0 && Instant::now() < refusal_seen {
            drain(&mut seen);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            host.resource_report().checkpoints.refused >= 1,
            "the fresh snapshot of an evicted resume met a full staging"
        );
        let answering = Instant::now() + Duration::from_secs(30);
        while !seen.contains(&HostLinkState::CatchingUp) && Instant::now() < answering {
            drain(&mut seen);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            seen.contains(&HostLinkState::CatchingUp),
            "a pane whose server answers again takes keys while its snapshot waits: {seen:?}"
        );
        drop(held);

        let reattached = Instant::now() + Duration::from_secs(30);
        let settled = |seen: &[HostLinkState]| {
            seen.iter()
                .rposition(|state| *state == HostLinkState::Reconnecting)
                .is_some_and(|reconnect| seen[reconnect..].contains(&HostLinkState::Attached))
                || seen
                    .iter()
                    .any(|state| matches!(state, HostLinkState::Ended(_)))
        };
        while !settled(&seen) && Instant::now() < reattached {
            drain(&mut seen);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            !seen
                .iter()
                .any(|state| matches!(state, HostLinkState::Ended(_))),
            "a capacity refusal never ends the link: {seen:?}"
        );
        assert_eq!(
            seen.last(),
            Some(&HostLinkState::Attached),
            "the link comes back attached: {seen:?}"
        );

        mirror.shutdown();
        drop(mirror);
        host.stop(&session, Some(generation)).expect("stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn a_follower_whose_view_is_gone_before_it_forwards_ends_its_stream_for_good() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::data::{OpenError, Reject};

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<String>::new());
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        drop(client);

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (attachment, opened) = test_attachment(&endpoint, &hello, &created);
        let token = opened.stream.token();
        let received = opened.stream.received();
        pending.mailbox.close();
        follow_host_stream(
            attachment,
            opened.stream,
            b"output the discarded view never shows".to_vec(),
            pending.mailbox.clone(),
            (Arc::new(HostLinkShared::default()), mirror.inner.clone()),
            std::sync::Weak::new(),
            ReconnectBackoff::new(RuntimeTimings::default()),
        );

        let deadline = Instant::now() + Duration::from_secs(20);
        let resumed = loop {
            match DataStream::resume(
                endpoint.as_path(),
                data_stream::TERMINAL_SUBPROTOCOL,
                token,
                received,
                Duration::from_secs(5),
            ) {
                Err(OpenError::Rejected(Reject::AlreadyConnected, _))
                    if Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other,
            }
        };
        let kept = match resumed {
            Ok(stream) => {
                stream.close(CLOSE_STREAM_DONE);
                Some("the host kept the stream for a resume".to_string())
            }
            Err(OpenError::Rejected(Reject::Unknown, _)) => None,
            Err(error) => Some(format!("{error:?}")),
        };
        assert_eq!(
            kept, None,
            "a stream whose view is gone ends for good instead of holding a resumable record against the window's stream quota"
        );

        drop(mirror);
        host.stop(&session, Some(generation)).expect("stop");
        server.stop().expect("server stop");
    }

    #[test]
    fn a_follower_stopped_while_it_reopens_a_dropped_stream_ends_it_for_good() {
        use paneflow_host::server::ServerHandle;
        use paneflow_host::{ClientHello, CreateSession, HostClient, SessionHost};
        use paneflow_wire::data::{OpenError, Reject};

        let home = tempfile::tempdir().expect("host home");
        let endpoint = attached_host_endpoint(home.path());
        let host = SessionHost::open(
            home.path(),
            &endpoint,
            paneflow_host::HostTimings::default(),
        )
        .expect("session host");
        let server = ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
        let hello = ClientHello::local("paneflow-desktop-test");
        let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");

        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", Vec::<String>::new());
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                unset_env: Vec::new(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                profile: TerminalSurfaceProfile::Normal,
                resume: None,
            })
            .expect("hosted session");
        let session = created.manifest.session.clone();
        let generation = created.manifest.generation;
        drop(client);

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (attachment, opened) = test_attachment(&endpoint, &hello, &created);
        let token = opened.stream.token();
        let received = opened.stream.received();
        let decoder = StreamDecoder::new(&opened.stream, None, Instant::now());
        opened.stream.drop_without_close();
        let link = HostLinkShared::default();
        link.stop.store(true, Ordering::Release);
        let reopened = reopen_host_stream(
            &attachment,
            &pending.mailbox,
            &link,
            LostStream {
                token,
                received,
                decoder,
                resumable: true,
            },
            &mut ReconnectBackoff::new(RuntimeTimings::default()),
            &|_| {},
        );
        assert!(reopened.is_none(), "a stopped follower reopens nothing");

        let deadline = Instant::now() + Duration::from_secs(20);
        let resumed = loop {
            match DataStream::resume(
                endpoint.as_path(),
                data_stream::TERMINAL_SUBPROTOCOL,
                token,
                received,
                Duration::from_secs(5),
            ) {
                Err(OpenError::Rejected(Reject::AlreadyConnected, _))
                    if Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other,
            }
        };
        let kept = match resumed {
            Ok(stream) => {
                stream.close(CLOSE_STREAM_DONE);
                Some("the host kept the stream for a resume".to_string())
            }
            Err(OpenError::Rejected(Reject::Unknown, _)) => None,
            Err(error) => Some(format!("{error:?}")),
        };
        assert_eq!(
            kept, None,
            "a follower that stops while its stream is dropped ends the stream for good instead of leaving it resumable for the resume window"
        );

        drop(mirror);
        host.stop(&session, Some(generation)).expect("stop");
        server.stop().expect("server stop");
    }

    #[cfg(windows)]
    fn print_file(folder: &std::path::Path, name: &str, text: &str) -> String {
        const PRINTED_WHOLE_BY_COPY: usize = 512 * 1024;
        static FILES: AtomicUsize = AtomicUsize::new(0);
        let copies: Vec<String> = text
            .as_bytes()
            .chunks(PRINTED_WHOLE_BY_COPY)
            .map(|part| {
                let index = FILES.fetch_add(1, Ordering::Relaxed);
                let file = format!("{name}-{index}.txt");
                std::fs::write(folder.join(&file), part).expect("the printed file");
                format!("copy /b {file} con >nul")
            })
            .collect();
        format!("({})", copies.join("&& "))
    }

    #[cfg(unix)]
    fn print_file(folder: &std::path::Path, name: &str, text: &str) -> String {
        let file = folder.join(format!("{name}.txt"));
        std::fs::write(&file, text).expect("the printed file");
        format!("cat '{}'", file.display())
    }

    struct HostedShell {
        home: tempfile::TempDir,
        host: Arc<paneflow_host::SessionHost>,
        server: Option<paneflow_host::server::ServerHandle>,
        created: paneflow_host::SessionSummary,
        attachment: HostAttachment,
        stream: Option<HostStream>,
        cols: u16,
    }

    fn history_that_expects_no_announcements() -> paneflow_api::history::History {
        use paneflow_api::history::{API_REVISION, History, Revision};

        History::new(
            1,
            API_REVISION,
            vec![Revision {
                added_methods: &["surface.announcements"],
                ..Revision::new(API_REVISION + 1)
            }],
        )
        .expect("a client newer than its server")
    }

    impl HostedShell {
        fn of_a_server_without_announcements(self) -> Self {
            crate::control_link::adopt_history_for_test(
                self.server.as_ref().expect("the server runs").endpoint(),
                history_that_expects_no_announcements(),
            );
            self
        }

        fn watched_without_announcements_through(
            mut self,
            cuts: &Arc<crate::test_server::AnswerCuts>,
        ) -> Self {
            let mut hello = paneflow_wire::link::LinkHello::new(
                crate::control_link::APP_KIND,
                crate::terminal::host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            );
            hello.history = history_that_expects_no_announcements();
            let server = self.server.as_ref().expect("the server runs").endpoint();
            let link = Link::open(cuts.endpoint(server), hello, |_, _| {}).expect("a link");
            self.attachment.route = crate::terminal::host_link::HostRoute::Remote(link);
            self.stream = None;
            self
        }

        fn open(timings: paneflow_host::HostTimings) -> Self {
            Self::open_with_cols(timings, 80)
        }

        fn open_with_cols(timings: paneflow_host::HostTimings, cols: u16) -> Self {
            Self::open_configured(timings, cols, "{}", TerminalSurfaceProfile::Normal)
        }

        fn open_configured(
            timings: paneflow_host::HostTimings,
            cols: u16,
            config: &str,
            profile: TerminalSurfaceProfile,
        ) -> Self {
            use paneflow_host::server::ServerHandle;
            use paneflow_host::{CreateSession, SessionHost};

            let home = tempfile::tempdir().expect("host home");
            std::fs::write(home.path().join("paneflow.json"), config).expect("the settings");
            let endpoint = attached_host_endpoint(home.path());
            let host = SessionHost::open(home.path(), &endpoint, timings).expect("session host");
            let server =
                ServerHandle::spawn(Arc::clone(&host), endpoint.clone()).expect("host server");
            let hello = ClientHello::local("paneflow-desktop-test");
            let mut client = HostClient::connect(&endpoint, &hello).expect("control connection");
            #[cfg(windows)]
            let (shell, args) = ("cmd.exe", vec!["/Q".to_string(), "/D".to_string()]);
            #[cfg(unix)]
            let (shell, args) = ("/bin/sh", Vec::<String>::new());
            let created = client
                .create(&CreateSession {
                    shell: Some(shell.to_string()),
                    args,
                    cwd: Some(home.path().display().to_string()),
                    cols: Some(cols),
                    rows: Some(24),
                    profile,
                    ..CreateSession::default()
                })
                .expect("hosted session");
            let (attachment, stream) = test_attachment(&endpoint, &hello, &created);
            Self {
                home,
                host,
                server: Some(server),
                created,
                attachment,
                stream: Some(stream),
                cols,
            }
        }

        fn pane(
            &mut self,
        ) -> (
            crate::terminal::pty_session::TerminalState,
            crate::terminal::pty_session::TerminalBackendEvents,
        ) {
            let mut state = self.attached_state();
            let events = state.take_backend_events();
            (state, events)
        }

        fn attached_state(&mut self) -> crate::terminal::pty_session::TerminalState {
            let stream = self.stream.take().unwrap_or_else(|| {
                self.attachment
                    .route
                    .open_stream(self.session())
                    .expect("another stream")
            });
            let (mut state, pending) = crate::terminal::pty_session::TerminalState::new_pending(
                usize::from(self.cols),
                24,
            );
            let quick_reconnect = RuntimeTimings {
                first_reconnect_delay: Duration::from_millis(10),
                longest_reconnect_delay: Duration::from_millis(50),
                ..RuntimeTimings::default()
            };
            state
                .ghostty_session()
                .start_attached(
                    pending.ghostty.with_timings(quick_reconnect),
                    self.attachment.clone(),
                    stream,
                )
                .expect("attached mirror");
            state.promote();
            state
        }

        fn session(&self) -> &paneflow_config::schema::SessionId {
            &self.created.manifest.session
        }

        fn runs(&self, command: &str) {
            self.host
                .input(self.session(), None, format!("{command}\r").into_bytes())
                .expect("the shell reads a command");
        }

        fn runs_and_exits(&self, command: &str) {
            let whatever_it_returned = if cfg!(windows) { "&" } else { ";" };
            self.runs(&format!("{command}{whatever_it_returned} exit"));
        }

        fn prints(&self, bytes: usize, last: &str) -> String {
            print_file(self.home.path(), "flood", &(filler(bytes) + last + "\r\n"))
        }

        #[cfg(windows)]
        fn floods_until_interrupted(&self) -> String {
            let print = self.prints(128 * 1024, "FLOOD");
            format!("for /L %i in (1,1,2000000000) do @{print}")
        }

        #[cfg(unix)]
        fn floods_until_interrupted(&self) -> String {
            const SINGLE_PROGRAM_A_SIGNAL_NEVER_MISSES: &str = "yes";
            format!("{SINGLE_PROGRAM_A_SIGNAL_NEVER_MISSES} {}", "e".repeat(70))
        }

        fn writes(&self, parts: &[&str]) -> String {
            print_file(self.home.path(), "output", &parts.concat())
        }

        fn floods(&self, bytes: usize) -> String {
            let end = format!("FLOODED_{bytes}_END");
            self.types(&[&filler(bytes), &end]);
            eventually_or_else(
                || self.saying("the program never ended its flood"),
                || self.text().contains(&end),
            );
            end
        }

        fn asks(&self, requests: &[&str], end: &str) {
            self.types(&[&requests.concat(), end]);
            eventually("the server never read the requests", || {
                self.text().contains(end)
            });
        }

        fn types(&self, parts: &[&str]) {
            let on_a_line_the_prompt_never_redraws = "\r\n";
            self.runs(&self.writes(&[&parts.concat(), on_a_line_the_prompt_never_redraws]));
        }

        #[cfg(windows)]
        fn runs_commands_without_naming_them_in_the_title(&self) {
            std::fs::write(
                self.home.path().join(TITLE_KEEPER),
                "@echo off\r\necho TITLE_KEPT\r\n:next\r\nset /p command=\r\n%command%\r\ngoto next\r\n",
            )
            .expect("the script");
            self.runs(&[".", TITLE_KEEPER].join(std::path::MAIN_SEPARATOR_STR));
            eventually("the script never started", || {
                self.text().contains("TITLE_KEPT")
            });
        }

        fn just_printed(&self, marker: &str) -> bool {
            const MORE_THAN_THE_COLORS_TOLD_AFTER_IT: usize = 32 * 1024;
            let journal = self.host.data_source(self.session(), None).unwrap().2;
            let recent = journal
                .end_offset()
                .saturating_sub(MORE_THAN_THE_COLORS_TOLD_AFTER_IT as u64);
            journal
                .read(recent, MORE_THAN_THE_COLORS_TOLD_AFTER_IT)
                .is_ok_and(|slice| String::from_utf8_lossy(&slice.data).contains(marker))
        }

        fn beside(&self, pane: &GhosttySession, what: &str) -> String {
            let last_lines = |text: String| -> Vec<String> {
                let lines: Vec<_> = text.trim_end().lines().map(str::to_owned).collect();
                lines[lines.len().saturating_sub(3)..].to_vec()
            };
            let shown = pane.screen_text().map(last_lines);
            let kept = last_lines(self.text());
            format!("{what}: it shows {shown:?} and the server keeps {kept:?}")
        }

        fn saying(&self, what: &str) -> String {
            let journal = self.host.data_source(self.session(), None).unwrap().2;
            let end = journal.end_offset();
            let printed = journal
                .read(end.saturating_sub(256), 256)
                .map(|slice| String::from_utf8_lossy(&slice.data).into_owned());
            let live = self
                .host
                .inspect(self.session())
                .map(|summary| summary.live);
            format!("{what}: live {live:?}, {end} bytes, last {printed:?}")
        }

        fn text(&self) -> String {
            self.host
                .text(self.session())
                .map(|answer| answer.text)
                .unwrap_or_default()
        }

        fn screen(&self) -> Content {
            let checkpoint = self
                .host
                .checkpoint(self.session(), None)
                .expect("checkpoint");
            let mut terminal = data_stream::restore_snapshot(
                &checkpoint.snapshot,
                paneflow_host::CellSize {
                    width: 8,
                    height: 16,
                },
                10_000,
                ghostty::TerminalAppearance::default(),
            )
            .expect("the checkpoint decodes");
            content_from_ghostty(terminal.snapshot().expect("the server screen"))
        }
    }

    impl Drop for HostedShell {
        fn drop(&mut self) {
            let _ = self.host.stop(self.session(), None);
            if let Some(server) = self.server.take() {
                let _ = server.stop();
            }
        }
    }

    fn opened_view(attachment: &HostAttachment) -> GhosttySession {
        let stream = attachment
            .route
            .open_stream(&attachment.session)
            .expect("the stream of the view");
        let (view, pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        view.start_attached(
            pending.with_timings(quick_reconnects()),
            attachment.clone(),
            stream,
        )
        .expect("the view attaches");
        view.promote();
        view
    }

    fn drawn_images(view: &GhosttySession) -> Vec<(i32, i32, u32, u32, Vec<u8>)> {
        view.kitty_placements()
            .iter()
            .map(|placed| {
                (
                    placed.col,
                    placed.row,
                    placed.width,
                    placed.height,
                    placed.image.as_bytes(0).expect("one frame").to_vec(),
                )
            })
            .collect()
    }

    fn a_png_of_two_by_two(blue: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, blue]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn a_program_shows_images_to(
        host: &paneflow_host::SessionHost,
        attachment: &HostAttachment,
        folder: &std::path::Path,
    ) {
        use base64::Engine as _;

        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let named = |path: &std::path::Path| encode(path.as_os_str().as_encoded_bytes());
        let picture = folder.join("picture.png");
        std::fs::write(&picture, a_png_of_two_by_two(20)).unwrap();
        let temporary = tempfile::Builder::new()
            .prefix("tty-graphics-protocol-")
            .tempfile()
            .unwrap()
            .into_temp_path();
        std::fs::write(&temporary, [255, 0, 30, 255].repeat(4)).unwrap();
        let runs = |name: &str, text: &str| {
            let command = print_file(folder, name, text);
            host.input(
                &attachment.session,
                None,
                format!("{command}\r").into_bytes(),
            )
            .expect("the shell reads a command");
        };
        let early = opened_view(attachment);
        let at = "\x1b[2J\x1b[2;3H";
        let shown = [
            (
                "stream",
                10,
                format!("a=T,f=100,i=1,q=2;{}", encode(&a_png_of_two_by_two(10))),
            ),
            (
                "file",
                20,
                format!("a=T,f=100,t=f,i=2,q=2;{}", named(&picture)),
            ),
            (
                "temporary",
                30,
                format!("a=T,f=32,s=2,v=2,t=t,i=3,q=2;{}", named(&temporary)),
            ),
        ];
        for (name, blue, command) in shown {
            runs(name, &format!("{at}\x1b_G{command}\x1b\\"));
            let image = [blue, 0, 255, 255].repeat(4);
            eventually_or_else(
                || format!("{name}: the window draws {:?}", drawn_images(&early)),
                || matches!(&drawn_images(&early)[..], [only] if only.4 == image),
            );
            let late = opened_view(attachment);
            eventually_or_else(
                || format!("{name}: a later window draws {:?}", drawn_images(&late)),
                || drawn_images(&late) == drawn_images(&early),
            );
            runs("delete", "\x1b_Ga=d,d=A,q=2\x1b\\");
            for (view, whose) in [(&early, "first"), (&late, "later")] {
                eventually_or_else(
                    || format!("{name}: the {whose} window keeps a deleted image"),
                    || drawn_images(view).is_empty(),
                );
            }
            let after = opened_view(attachment);
            assert!(drawn_images(&after).is_empty(), "{name}");
            late.shutdown();
            after.shutdown();
        }
        assert!(!temporary.exists(), "the server takes the temporary file");
        assert!(picture.exists());
        early.shutdown();
    }

    #[test]
    fn every_window_draws_the_images_a_program_sends_or_names_by_a_file() {
        let shell = HostedShell::open(paneflow_host::HostTimings::default());
        a_program_shows_images_to(&shell.host, &shell.attachment, shell.home.path());
    }

    #[test]
    fn a_window_draws_the_images_of_a_terminal_on_another_server() {
        let tapped = TappedHost::open();
        a_program_shows_images_to(&tapped.host, &tapped.attachment, tapped._home.path());
    }

    fn filler(bytes: usize) -> String {
        let line = format!("{}\r\n", "e".repeat(70));
        line.repeat(bytes / line.len())
    }

    fn prints_once(marker: &str) -> String {
        let (start, end) = marker.split_at(marker.len() / 2);
        let gap = if cfg!(windows) { "^" } else { "''" };
        format!("echo {start}{gap}{end}\r")
    }

    fn eventually(what: &str, reached: impl FnMut() -> bool) {
        eventually_or_else(|| what.to_owned(), reached);
    }

    fn eventually_or_else(what: impl Fn() -> String, mut reached: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(90);
        while !reached() {
            assert!(Instant::now() < deadline, "{}", what());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn take_events(
        state: &mut crate::terminal::pty_session::TerminalState,
        events: &mut crate::terminal::pty_session::TerminalBackendEvents,
    ) {
        use futures::{FutureExt, StreamExt};
        while let Some(Some(event)) = events.next().now_or_never() {
            state.process_backend_event(event);
        }
    }

    fn shown_by(pane: &GhosttySession) -> String {
        let screen = pane.screen_text().unwrap_or_default();
        let screen = screen.trim_end();
        match pane.extract_scrollback() {
            Some(history) => format!("{history}\n{screen}"),
            None => screen.to_owned(),
        }
    }

    fn a_pane_behind_when_its_program_ends(output_tail_bytes: usize, flood_bytes: usize) {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings {
            output_tail_bytes,
            ..paneflow_host::HostTimings::default()
        });
        let (mut state, mut events) = shell.pane();
        let pane = state.ghostty_session();

        let held = pane.hold_runtime_for_test();
        let print = shell.prints(flood_bytes, "FINAL_LINE");
        shell.runs_and_exits(&print);
        eventually_or_else(
            || shell.saying("the program never ended"),
            || {
                shell
                    .host
                    .inspect(shell.session())
                    .is_ok_and(|summary| !summary.live)
                    && shell
                        .host
                        .output_stream(shell.session(), None)
                        .is_ok_and(|stream| stream.is_err())
            },
        );
        std::thread::sleep(paneflow_host::HostTimings::default().tail_release_grace * 2);
        let server = shell.text();
        assert!(server.contains("FINAL_LINE"), "{server}");
        assert!(held.still_held());
        held.release();

        eventually("the pane never learned that its program ended", || {
            take_events(&mut state, &mut events);
            matches!(state.host_link, HostLinkState::Ended(_))
        });
        let shown = shown_by(&pane);
        assert_eq!(
            shown.lines().rev().take(40).collect::<Vec<_>>(),
            server.lines().rev().take(40).collect::<Vec<_>>(),
            "the ended pane shows the last output the server holds"
        );
        pane.shutdown();
    }

    #[test]
    fn a_pane_closed_for_being_behind_when_its_program_ends_shows_the_final_screen() {
        a_pane_behind_when_its_program_ends(64 * 1024, 1024 * 1024);
    }

    #[test]
    fn a_pane_still_reading_when_the_server_frees_the_ended_output_shows_the_final_screen() {
        a_pane_behind_when_its_program_ends(8 * 1024 * 1024, 1024 * 1024);
    }

    #[test]
    fn a_pane_whose_display_queue_stays_full_shows_what_its_program_prints_next() {
        const LONGER_THAN_A_FULL_QUEUE_WAS_ENDURED: Duration = Duration::from_secs(8);
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings::default());
        let (mut state, mut events) = shell.pane();
        let pane = state.ghostty_session();

        let held = pane.hold_runtime_for_test();
        while pane.set_default_cursor(ghostty::CursorShape::Block, true) {}
        shell
            .host
            .clear_history(shell.session(), None)
            .expect("the server clears its history");
        std::thread::sleep(LONGER_THAN_A_FULL_QUEUE_WAS_ENDURED);
        assert!(held.still_held());
        held.release();

        shell.types(&["PRINTED_AFTER_THE_WAIT"]);
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut screen = String::new();
        while !screen.contains("PRINTED_AFTER_THE_WAIT") && Instant::now() < deadline {
            take_events(&mut state, &mut events);
            screen = pane.screen_text().unwrap_or_default();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            screen.contains("PRINTED_AFTER_THE_WAIT"),
            "the pane is {:?} and still shows {screen:?} while the server shows {:?}",
            state.host_link,
            shell.text()
        );
        pane.shutdown();
    }

    #[test]
    fn a_reader_waiting_for_room_ends_when_the_mirror_thread_panics() {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings::default());
        let (state, _events) = shell.pane();
        let pane = state.ghostty_session();
        let mailbox = Arc::clone(&pane.inner.mailbox);

        let held = pane.hold_runtime_for_test();
        assert!(
            mailbox
                .try_send_control(RuntimeMessage::PanicForTest)
                .is_ok()
        );
        while pane.set_default_cursor(ghostty::CursorShape::Block, true) {}
        let (ended, reader_ended) = sync_channel(1);
        std::thread::spawn(move || {
            let link = HostLinkShared::default();
            while send_control_when_there_is_room(
                &mailbox,
                &link,
                RuntimeMessage::StallForTest(Duration::ZERO),
            ) {}
            let _ = ended.send(());
        });
        assert!(held.still_held());
        held.release();

        reader_ended
            .recv_timeout(Duration::from_secs(60))
            .expect("the reader still waits for a mirror thread that is gone");
    }

    #[test]
    fn ctrl_c_typed_while_a_flooded_pane_reopens_stops_the_program_and_the_screen_catches_up() {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings {
            output_tail_bytes: 64 * 1024,
            checkpoint_admission_deadline: Duration::from_millis(50),
            ..paneflow_host::HostTimings::default()
        });
        let (mut state, mut events) = shell.pane();
        let pane = state.ghostty_session();

        let held = pane.hold_runtime_for_test();
        shell.runs(&shell.floods_until_interrupted());
        let journal = shell.host.data_source(shell.session(), None).unwrap().2;
        eventually_or_else(
            || shell.saying("the program never flooded its pane"),
            || journal.end_offset() > 1024 * 1024,
        );
        let full_staging = [
            shell.host.checkpoint(shell.session(), None).unwrap(),
            shell.host.checkpoint(shell.session(), None).unwrap(),
        ];
        assert!(held.still_held());
        held.release();
        eventually("the pane never tried to reopen its stream", || {
            take_events(&mut state, &mut events);
            shell.host.resource_report().checkpoints.refused > 0
                && state.host_link == HostLinkState::CatchingUp
        });

        assert_eq!(
            state.write_to_pty(b"\x03".to_vec()),
            crate::terminal::pty_session::BackendInputResult::Accepted,
            "a flooded pane still takes Ctrl+C: {:?}",
            state.host_link
        );
        eventually("Ctrl+C never stopped the program", || {
            let before = journal.end_offset();
            std::thread::sleep(Duration::from_millis(300));
            journal.end_offset() == before
        });
        assert_eq!(
            state.write_to_pty(prints_once("PF_TYPED_ONCE").into_bytes()),
            crate::terminal::pty_session::BackendInputResult::Accepted,
            "{:?}",
            state.host_link
        );
        eventually("the typed command never ran", || {
            shell.text().contains("PF_TYPED_ONCE")
        });
        take_events(&mut state, &mut events);
        assert_eq!(
            state.host_link,
            HostLinkState::CatchingUp,
            "the keys arrived while the pane was still reopening"
        );
        drop(full_staging);

        eventually("the pane never attached again", || {
            take_events(&mut state, &mut events);
            state.host_link == HostLinkState::Attached
                && pane
                    .screen_text()
                    .is_some_and(|screen| screen.contains("PF_TYPED_ONCE"))
        });
        assert_eq!(
            shell.text().matches("PF_TYPED_ONCE").count(),
            1,
            "the shell ran the command once"
        );
        let mut screens = (String::new(), String::new());
        let same = |screens: &mut (String, String)| {
            let server = shell.screen();
            let (shown, _) =
                pane.render_content(TerminalWindowSize::new(80, 24, 8, 16), 0, 23, false);
            *screens = (
                format!("{:?} {:?}", shown.cursor, shown.cells),
                format!("{:?} {:?}", server.cursor, server.cells),
            );
            screens.0 == screens.1
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !same(&mut screens) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            screens.0, screens.1,
            "the reopened screen is the server's screen"
        );
        pane.shutdown();
    }

    #[test]
    fn output_older_than_a_newer_snapshot_never_lands_on_top_of_it() {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings::default());
        let (state, _events) = shell.pane();
        let pane = state.ghostty_session();
        let snapshot = || {
            let checkpoint = shell.host.checkpoint(shell.session(), None).unwrap();
            RuntimeMessage::RestoreCheckpoint {
                snapshot: CheckpointPayload::new(checkpoint.snapshot.clone()),
            }
        };
        eventually("the shell never showed its prompt", || {
            !shell.text().trim().is_empty()
        });

        let mailbox = &pane.inner.mailbox;
        let mut older = mailbox.take_output_buffer().expect("an output buffer");
        older.clear();
        older.extend_from_slice(b"\r\nOLDER_THAN_THE_SNAPSHOT");
        let held = pane.hold_runtime_for_test();
        assert!(mailbox.try_send_control(snapshot()).is_ok());
        assert!(mailbox.send_output(older));
        shell.runs("echo PF_NEWER");
        eventually("the shell never answered", || {
            shell.text().matches("PF_NEWER").count() >= 2
        });
        assert!(mailbox.try_send_control(snapshot()).is_ok());
        assert!(held.still_held());
        held.release();

        eventually("the newer snapshot never reached the pane", || {
            pane.screen_text()
                .is_some_and(|screen| screen.contains("PF_NEWER"))
        });
        let shown = pane.screen_text().unwrap_or_default();
        assert!(!shown.contains("OLDER_THAN_THE_SNAPSHOT"), "{shown}");
        pane.shutdown();
    }

    struct Copy {
        text: &'static str,
        base64: &'static str,
    }

    const READ_COPY: Copy = Copy {
        text: "read copy",
        base64: "cmVhZCBjb3B5",
    };
    const REPLACED_COPY: Copy = Copy {
        text: "replaced copy",
        base64: "cmVwbGFjZWQgY29weQ==",
    };
    const LAST_COPY: Copy = Copy {
        text: "last copy",
        base64: "bGFzdCBjb3B5",
    };

    fn notifies(body: &str) -> String {
        format!("\x1b]9;{body}\x07")
    }

    fn copies(copy: &Copy) -> String {
        format!("\x1b]52;c;{}\x07", copy.base64)
    }

    fn a_shell_whose_panes_fall_behind_after_64_kib() -> HostedShell {
        HostedShell::open(paneflow_host::HostTimings {
            output_tail_bytes: 64 * 1024,
            checkpoint_admission_deadline: Duration::from_millis(50),
            ..paneflow_host::HostTimings::default()
        })
        .of_a_server_without_announcements()
    }

    struct CutOff {
        _full_staging: Box<dyn std::any::Any>,
    }

    fn cut_off(
        shell: &HostedShell,
        pane: &GhosttySession,
        mut link: impl FnMut() -> HostLinkState,
        mut flood: impl FnMut(usize) -> String,
    ) -> CutOff {
        eventually("the pane never attached", || {
            link() == HostLinkState::Attached
        });
        let mut bytes = 256 * 1024;
        loop {
            let held = pane.hold_runtime_for_test();
            let end = flood(bytes);
            let full_staging = [(); 2].map(|()| {
                shell
                    .host
                    .checkpoint(shell.session(), None)
                    .expect("a staging slot")
            });
            assert!(held.still_held());
            held.release();
            let mut cut = false;
            eventually("the pane neither caught up nor was cut off", || {
                cut = link() == HostLinkState::CatchingUp;
                cut || pane
                    .screen_text()
                    .is_some_and(|screen| screen.contains(&end))
            });
            if cut {
                return CutOff {
                    _full_staging: Box::new(full_staging),
                };
            }
            bytes *= 2;
        }
    }

    const FLOOD_BYTES: usize = 1024 * 1024;

    #[gpui::test]
    fn a_window_whose_pane_fell_behind_notifies_and_copies_what_the_skipped_text_asked_for(
        cx: &mut gpui::TestAppContext,
    ) {
        let (notified, copied) = a_window_catches_up_after(cx, |_, _| {}, |_, _| {});
        assert_eq!(notified, ["read in time", "build finished"]);
        assert_eq!(copied, LAST_COPY.text);
    }

    #[gpui::test]
    fn a_skipped_copy_never_replaces_what_the_user_copied_in_paneflow_since(
        cx: &mut gpui::TestAppContext,
    ) {
        let (notified, copied) = a_window_catches_up_after(
            cx,
            |_, _| {},
            |_, cx| {
                cx.update(|_, cx| {
                    crate::user_clipboard::copy(cx, gpui::ClipboardItem::new_string("mine".into()));
                });
            },
        );
        assert_eq!(notified, ["read in time", "build finished"]);
        assert_eq!(copied, "mine");
    }

    #[gpui::test]
    fn a_skipped_copy_never_replaces_what_the_user_copied_in_another_app_since(
        cx: &mut gpui::TestAppContext,
    ) {
        let (notified, copied) = a_window_catches_up_after(
            cx,
            |_, _| {},
            |_, cx| {
                cx.deactivate_window();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string("theirs".into()));
                cx.update(|window, _| window.activate_window());
                cx.run_until_parked();
            },
        );
        assert_eq!(notified, ["read in time", "build finished"]);
        assert_eq!(copied, "theirs");
    }

    #[gpui::test]
    fn a_window_left_and_entered_again_without_drawing_a_frame_drops_a_skipped_copy(
        cx: &mut gpui::TestAppContext,
    ) {
        let stop_drawing = |view: &gpui::Entity<crate::terminal::TerminalView>,
                            cx: &mut gpui::VisualTestContext| {
            cx.skip_drawing();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            view.update(cx, |view, _| view.apply_terminal_focus(true));
        };
        let (notified, copied) = a_window_catches_up_after(cx, stop_drawing, |view, cx| {
            cx.deactivate_window();
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("theirs".into()));
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            view.update(cx, |view, _| view.apply_terminal_focus(true));
        });
        assert_eq!(notified, ["read in time", "build finished"]);
        assert_eq!(copied, "theirs");
    }

    fn a_window_catches_up_after(
        cx: &mut gpui::TestAppContext,
        before: impl FnOnce(&gpui::Entity<crate::terminal::TerminalView>, &mut gpui::VisualTestContext),
        meanwhile: impl FnOnce(
            &gpui::Entity<crate::terminal::TerminalView>,
            &mut gpui::VisualTestContext,
        ),
    ) -> (Vec<String>, String) {
        use crate::terminal::{TerminalEvent, TerminalView};
        use gpui::Focusable as _;

        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = a_shell_whose_panes_fall_behind_after_64_kib();
        let state = shell.attached_state();
        let pane = state.ghostty_session();
        let notified = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = notified.clone();
        let (view, cx) =
            cx.add_window_view(|_, cx| TerminalView::from_state_for_test(1, state, cx));
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&view.focus_handle(cx), cx);
            cx.subscribe(&view, move |_, event: &TerminalEvent, _| {
                if let TerminalEvent::ProgramNotification { body, .. } = event {
                    heard.borrow_mut().push(body.clone());
                }
            })
            .detach();
        });
        cx.run_until_parked();
        let copied = |cx: &mut gpui::VisualTestContext| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        };

        shell.types(&[&notifies("read in time"), &copies(&READ_COPY)]);
        eventually("the pane never followed its program", || {
            cx.run_until_parked();
            !notified.borrow().is_empty() && copied(cx) == READ_COPY.text
        });

        before(&view, cx);
        let behind = cut_off(
            &shell,
            &pane,
            || {
                cx.run_until_parked();
                view.read_with(cx, |view, _| view.terminal.host_link.clone())
            },
            |bytes| shell.floods(bytes),
        );
        shell.asks(
            &[
                &copies(&REPLACED_COPY),
                &notifies("build finished"),
                &copies(&LAST_COPY),
            ],
            "ASKED_WHILE_BEHIND",
        );
        meanwhile(&view, cx);
        drop(behind);
        eventually_or_else(
            || shell.beside(&pane, "the pane never caught up"),
            || {
                cx.run_until_parked();
                pane.screen_text()
                    .is_some_and(|screen| screen.contains("ASKED_WHILE_BEHIND"))
            },
        );
        shell.types(&["READ_AFTERWARDS"]);
        eventually("the pane never read on after it caught up", || {
            cx.run_until_parked();
            pane.screen_text()
                .is_some_and(|screen| screen.contains("READ_AFTERWARDS"))
        });
        let last = "nothing left to read";
        shell.types(&[&notifies(last)]);
        eventually("the window never heard the last notification", || {
            cx.run_until_parked();
            notified.borrow().iter().any(|body| body == last)
        });

        pane.shutdown();
        let mut notified = notified.borrow().clone();
        assert_eq!(notified.pop().as_deref(), Some(last), "{notified:?}");
        (notified, copied(cx))
    }

    struct WatchedPane {
        state: crate::terminal::pty_session::TerminalState,
        events: crate::terminal::pty_session::TerminalBackendEvents,
    }

    impl WatchedPane {
        fn of(shell: &mut HostedShell, focused: bool) -> Self {
            let mut state = shell.attached_state();
            state.set_terminal_focused(focused);
            let events = state.take_backend_events();
            Self { state, events }
        }

        fn shows(&mut self, marker: &str) {
            eventually(marker, || {
                take_events(&mut self.state, &mut self.events);
                self.state
                    .ghostty_session()
                    .screen_text()
                    .is_some_and(|screen| screen.contains(marker))
            });
            take_events(&mut self.state, &mut self.events);
        }

        fn cut_off(&mut self, shell: &HostedShell, flood: impl FnMut(usize) -> String) -> CutOff {
            let Self { state, events } = self;
            let pane = state.ghostty_session();
            cut_off(
                shell,
                &pane,
                || {
                    take_events(state, events);
                    state.host_link.clone()
                },
                flood,
            )
        }

        fn falls_behind_while(&mut self, shell: &HostedShell, output: &[&str], end: &str) {
            let behind = self.cut_off(shell, |bytes| shell.floods(bytes));
            shell.asks(output, end);
            drop(behind);
            self.shows(end);
        }

        fn notified(&self) -> Vec<&str> {
            self.state
                .pending_notifications
                .iter()
                .map(|asked| asked.body.as_str())
                .collect()
        }
    }

    #[test]
    fn a_pane_that_falls_behind_twice_and_one_that_never_does_each_hear_a_request_once() {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open(paneflow_host::HostTimings {
            output_tail_bytes: FLOOD_BYTES / 4,
            checkpoint_admission_deadline: Duration::from_millis(50),
            ..paneflow_host::HostTimings::default()
        })
        .of_a_server_without_announcements();
        let mut slow = WatchedPane::of(&mut shell, true);
        let mut prompt = WatchedPane::of(&mut shell, true);
        shell.types(&[&notifies("read"), &copies(&READ_COPY), "READ_IN_TIME"]);
        slow.shows("READ_IN_TIME");
        prompt.shows("READ_IN_TIME");

        let half_of_what_the_server_keeps = filler(FLOOD_BYTES / 8);
        for requests in [
            [
                copies(&REPLACED_COPY),
                notifies("first build"),
                copies(&LAST_COPY),
            ]
            .concat(),
            [notifies("second build"), copies(&REPLACED_COPY)].concat(),
        ] {
            let flood = prompt.notified().len();
            let behind = slow.cut_off(&shell, |bytes| {
                let mut end = String::new();
                for step in 0..bytes / half_of_what_the_server_keeps.len() + 1 {
                    end = format!("STEP_{flood}_{bytes}_{step}_END");
                    shell.types(&[&half_of_what_the_server_keeps, &end]);
                    prompt.shows(&end);
                }
                end
            });
            let asked = format!("ASKED_{flood}");
            shell.asks(&[&requests], &asked);
            prompt.shows(&asked);
            drop(behind);
            slow.shows(&asked);
        }
        shell.types(&[&copies(&READ_COPY), "READ_AFTERWARDS"]);
        slow.shows("READ_AFTERWARDS");
        prompt.shows("READ_AFTERWARDS");

        let notified = ["read", "first build", "second build"];
        assert_eq!(slow.notified(), notified);
        assert_eq!(prompt.notified(), notified);
        assert_eq!(
            slow.state.pending_clipboard_ops,
            [&READ_COPY, &LAST_COPY, &REPLACED_COPY, &READ_COPY].map(|copy| copy.text)
        );
        assert_eq!(
            prompt.state.pending_clipboard_ops,
            [
                &READ_COPY,
                &REPLACED_COPY,
                &LAST_COPY,
                &REPLACED_COPY,
                &READ_COPY
            ]
            .map(|copy| copy.text)
        );
        slow.state.ghostty_session().shutdown();
        prompt.state.ghostty_session().shutdown();
    }

    fn a_pane_hears_once_what_it_missed_when_its_resume_is_cut(
        runs_of_cuts: &[Vec<usize>],
        falls_behind: bool,
    ) {
        const HELD_BYTES: usize = 64 * 1024;
        let _accounting = checkpoint_accounting_lock();
        let cuts =
            crate::test_server::AnswerCuts::to_what(|sent| sent.starts_with(b"GET /api/data "));
        let mut shell = HostedShell::open(paneflow_host::HostTimings {
            output_tail_bytes: HELD_BYTES,
            ..paneflow_host::HostTimings::default()
        })
        .watched_without_announcements_through(&cuts);
        for runs in runs_of_cuts.chunks(MAX_NOTIFICATIONS_PER_WINDOW) {
            hears_once_after_each_of(
                runs,
                &cuts,
                &mut shell,
                falls_behind.then_some(4 * HELD_BYTES),
            );
        }
    }

    fn hears_once_after_each_of(
        runs_of_cuts: &[Vec<usize>],
        cuts: &crate::test_server::AnswerCuts,
        shell: &mut HostedShell,
        flood: Option<usize>,
    ) {
        let mut pane = WatchedPane::of(shell, true);
        pane.state.focused_since = Instant::now().checked_sub(Duration::from_secs(60));
        let attached = format!("ATTACHED_{}_END", runs_of_cuts[0][0]);
        shell.types(&[&attached]);
        pane.shows(&attached);
        for run in runs_of_cuts {
            let (at, made) = (run[0], cuts.made());
            let (body, text) = (format!("build {at}"), format!("copy {at}"));
            let copy = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, &text);
            cuts.refuse_past_the_plan(true);
            cuts.cut_the_last_to_ask();
            let end = format!("ASKED_{at}_END");
            shell.asks(
                &[
                    &format!("\x1b]52;c;{copy}\x07"),
                    &notifies(&body),
                    &filler(8 * 1024),
                ],
                &end,
            );
            cuts.plan(run);
            eventually(&format!("no cut from {at}"), || {
                cuts.made() == made + run.len()
            });
            if let Some(bytes) = flood {
                shell.floods(bytes);
                cuts.plan(run);
                eventually("the pane never tried again", || cuts.is_plan_done());
            }
            cuts.refuse_past_the_plan(false);
            let after = format!("AFTER_{at}_END");
            shell.types(&[&after]);
            pane.shows(&after);
            assert_eq!(pane.notified(), [body], "cuts from {at}");
            assert_eq!(pane.state.pending_clipboard_ops, [text], "cuts from {at}");
            pane.state.pending_notifications.clear();
            pane.state.pending_clipboard_ops.clear();
        }
        pane.state.ghostty_session().shutdown();
    }

    #[test]
    fn a_resume_cut_at_every_byte_and_eight_times_in_a_row_neither_loses_nor_repeats_a_request() {
        a_pane_hears_once_what_it_missed_when_its_resume_is_cut(
            &(0..32)
                .map(|run| (8 * run..8 * (run + 1)).collect())
                .collect::<Vec<_>>(),
            false,
        );
    }

    #[test]
    fn a_pane_that_fell_behind_while_its_resume_was_cut_still_hears_a_request_once() {
        a_pane_hears_once_what_it_missed_when_its_resume_is_cut(
            &(0..256)
                .step_by(16)
                .chain([5_000])
                .map(|at| vec![at, at])
                .collect::<Vec<_>>(),
            true,
        );
    }

    #[test]
    fn a_skipped_copy_needs_the_same_focus_and_policy_as_a_read_one() {
        use paneflow_config::schema::Osc52ClipboardConfig;
        let _accounting = checkpoint_accounting_lock();
        let mut shell = a_shell_whose_panes_fall_behind_after_64_kib();
        for (focused, policy, end) in [
            (false, Osc52ClipboardConfig::Copy, "UNFOCUSED_FLOOD"),
            (true, Osc52ClipboardConfig::Off, "FORBIDDEN_FLOOD"),
        ] {
            let mut pane = WatchedPane::of(&mut shell, focused);
            pane.state.osc52_policy = policy;
            pane.state.promote();
            pane.falls_behind_while(&shell, &[&copies(&LAST_COPY), &notifies(end)], end);
            pane.state.set_terminal_focused(true);
            shell.types(&["AFTER_", end]);
            pane.shows(&format!("AFTER_{end}"));
            assert_eq!(pane.notified(), [end], "the pane did catch up");
            assert!(pane.state.pending_clipboard_ops.is_empty(), "{end}");
            pane.state.ghostty_session().shutdown();
        }
    }

    #[test]
    fn a_pane_behind_when_its_program_ends_still_notifies() {
        let _accounting = checkpoint_accounting_lock();
        let mut shell = a_shell_whose_panes_fall_behind_after_64_kib();
        let mut pane = WatchedPane::of(&mut shell, true);
        let held = pane.state.ghostty_session().hold_runtime_for_test();
        let filler = filler(FLOOD_BYTES);
        let print = shell.writes(&[
            &filler,
            &notifies("build finished"),
            &filler[..2 * 64 * 1024],
        ]);
        shell.runs_and_exits(&print);
        eventually_or_else(
            || shell.saying("the program never ended"),
            || {
                shell
                    .host
                    .inspect(shell.session())
                    .is_ok_and(|summary| !summary.live)
            },
        );
        assert!(held.still_held());
        held.release();
        eventually("the pane never learned that its program ended", || {
            take_events(&mut pane.state, &mut pane.events);
            matches!(pane.state.host_link, HostLinkState::Ended(_))
        });
        assert_eq!(pane.notified(), ["build finished"]);
        pane.state.ghostty_session().shutdown();
    }

    #[derive(Debug, PartialEq)]
    struct ShownFacts {
        title: String,
        folder: Option<String>,
        percent: Option<u8>,
    }

    impl ShownFacts {
        fn of(title: &str, folder: &str, percent: Option<u8>) -> Self {
            Self {
                title: title.to_owned(),
                folder: Some(folder.to_owned()),
                percent,
            }
        }
    }

    #[cfg(windows)]
    const TITLE_KEEPER: &str = "keep-title.cmd";
    const FACTS_READ_IN_TIME: &str =
        "\x1b]2;old title\x07\x1b]7;file:///old_folder\x07\x1b]9;4;1;40\x07";

    #[gpui::test]
    fn a_window_whose_pane_fell_behind_shows_the_title_folder_and_progress_of_the_skipped_text(
        cx: &mut gpui::TestAppContext,
    ) {
        a_window_catches_up_with_facts(
            cx,
            "\x1b]2;new title\x07\x1b]7;file:///new_folder\x07\x1b]9;4;1;70\x07",
            &ShownFacts::of("new title", "/new_folder", Some(70)),
        );
    }

    #[gpui::test]
    fn a_window_whose_pane_fell_behind_clears_the_title_and_progress_the_skipped_text_cleared(
        cx: &mut gpui::TestAppContext,
    ) {
        a_window_catches_up_with_facts(
            cx,
            "\x1b]2;\x07\x1b]9;4;0\x07",
            &ShownFacts::of("", "/old_folder", None),
        );
    }

    #[test]
    fn facts_never_bring_back_an_old_progress_nor_touch_what_the_program_never_set() {
        use data_stream::{CurrentFacts, CurrentProgress, CurrentProgressState};
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let mut events = state.take_backend_events();
        let inner = state.ghostty_session().inner.clone();
        let progress = |percent, age: Duration| {
            Some(CurrentProgress {
                state: CurrentProgressState::Set,
                percent: Some(percent),
                age_ms: u64::try_from(age.as_millis()).unwrap(),
            })
        };
        let mut after = |facts: CurrentFacts| {
            show_program_facts(&inner, facts, Instant::now());
            take_events(&mut state, &mut events);
            ShownFacts {
                title: state.title.clone(),
                folder: state.reported_cwd.clone(),
                percent: state.progress.and_then(|report| report.percent),
            }
        };

        assert_eq!(
            after(CurrentFacts {
                title: Some("set".into()),
                cwd: Some("/set".into()),
                progress: progress(40, Duration::ZERO),
                lost_inputs: None,
                remote_generation: None,
            }),
            ShownFacts::of("set", "/set", Some(40))
        );
        assert_eq!(
            after(CurrentFacts {
                progress: progress(70, crate::terminal::pty_session::PROGRESS_STALE_AFTER),
                ..CurrentFacts::default()
            }),
            ShownFacts::of("set", "/set", None)
        );
        #[cfg(windows)]
        assert_eq!(
            after(CurrentFacts {
                title: Some(r"C:\WINDOWS\system32\cmd.exe".into()),
                ..CurrentFacts::default()
            }),
            ShownFacts::of("set", "/set", None),
            "a title that only names the shell never replaces the one shown"
        );
    }

    #[test]
    fn a_folder_reported_in_skipped_text_never_hides_the_one_read_from_the_process() {
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let mut events = state.take_backend_events();
        let inner = state.ghostty_session().inner.clone();
        state.child_pid = std::process::id();
        let read_from_the_process = cfg!(unix)
            .then(|| std::env::current_dir().unwrap())
            .map(|cwd| cwd.to_string_lossy().into_owned());

        show_program_facts(
            &inner,
            data_stream::CurrentFacts {
                cwd: Some("/reported".into()),
                ..Default::default()
            },
            Instant::now(),
        );
        take_events(&mut state, &mut events);
        state.child_pid = 0;

        assert_eq!(state.reported_cwd.as_deref(), Some("/reported"));
        assert_eq!(
            state.current_cwd,
            read_from_the_process.or(Some("/reported".into()))
        );
    }

    #[test]
    fn a_folder_reported_by_another_host_is_no_folder_of_this_one() {
        let (mut state, _pending) =
            crate::terminal::pty_session::TerminalState::new_pending(80, 24);
        let mut events = state.take_backend_events();
        let inner = state.ghostty_session().inner.clone();
        state.on_another_host = true;
        state.current_cwd = Some("/here".into());
        let facts = data_stream::CurrentFacts {
            title: Some("moved".into()),
            cwd: Some("//files.invalid/share".into()),
            ..Default::default()
        };
        show_program_facts(&inner, facts, Instant::now());
        take_events(&mut state, &mut events);
        assert_eq!(state.title, "moved");
        assert_eq!(state.reported_cwd, None);
        assert_eq!(state.current_cwd.as_deref(), Some("/here"));
    }

    fn a_window_catches_up_with_facts(
        cx: &mut gpui::TestAppContext,
        skipped: &str,
        expected: &ShownFacts,
    ) {
        use crate::terminal::TerminalView;

        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = a_shell_whose_panes_fall_behind_after_64_kib();
        let state = shell.attached_state();
        let pane = state.ghostty_session();
        let (view, cx) =
            cx.add_window_view(|_, cx| TerminalView::from_state_for_test(1, state, cx));
        let becomes = |expected: &ShownFacts, cx: &mut gpui::VisualTestContext| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                cx.run_until_parked();
                let shown = view.read_with(cx, |view, _| ShownFacts {
                    title: view.terminal.title.clone(),
                    folder: view.terminal.reported_cwd.clone(),
                    percent: view.terminal.progress.and_then(|report| report.percent),
                });
                if shown == *expected || Instant::now() >= deadline {
                    assert_eq!(shown, *expected);
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        #[cfg(windows)]
        shell.runs_commands_without_naming_them_in_the_title();
        shell.types(&[FACTS_READ_IN_TIME]);
        becomes(&ShownFacts::of("old title", "/old_folder", Some(40)), cx);
        for attempt in 0.. {
            let behind = cut_off(
                &shell,
                &pane,
                || {
                    cx.run_until_parked();
                    view.read_with(cx, |view, _| view.terminal.host_link.clone())
                },
                |bytes| shell.floods(bytes),
            );
            let end = format!("ASKED_WHILE_BEHIND_{attempt}_END");
            let asked = Instant::now();
            shell.asks(&[skipped], &end);
            drop(behind);
            eventually_or_else(
                || shell.beside(&pane, "the pane never caught up"),
                || {
                    cx.run_until_parked();
                    pane.screen_text()
                        .is_some_and(|screen| screen.contains(&end))
                },
            );
            let caught_up_before_the_progress_went_stale =
                asked.elapsed() < crate::terminal::pty_session::PROGRESS_STALE_AFTER / 2;
            if caught_up_before_the_progress_went_stale {
                break;
            }
        }
        becomes(expected, cx);
        pane.shutdown();
    }

    fn shown_rows(view: &crate::terminal::TerminalView) -> Vec<String> {
        let content = view
            .terminal
            .ghostty_session()
            .inner
            .state
            .read()
            .content
            .clone();
        content
            .cells
            .chunks(content.cols)
            .map(|row| {
                let text: String = row.iter().map(|cell| cell.c).collect();
                text.trim_end().to_owned()
            })
            .collect()
    }

    fn print_then_wait(shell: &HostedShell, output: &str) -> Vec<String> {
        #[cfg(windows)]
        let (name, script) = {
            const SMALLER_THAN_THE_BUFFER_OF_COPY: usize = 32 * 1024;
            let mut parts = vec![String::new()];
            for line in output.split_inclusive('\n') {
                if parts.last().expect("a part").len() + line.len()
                    > SMALLER_THAN_THE_BUFFER_OF_COPY
                {
                    parts.push(String::new());
                }
                parts.last_mut().expect("a part").push_str(line);
            }
            let copies: Vec<String> = parts.iter().map(|part| shell.writes(&[part])).collect();
            let script = format!(
                "@echo off\r\ncls\r\n{}\r\nset /p _=LAST_LINE\r\n",
                copies.join("\r\n")
            );
            (".\\print.cmd", script)
        };
        #[cfg(unix)]
        let (name, script) = (
            ". ./print.cmd",
            format!("{}\nprintf LAST_LINE\nread -r _\n", shell.writes(&[output])),
        );
        std::fs::write(shell.home.path().join("print.cmd"), script).expect("the script");
        shell.runs(name);
        let mut kept = Vec::new();
        eventually("the server never read every line", || {
            shell.just_printed("LAST_LINE") && {
                kept = shell.text().lines().map(str::to_owned).collect();
                kept.iter().any(|line| line.contains("LAST_LINE"))
            }
        });
        kept
    }

    fn last_line(kept: &[String]) -> usize {
        kept.iter()
            .rposition(|line| line.contains("LAST_LINE"))
            .expect("the last line")
    }

    fn assert_a_reopened_window_shows(
        shell: &mut HostedShell,
        kept: &[String],
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::TerminalView;
        use gpui::AppContext as _;

        let last = last_line(kept);
        shell.stream = None;
        let state = shell.attached_state();
        let view = cx.update(|cx| cx.new(|cx| TerminalView::from_state_for_test(1, state, cx)));
        let content = view.read_with(cx, |view, _| {
            view.terminal
                .ghostty_session()
                .inner
                .state
                .read()
                .content
                .clone()
        });
        let bottom = view.read_with(cx, |view, _| shown_rows(view));
        let last_shown = bottom
            .iter()
            .rposition(|row| row.contains("LAST_LINE"))
            .expect("the window opens on the last line");
        assert_eq!(content.history_size + last_shown, last);
        assert_eq!(bottom[last_shown], kept[last]);

        view.read_with(cx, |view, _| {
            assert!(
                view.terminal
                    .ghostty_session()
                    .scroll_to_viewport_row(0)
                    .is_ok()
            );
        });
        let mut top = Vec::new();
        eventually("the window never reached its first line", || {
            let offset;
            (top, offset) = view.read_with(cx, |view, _| {
                let session = view.terminal.ghostty_session();
                let offset = session.inner.state.read().content.display_offset;
                (shown_rows(view), offset)
            });
            offset == content.history_size
        });
        assert_eq!(top[0], kept[0]);
        view.read_with(cx, |view, _| view.terminal.ghostty_session().shutdown());
    }

    fn read_through_the_api(shell: &HostedShell) -> Vec<String> {
        let hello = ClientHello::local("paneflow-api-test");
        let server = shell.server.as_ref().expect("the server");
        let mut client =
            HostClient::connect(server.endpoint(), &hello).expect("control connection");
        client
            .call("surface.list", serde_json::json!({}))
            .expect("the surfaces");
        let mut pages: Vec<Vec<String>> = Vec::new();
        let mut offset = 0;
        loop {
            let page = client
                .call(
                    "surface.read",
                    serde_json::json!({
                        "session": shell.session(),
                        "lines": 2_000,
                        "offset": offset,
                    }),
                )
                .expect("a page");
            assert_eq!(page["truncated"], false);
            let text = page["text"].as_str().expect("a text");
            pages.push(text.split('\n').map(str::to_owned).collect());
            offset += page["lines"].as_u64().expect("a count");
            if page["eof"] == true {
                break;
            }
        }
        pages.into_iter().rev().flatten().collect()
    }

    fn plain_lines(count: usize) -> String {
        (0..count)
            .map(|line| format!("line {line:05} {}\r\n", "x".repeat(88)))
            .collect()
    }

    #[gpui::test]
    fn a_window_opened_on_a_full_history_of_links_shows_every_line_the_server_keeps(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open_with_cols(paneflow_host::HostTimings::default(), 100);
        let links: String = (0..10_500)
            .map(|line| {
                format!("\x1b]8;;https://example.com/{line}\x1b\\line {line:05}\x1b]8;;\x1b\\\r\n")
            })
            .collect();
        let kept = print_then_wait(&shell, &links);
        let last = last_line(&kept);
        assert!(
            last < 10_000 && kept[0].starts_with("line "),
            "the history must be full by its bytes: {last} lines from {:?}",
            kept[0]
        );
        assert_a_reopened_window_shows(&mut shell, &kept, cx);
    }

    #[gpui::test]
    fn a_larger_history_setting_keeps_every_line_for_a_reopened_window_and_the_api(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open_configured(
            paneflow_host::HostTimings::default(),
            100,
            r#"{"terminal": {"scrollback_lines": 50000}}"#,
            TerminalSurfaceProfile::Normal,
        );
        let written = plain_lines(30_000);
        let kept = print_then_wait(&shell, &written);
        let read = read_through_the_api(&shell);
        for shown in [&kept, &read] {
            let first = shown
                .iter()
                .position(|line| line.starts_with("line 00000 "))
                .expect("the first line is still there");
            assert!(shown[first..].iter().take(30_000).eq(written.lines()));
        }
        assert_a_reopened_window_shows(&mut shell, &kept, cx);
    }

    #[gpui::test]
    fn an_agent_pane_keeps_the_same_ten_thousand_lines_on_the_server_and_in_the_window(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open_configured(
            paneflow_host::HostTimings::default(),
            100,
            r#"{"terminal": {"scrollback_lines": 50000}}"#,
            TerminalSurfaceProfile::Agent,
        );
        let kept = print_then_wait(&shell, &plain_lines(12_000));
        let last = last_line(&kept);
        assert!((9_000..=10_024).contains(&last), "{last} lines");
        assert_a_reopened_window_shows(&mut shell, &kept, cx);
    }

    #[gpui::test]
    fn a_window_opens_on_the_largest_history_in_24_bit_colors(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut shell = HostedShell::open_configured(
            paneflow_host::HostTimings::default(),
            100,
            r#"{"terminal": {"scrollback_lines": 100000}}"#,
            TerminalSurfaceProfile::Normal,
        );
        let colored: String = (0..101_000)
            .map(|line| {
                let [red, green] = [line % 256, line / 256 % 256];
                format!(
                    "\x1b[38;2;{red};{green};7mline {line:06} {}\x1b[0m\r\n",
                    "x".repeat(87)
                )
            })
            .collect();
        let kept = print_then_wait(&shell, &colored);
        assert!(last_line(&kept) > 98_000);
        let copy = shell
            .host
            .checkpoint(shell.session(), None)
            .expect("a copy");
        assert!(copy.snapshot.len() > 64 * 1024 * 1024);
        drop(copy);
        assert_a_reopened_window_shows(&mut shell, &kept, cx);
    }

    struct SlowTunnel {
        reader: Mutex<(paneflow_wire::transport::RecvHalf, usize)>,
        writer: Mutex<paneflow_wire::transport::SendHalf>,
        peer: paneflow_wire::Peer,
        opened: Instant,
    }

    impl paneflow_wire::transport::RemoteStream for SlowTunnel {
        fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            const BYTES_PER_SECOND: f64 = 100_000.0;
            let deadline = Instant::now() + timeout;
            let mut reader = self.reader.lock().unwrap();
            let (recv, received) = &mut *reader;
            let next = self.opened + Duration::from_secs_f64(*received as f64 / BYTES_PER_SECOND);
            std::thread::sleep(next.min(deadline).saturating_duration_since(Instant::now()));
            if next >= deadline {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let room = buffer.len().min(4 * 1024);
            let count = recv.recv(&mut buffer[..room], deadline)?;
            *received += count;
            Ok(count)
        }

        fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
            self.writer.lock().unwrap().send_all(payload, timeout)
        }

        fn break_off(&self) {
            self.peer.break_off();
        }
    }

    struct FarShell {
        shell: HostedShell,
        link: Link,
        watcher: HostClient,
    }

    impl FarShell {
        fn with_a_long_history() -> Self {
            let mut shell = HostedShell::open_with_cols(paneflow_host::HostTimings::default(), 100);
            shell.stream = None;
            let colored: String = (0..11_000)
                .map(|line| {
                    format!(
                        "\x1b[38;2;{};{};7mline {line:06} {}\x1b[0m\r\n",
                        line % 256,
                        line / 256,
                        "x".repeat(87)
                    )
                })
                .collect();
            print_then_wait(&shell, &colored);
            let copy = shell
                .host
                .checkpoint(shell.session(), None)
                .expect("a copy");
            assert!(
                copy.snapshot.len() > 4_000_000,
                "the copy outlasts the test on this link: {}",
                copy.snapshot.len()
            );
            drop(copy);
            let path = shell
                .server
                .as_ref()
                .expect("the server")
                .endpoint()
                .to_path_buf();
            let watcher = HostClient::connect(&path, &ClientHello::local("paneflow-watch-test"))
                .expect("control connection");
            let far = paneflow_wire::Endpoint::remote("lab", move |timeout| {
                let duplex = paneflow_wire::Duplex::connect(&path, timeout)?;
                let peer = duplex.peer();
                let (reader, writer) = duplex.split();
                Ok(SlowTunnel {
                    reader: Mutex::new((reader, 0)),
                    writer: Mutex::new(writer),
                    peer,
                    opened: Instant::now(),
                })
            })
            .expect("a remote endpoint");
            let link = Link::open(
                far,
                paneflow_wire::link::LinkHello::new(
                    crate::control_link::APP_KIND,
                    crate::terminal::host_link::CLIENT_NAME,
                    env!("CARGO_PKG_VERSION"),
                ),
                |_, _| {},
            )
            .expect("a link over the slow tunnel");
            Self {
                shell,
                link,
                watcher,
            }
        }

        fn copies_being_sent(&mut self) -> u64 {
            let status = self
                .watcher
                .call("host.status", serde_json::json!({}))
                .expect("the server status");
            status["resources"]["connections"]["streaming"]
                .as_u64()
                .expect("a count")
        }

        fn wait_for_copies(&mut self, what: &str, wanted: u64) {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let sending = self.copies_being_sent();
                if sending == wanted {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "{what}: the server still sends {sending} copies, not {wanted}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[gpui::test]
    fn a_pane_closed_or_attached_again_during_its_copy_ends_that_copy_on_the_server(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::TerminalView;
        use gpui::AppContext as _;

        cx.executor().allow_parking();
        let _accounting = checkpoint_accounting_lock();
        let mut far = FarShell::with_a_long_history();
        far.wait_for_copies("before any window", 0);
        let (session, link) = (far.shell.session().clone(), far.link.clone());
        let view = cx.update(|cx| {
            cx.new(|cx| TerminalView::attach_existing(1, None, None, session, Some((1, link)), cx))
        });
        let shown_in = |view: &gpui::Entity<TerminalView>, cx: &mut gpui::TestAppContext| {
            view.read_with(cx, |view, _| view.terminal.ghostty_session())
        };
        let first = shown_in(&view, cx);
        view.update(cx, |view, cx| view.resume_remote(cx));
        assert!(first.was_shut_down(), "a new attach gives up the last one");
        let second = shown_in(&view, cx);
        assert!(!second.was_shut_down());
        cx.update(|_| drop(view));
        assert!(second.was_shut_down(), "a closed pane gives up its attach");

        let (session, link) = (far.shell.session().clone(), far.link.clone());
        let view = cx.update(|cx| {
            cx.new(|cx| TerminalView::attach_existing(1, None, None, session, Some((1, link)), cx))
        });
        let shown = shown_in(&view, cx);
        std::thread::scope(|scope| {
            let far = &mut far;
            let closing = scope.spawn(move || {
                far.wait_for_copies("a window opens", 1);
                shown.shutdown();
                far.wait_for_copies("the pane closed", 0);
            });
            cx.run_until_parked();
            closing.join().expect("the server ends the copy");
        });
        far.link.close();
    }

    #[test]
    fn a_follower_stopped_while_it_reopens_ends_its_copy_on_the_server() {
        let _accounting = checkpoint_accounting_lock();
        let mut far = FarShell::with_a_long_history();
        let (_mirror, pending, _events) =
            GhosttySession::pending(TerminalWindowSize::new(100, 24, 8, 16));
        let first = far
            .shell
            .attachment
            .route
            .open_stream(far.shell.session())
            .expect("a first stream");
        let lost = LostStream {
            token: first.stream.token(),
            received: first.stream.received(),
            decoder: StreamDecoder::new(&first.stream, None, Instant::now()),
            resumable: false,
        };
        first.stream.close(CLOSE_STREAM_DONE);
        far.wait_for_copies("the first stream closed", 0);
        let attachment = HostAttachment {
            route: crate::terminal::host_link::HostRoute::Remote(far.link.clone()),
            ..far.shell.attachment.clone()
        };
        let link = HostLinkShared::default();
        std::thread::scope(|scope| {
            let follower = scope.spawn(|| {
                reopen_host_stream(
                    &attachment,
                    &pending.mailbox,
                    &link,
                    lost,
                    &mut ReconnectBackoff::new(RuntimeTimings::default()),
                    &|_| {},
                )
                .is_none()
            });
            far.wait_for_copies("the follower reopens", 1);
            link.stop.store(true, Ordering::Release);
            far.wait_for_copies("the follower stopped", 0);
            assert!(follower.join().expect("the follower"));
        });
        far.link.close();
    }
}
