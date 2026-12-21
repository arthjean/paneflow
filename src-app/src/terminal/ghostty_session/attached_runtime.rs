use super::*;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Weak};

use paneflow_host::data_stream::{
    self, CLOSE_STREAM_ENDED as CLOSE_STREAM_DONE, DataStream, InbandScanner, Piece, StreamRead,
};
use paneflow_host::{HostInstanceToken, SessionGeneration, SessionId};

use crate::terminal::host_link::{HostStream, STREAM_OPEN_DEADLINE};

const FOLLOW_READ_SLICE: Duration = Duration::from_millis(250);
const EXIT_SETTLE_BUDGET: Duration = Duration::from_secs(10);
const FOLLOW_RECONNECT_SLICE: Duration = Duration::from_millis(50);
const CONTROL_RECONNECT_BACKOFF: Duration = Duration::from_millis(500);
const CONTROL_REQUEST_SLOTS: usize = 64;
const ABANDONED_STREAM_DEADLINE: Duration = Duration::from_secs(5);
const ABANDONED_STREAM_RETRY: Duration = Duration::from_millis(50);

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

enum ControlRequest {
    Key(ClientKeyParams),
    Surface(EventParams),
    Input(Vec<u8>, InputOrigin),
    BindRuntime(Option<&'static str>),
    Resize,
    Appearance(paneflow_host::SessionAppearance),
    ClearHistory,
    Reset,
    Release,
}

const HOST_HISTORY_NOT_CLEARED: &str =
    "The session host could not clear its history; it can come back after a restart.";
const HOST_STATE_NOT_RESET: &str =
    "The session host could not reset its terminal; the old state can come back after a restart.";

#[derive(PartialEq, Eq, Hash)]
enum SizeRouteKey {
    Local(PathBuf),
    Remote(usize),
}

#[derive(PartialEq, Eq, Hash)]
struct SizeGroupKey {
    route: SizeRouteKey,
    host_instance: HostInstanceToken,
    session: SessionId,
    generation: SessionGeneration,
}

type SizeGroups = HashMap<SizeGroupKey, Weak<SizeGroup>>;

static SIZE_GROUPS: LazyLock<parking_lot::Mutex<SizeGroups>> = LazyLock::new(Default::default);

#[derive(Default)]
struct SizeGroup {
    views: parking_lot::Mutex<SizeViews>,
    resize: parking_lot::Mutex<()>,
}

#[derive(Default)]
struct SizeViews {
    owner: Option<Arc<SizeView>>,
    waiting: Vec<Arc<SizeView>>,
}

impl SizeViews {
    fn join(&mut self, view: Arc<SizeView>) {
        if view.is_live() {
            self.waiting.push(view);
            self.elect();
        }
    }

    fn elect(&mut self) {
        if self.owner.is_none()
            && let Some(index) = self.waiting.iter().rposition(|view| view.is_attached())
        {
            self.owner = Some(self.waiting.remove(index));
        }
    }

    fn leave(&mut self, view: &Arc<SizeView>) -> Option<Arc<SizeView>> {
        self.waiting.retain(|pending| !Arc::ptr_eq(view, pending));
        if !self.owns_size(view) {
            return None;
        }
        self.owner = None;
        self.waiting.retain(|pending| pending.is_live());
        self.elect();
        self.owner.clone()
    }

    fn owns_size(&self, view: &Arc<SizeView>) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, view))
    }
}

struct SizeView {
    inner: Arc<SessionInner>,
    link: Arc<HostLinkShared>,
}

impl SizeView {
    fn is_attached(&self) -> bool {
        self.link.attached.load(Ordering::Acquire) && self.is_live()
    }

    fn is_live(&self) -> bool {
        !self.inner.shutdown_sent.load(Ordering::Acquire)
            && !self.link.stopped()
            && self.link.ended().is_none()
    }
}

fn size_group(attachment: &HostAttachment) -> Arc<SizeGroup> {
    let key = SizeGroupKey {
        route: match &attachment.route {
            crate::terminal::host_link::HostRoute::Local(path) => SizeRouteKey::Local(path.clone()),
            crate::terminal::host_link::HostRoute::Remote(link) => {
                SizeRouteKey::Remote(link.identity())
            }
        },
        host_instance: attachment.host_instance.clone(),
        session: attachment.session.clone(),
        generation: attachment.generation,
    };
    let mut groups = SIZE_GROUPS.lock();
    groups.retain(|_, group| group.strong_count() > 0);
    let entry = groups.entry(key).or_default();
    if let Some(group) = entry.upgrade() {
        return group;
    }
    let group = Arc::new(SizeGroup::default());
    *entry = Arc::downgrade(&group);
    group
}

struct ControlLink {
    tx: Arc<SyncSender<ControlRequest>>,
}

impl ControlLink {
    fn spawn(
        attachment: &HostAttachment,
        group: Arc<SizeGroup>,
        view: Arc<SizeView>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = sync_channel::<ControlRequest>(CONTROL_REQUEST_SLOTS);
        let mut control = HostControl::new(attachment);
        std::thread::Builder::new()
            .name("paneflow-ghostty-control".into())
            .spawn(move || {
                let SizeView { inner, link } = view.as_ref();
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
                    let Ok(request) = rx.recv() else {
                        break;
                    };
                    if !link.attached.load(Ordering::Acquire) && link.ended().is_some() {
                        break;
                    }
                    if link.resize_after_reconnect.swap(false, Ordering::AcqRel)
                        || matches!(request, ControlRequest::Resize)
                    {
                        let _resize = group.resize.lock();
                        let owns_size = {
                            let mut views = group.views.lock();
                            views.elect();
                            views.owns_size(&view)
                        };
                        if owns_size && view.is_attached() {
                            control.apply_preferred_size(link, inner);
                        }
                    }
                    match request {
                        ControlRequest::Input(bytes, origin) => {
                            control.send_input(inner, link, &bytes, origin);
                        }
                        ControlRequest::Key(params) => {
                            control.send_key(inner, link, params);
                        }
                        ControlRequest::Surface(params) => {
                            control.send_surface_event(inner, link, params);
                        }
                        ControlRequest::BindRuntime(runtime_id) => {
                            control.bind_runtime(link, runtime_id);
                        }
                        ControlRequest::Resize => {}
                        ControlRequest::Appearance(appearance) => {
                            control.set_appearance(link, &appearance);
                        }
                        ControlRequest::ClearHistory => {
                            control.apply_terminal_command(
                                inner,
                                link,
                                HostClient::clear_history,
                                HOST_HISTORY_NOT_CLEARED,
                            );
                        }
                        ControlRequest::Reset => {
                            control.apply_terminal_command(
                                inner,
                                link,
                                HostClient::reset,
                                HOST_STATE_NOT_RESET,
                            );
                        }
                        ControlRequest::Release => {
                            control.release();
                            break;
                        }
                    }
                }
                let _resize = group.resize.lock();
                let next = group.views.lock().leave(&view);
                if let Some(next) = next.filter(|next| next.is_attached()) {
                    HostControl::new(&control.attachment)
                        .apply_preferred_size(&next.link, &next.inner);
                }
            })?;
        Ok(Self { tx: Arc::new(tx) })
    }

    fn send_input(&self, inner: &SessionInner, bytes: &[u8]) {
        self.send_input_from(inner, bytes, InputOrigin::Typed);
    }

    fn send_input_from(&self, inner: &SessionInner, bytes: &[u8], origin: InputOrigin) {
        if bytes.is_empty() {
            return;
        }
        self.enqueue_input(inner, ControlRequest::Input(bytes.to_vec(), origin));
    }

    fn enqueue_input(&self, inner: &SessionInner, request: ControlRequest) {
        match self.tx.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => reject_input(
                inner,
                "host",
                "the host control queue is full; input discarded before it was sent",
            ),
            Err(TrySendError::Disconnected(_)) => reject_input(
                inner,
                "host",
                "the host control link is closed; input discarded",
            ),
        }
    }

    fn bind_runtime(&self, runtime_id: Option<&'static str>) {
        let _ = self.tx.try_send(ControlRequest::BindRuntime(runtime_id));
    }

    fn resize(&self) -> Result<(), String> {
        self.tx
            .try_send(ControlRequest::Resize)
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

    fn release(&self) {
        let _ = self.tx.try_send(ControlRequest::Release);
    }
}
const CONTROL_SEND_RETRY: Duration = Duration::from_millis(5);
const CONTROL_SEND_BUDGET: Duration = Duration::from_secs(5);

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
    max_scrollback: usize,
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
    decoder
        .decode(ghostty::SnapshotRestore {
            cell_width: u32::from(size.cell_width.max(1)),
            cell_height: u32::from(size.cell_height.max(1)),
            max_scrollback,
            appearance: current_ghostty_appearance(),
        })
        .map_err(|error| format!("checkpoint could not be decoded: {error}"))?;
    let mut terminal = decoder
        .into_terminal()
        .ok_or_else(|| "checkpoint decoder produced no terminal".to_string())?;
    configure_embedder_options(&mut terminal, max_scrollback, option_as_alt);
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
    attachment: HostAttachment,
    client: Option<HostClient>,
    last_failure: Option<Instant>,
    gone: bool,
    appearance_unsupported: bool,
}

impl HostControl {
    fn new(attachment: &HostAttachment) -> Self {
        Self {
            attachment: attachment.clone(),
            client: None,
            last_failure: None,
            gone: false,
            appearance_unsupported: false,
        }
    }

    fn client(&mut self, link: &HostLinkShared) -> Option<&mut HostClient> {
        if self.gone || !link.attached.load(Ordering::Acquire) {
            return None;
        }
        if self.client.is_none() {
            if self
                .last_failure
                .is_some_and(|failed| failed.elapsed() < CONTROL_RECONNECT_BACKOFF)
            {
                return None;
            }
            match self.attachment.route.client(&self.attachment.hello) {
                Ok(client) => self.client = Some(client),
                Err(error) => {
                    log::debug!(
                        target: "paneflow::terminal::ghostty",
                        "host control connection failed: {error}"
                    );
                    self.last_failure = Some(Instant::now());
                    return None;
                }
            }
        }
        self.client.as_mut()
    }

    fn remote_missing(&self, error: &HostClientError) -> bool {
        matches!(
            self.attachment.route,
            crate::terminal::host_link::HostRoute::Remote(_)
        ) && (error.is_session_gone()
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
        self.last_failure = Some(Instant::now());
    }

    fn release(&mut self) {
        self.gone = true;
        self.client = None;
    }

    fn surface_attachment(&self) -> paneflow_api::methods::host::SurfaceAttachment {
        paneflow_api::methods::host::SurfaceAttachment {
            session: self.attachment.session.to_string(),
            generation: self.attachment.generation.get(),
        }
    }

    fn send_key(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        mut params: ClientKeyParams,
    ) {
        params.attachment = Some(self.surface_attachment());
        let Some(client) = self.client(link) else {
            reject_input(inner, "key", "the session is not attached; input discarded");
            return;
        };
        if let Err(error) = client.call("client.key", serde_json::json!(params)) {
            self.note_input_failure(&error);
            reject_input(inner, "key", format!("{error}; input not resent"));
        }
    }

    fn send_surface_event(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        mut params: EventParams,
    ) {
        params.attachment = Some(self.surface_attachment());
        let Some(client) = self.client(link) else {
            reject_input(
                inner,
                "surface",
                "the session is not attached; input discarded",
            );
            return;
        };
        match client.call("surface.event", serde_json::json!(params)) {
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
                let _ = inner.events_tx.unbounded_send(GhosttyUiEvent::HostNotice(
                    "The program turned off bracketed paste. Paste again to confirm the lines."
                        .to_owned(),
                ));
            }
            Ok(_) => {}
            Err(error) => {
                self.note_input_failure(&error);
                reject_input(inner, "surface", format!("{error}; input not resent"));
            }
        }
    }

    fn send_input(
        &mut self,
        inner: &SessionInner,
        link: &HostLinkShared,
        bytes: &[u8],
        origin: InputOrigin,
    ) {
        if bytes.is_empty() {
            return;
        }
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let Some(client) = self.client(link) else {
            reject_input(
                inner,
                "host",
                "the session is not attached; input discarded",
            );
            return;
        };
        if let Err(error) = client.input_from(&session, generation, bytes, origin) {
            if error.is_connection_loss() {
                reject_input(
                    inner,
                    "host",
                    format!(
                        "input delivery could not be confirmed ({error}); check the terminal before sending it again"
                    ),
                );
            } else {
                reject_input(inner, "host", format!("{error}; input not resent"));
            }
            self.note_failure(&error);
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
        let Some(client) = self.client(link) else {
            return;
        };
        match client.set_appearance(&session, generation, appearance) {
            Ok(()) => {}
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
                self.note_failure(&error);
            }
        }
    }

    fn apply_preferred_size(&mut self, link: &HostLinkShared, inner: &SessionInner) {
        let size = inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested;
        let cols = u16::try_from(size.cols.clamp(1, usize::from(u16::MAX))).unwrap_or(u16::MAX);
        let rows = u16::try_from(size.rows.clamp(1, usize::from(u16::MAX))).unwrap_or(u16::MAX);
        let cell = paneflow_host::CellSize {
            width: size.cell_width.max(1),
            height: size.cell_height.max(1),
        };
        let (session, generation) = (self.attachment.session.clone(), self.attachment.generation);
        let host_instance = self.attachment.host_instance.clone();
        let Some(client) = self.client(link) else {
            return;
        };
        if client.identity().host_instance != host_instance {
            return;
        }
        if let Err(error) = client.resize(&session, generation, cols, rows, Some(cell)) {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "hosted resize to {cols}x{rows} was not applied by the host: {error}"
            );
            self.note_failure(&error);
        }
    }
}

fn host_lacks_the_method(error: &HostClientError) -> bool {
    error.code() == Some(paneflow_host::protocol::ERR_METHOD_NOT_FOUND)
}

pub(super) fn run_attached_runtime(
    inner: Arc<SessionInner>,
    mailbox: Arc<RuntimeMailbox>,
    attachment: HostAttachment,
    stream: HostStream,
    max_scrollback: usize,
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
        max_scrollback,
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

    let link = Arc::new(HostLinkShared::default());
    link.attached.store(true, Ordering::Release);
    let group = size_group(&attachment);
    let view = Arc::new(SizeView {
        inner: inner.clone(),
        link: link.clone(),
    });
    let control = match ControlLink::spawn(&attachment, group.clone(), view.clone()) {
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
        let follower_view = view.clone();
        let follower_control = Arc::downgrade(&control.tx);
        if let Err(error) = std::thread::Builder::new()
            .name("paneflow-ghostty-follower".into())
            .spawn(move || {
                follow_host_stream(
                    follower_attachment,
                    stream,
                    pending,
                    follower_mailbox,
                    follower_view,
                    follower_control,
                    ReconnectBackoff::new(timings),
                )
            })
        {
            let _ = startup_tx.send(Err(format!("could not start the host follower: {error}")));
            return;
        }
    }
    group.views.lock().join(view);
    let _ = control.resize();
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
    let mut last_autoscroll = Instant::now();
    let mut last_output_at = Instant::now();
    let mut paste_trace = BracketedPasteTrace::default();
    let mut recompression = super::recompression::HistoryRecompression::new(
        Instant::now(),
        timings.recompression_after,
    );

    loop {
        count_runtime_loop_iteration(&inner);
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
                        | RuntimeMessage::ProgramInput(_)
                        | RuntimeMessage::KeyInput(_)
                        | RuntimeMessage::Surface(_)
                        | RuntimeMessage::PasteInput { .. }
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
        count_runtime_loop_wait(wait, received.is_ok());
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
                    max_scrollback,
                    inner.option_as_alt.load(Ordering::Acquire),
                );
                drop(snapshot);
                match restored {
                    Ok(restored) => {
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
            Ok(Some(RuntimeMessage::Input(bytes))) => {
                release_queued_input_bytes(&inner, bytes.len());
                control.send_input(&inner, &bytes);
                notify_command_capacity(&inner);
            }
            Ok(Some(RuntimeMessage::ProgramInput(bytes))) => {
                release_queued_input_bytes(&inner, bytes.len());
                control.send_input_from(&inner, &bytes, InputOrigin::Program);
                notify_command_capacity(&inner);
            }
            Ok(Some(RuntimeMessage::KeyInput(params))) => {
                release_queued_input_bytes(&inner, key_input_bytes(&params));
                control.enqueue_input(&inner, ControlRequest::Key(*params));
                notify_command_capacity(&inner);
            }
            Ok(Some(RuntimeMessage::Surface(params))) => {
                release_queued_input_bytes(&inner, surface_input_bytes(&params));
                if let SurfaceEvent::Paste { text, .. } = &params.event {
                    paste_trace.note_paste(text.len());
                }
                control.enqueue_input(&inner, ControlRequest::Surface(params));
                notify_command_capacity(&inner);
            }
            Ok(Some(RuntimeMessage::PasteInput {
                text,
                allow_unsafe,
                location,
                origin,
            })) => {
                release_queued_input_bytes(&inner, text.len());
                paste_trace.note_paste(text.len());
                let representation = [ghostty::PasteRepresentation {
                    mime: PASTE_TEXT_MIME,
                    data: text.as_bytes(),
                }];
                match terminal.paste(&representation, location, allow_unsafe) {
                    Ok(_) => {
                        let mut pasted = Vec::new();
                        let drained =
                            handle_engine_events_to(&inner, &mut terminal, &mut |bytes| {
                                pasted.extend_from_slice(bytes);
                                Ok(())
                            });
                        match drained {
                            Ok(_) => control.send_input_from(&inner, &pasted, origin),
                            Err(error) => {
                                if !runtime_failed {
                                    let _ = inner
                                        .events_tx
                                        .unbounded_send(GhosttyUiEvent::RuntimeFailed(error));
                                }
                                runtime_failed = true;
                            }
                        }
                    }
                    Err(error) => reject_input(&inner, "paste", error),
                }
                notify_command_capacity(&inner);
            }
            Ok(Some(RuntimeMessage::Resize(command))) => {
                let size = command.size;
                let resized = window_size(size)
                    .map_err(|error| error.to_string())
                    .and_then(|_| control.resize());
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
            #[cfg(test)]
            Ok(Some(RuntimeMessage::SimulateWorkerCrash)) => {
                panic!("Ghostty runtime worker failure injected for test");
            }
            Ok(Some(RuntimeMessage::BindRuntime(runtime_id))) => {
                control.bind_runtime(runtime_id);
            }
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
    stop_session_input(&inner);
}

fn apply_host_stream_message(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    publish_gate: &mut PublishGate,
    message: &data_stream::StreamMessage,
) {
    let applied = match message {
        data_stream::StreamMessage::Resize { cols, rows, cell } => {
            let current = terminal
                .snapshot()
                .map(|content| (content.cols, content.rows))
                .ok();
            if current == Some((usize::from(*cols), usize::from(*rows))) {
                Ok(())
            } else {
                window_size(TerminalWindowSize::new(
                    usize::from(*cols),
                    usize::from(*rows),
                    cell.width.max(1),
                    cell.height.max(1),
                ))
                .and_then(|size| terminal.resize(size))
                .map_err(|error| error.to_string())
            }
        }
        data_stream::StreamMessage::Clear => {
            forget_command_marks(inner);
            terminal.clear_history().map_err(|error| error.to_string())
        }
        data_stream::StreamMessage::Reset => {
            forget_command_marks(inner);
            terminal.reset();
            handle_engine_events_to(inner, terminal, &mut |_| Ok(())).map(|_| ())
        }
        data_stream::StreamMessage::Theme(_)
        | data_stream::StreamMessage::ChildExited { .. }
        | data_stream::StreamMessage::Unknown => return,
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

fn send_control_until(
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
    mut message: RuntimeMessage,
) -> bool {
    let deadline = Instant::now() + CONTROL_SEND_BUDGET;
    loop {
        match mailbox.try_send_control(message) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(returned)) => {
                if link.stopped() || Instant::now() >= deadline {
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
    scanner: &mut InbandScanner,
    bytes: &[u8],
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
) -> Forwarded {
    let mut exited = false;
    for piece in scanner.feed(bytes) {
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
                    if !send_control_until(mailbox, link, RuntimeMessage::HostStream(message)) {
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
    let deadline = Instant::now() + EXIT_SETTLE_BUDGET;
    loop {
        if link.stopped() {
            return None;
        }
        if let Ok(mut client) = attachment.route.client(&attachment.hello) {
            let still_live = client.inspect(&attachment.session).is_ok_and(|summary| {
                summary.live && summary.manifest.generation == attachment.generation
            });
            if !still_live || Instant::now() >= deadline {
                return end_from_host(&mut client, attachment);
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
    finish_host_link(link, mailbox, end);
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

fn reopen_host_stream(
    attachment: &HostAttachment,
    mailbox: &RuntimeMailbox,
    link: &HostLinkShared,
    resume: Option<(data_stream::Token, u64, InbandScanner)>,
    backoff: &mut ReconnectBackoff,
) -> Option<(DataStream, InbandScanner)> {
    let mut resume = resume;
    loop {
        if link.stopped() {
            if let Some((token, count, _)) = resume {
                end_resumable_stream(attachment, token, count);
            }
            return None;
        }
        if let Some((token, count, scanner)) = resume.take() {
            match DataStream::resume(
                attachment.route.endpoint(),
                data_stream::TERMINAL_SUBPROTOCOL,
                token,
                count,
                STREAM_OPEN_DEADLINE,
            ) {
                Ok(stream) => return Some((stream, scanner)),
                Err(paneflow_wire::data::OpenError::Rejected(..)) => {}
                Err(_) => {
                    resume = Some((token, count, scanner));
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
                if !backoff.wait(link) {
                    return None;
                }
                continue;
            }
        };
        let same_session = client.identity().host_instance == attachment.host_instance
            && client.inspect(&attachment.session).is_ok_and(|summary| {
                summary.live && summary.manifest.generation == attachment.generation
            });
        if !same_session {
            if let Some(end) = end_from_host(&mut client, attachment) {
                finish_host_link(link, mailbox, end);
                return None;
            }
            if !backoff.wait(link) {
                return None;
            }
            continue;
        }
        drop(client);
        match attachment.route.open_stream(&attachment.session) {
            Ok(opened) => {
                let HostStream {
                    snapshot,
                    stream,
                    pending,
                } = opened;
                if !send_control_until(
                    mailbox,
                    link,
                    RuntimeMessage::RestoreCheckpoint { snapshot },
                ) {
                    stream.close(CLOSE_STREAM_DONE);
                    return None;
                }
                let mut scanner = InbandScanner::new(stream.nonce());
                match forward_stream_bytes(&mut scanner, &pending, mailbox, link) {
                    Forwarded::Streaming => return Some((stream, scanner)),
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
            Err(data_stream::StreamOpenError::SessionGone(_)) => {
                finish_host_link(link, mailbox, HostLinkEnd::missing());
                return None;
            }
            Err(error) if error.surface_closed() => {
                finish_after_close(attachment, link, mailbox);
                return None;
            }
            Err(_) => {
                if !backoff.wait(link) {
                    return None;
                }
            }
        }
    }
}

fn follow_host_stream(
    attachment: HostAttachment,
    stream: DataStream,
    pending: Vec<u8>,
    mailbox: Arc<RuntimeMailbox>,
    view: Arc<SizeView>,
    control: Weak<SyncSender<ControlRequest>>,
    mut backoff: ReconnectBackoff,
) {
    let SizeView { inner, link } = view.as_ref();
    let announce = |state: HostLinkState| {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::HostLink(state));
    };
    let mut scanner = InbandScanner::new(stream.nonce());
    let mut stream = stream;
    match forward_stream_bytes(&mut scanner, &pending, &mailbox, link) {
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
        let resume = match stream.read(FOLLOW_READ_SLICE) {
            StreamRead::Idle => continue,
            StreamRead::Bytes(bytes) => {
                match forward_stream_bytes(&mut scanner, &bytes, &mailbox, link) {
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
                    AfterClose::Reopen => None,
                    AfterClose::Resume => Some((stream.token(), stream.received(), scanner)),
                }
            }
            StreamRead::Dropped => Some((stream.token(), stream.received(), scanner)),
        };
        link.attached.store(false, Ordering::Release);
        announce(HostLinkState::Reconnecting);
        match reopen_host_stream(&attachment, &mailbox, link, resume, &mut backoff) {
            Some((reopened, reopened_scanner)) => {
                stream = reopened;
                scanner = reopened_scanner;
                link.attached.store(true, Ordering::Release);
                link.resize_after_reconnect.store(true, Ordering::Release);
                if let Some(control) = control.upgrade() {
                    let _ = control.try_send(ControlRequest::Resize);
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

    static CHECKPOINT_ACCOUNTING: Mutex<()> = Mutex::new(());

    #[test]
    fn size_handoff_skips_a_view_until_it_is_attached() {
        let attached_view = || {
            let (session, _, _) = GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
            let link = Arc::new(HostLinkShared::default());
            link.attached.store(true, Ordering::Release);
            Arc::new(SizeView {
                inner: session.inner,
                link,
            })
        };
        let owner = attached_view();
        let waiting = attached_view();
        let newest = attached_view();
        let mut views = SizeViews::default();
        for view in [&owner, &waiting, &newest] {
            views.join(view.clone());
        }

        newest.link.attached.store(false, Ordering::Release);
        let next = views.leave(&owner).expect("an attached view takes over");
        assert!(Arc::ptr_eq(&next, &waiting));

        newest.link.attached.store(true, Ordering::Release);
        views.elect();
        assert!(views.owns_size(&waiting));

        newest.link.attached.store(false, Ordering::Release);
        assert!(views.leave(&waiting).is_none());
        newest.link.attached.store(true, Ordering::Release);
        views.elect();
        assert!(views.owns_size(&newest));
    }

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
        let stream = crate::terminal::host_link::open_host_stream(endpoint, session)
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
            .start_attached(pending, test_attachment.0.clone(), test_attachment.1, 1_000)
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

    #[test]
    fn lua_failures_keep_the_next_key_on_the_attached_terminal() {
        use serde_json::json;

        let home = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        std::fs::write(
            home.path().join("paneflow.json"),
            json!({
                "default_shell": shell,
                "shell_integration": false,
                "ipc": {"orchestration": true, "scripting": true}
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.path().join("init.lua"),
            r#"
paneflow.action{ name = 'broken', title = 'Broken', run = function() error('broken key') end }
paneflow.action{ name = 'spin', title = 'Spin', run = function() while true do end end }
paneflow.bind('y','broken')
paneflow.bind('z','spin')
"#,
        )
        .unwrap();
        let server = crate::test_server::TestServer::start(home.path());
        let wire = crate::control_link::link(&server.endpoint).unwrap();
        let wait = Duration::from_secs(30);
        let call = |method, params| wire.call(method, params, wait).unwrap();
        call("workspace.attach_all", json!({}));
        call("workspace.create", json!({"name":"keys","cwd":home.path()}));
        let workspace = call("workspace.list", json!({}))["workspaces"][0]["workspace_id"].clone();
        let deadline = Instant::now() + wait;
        let surface = loop {
            let view = call("workspace.view", json!({"workspace_id":workspace}));
            let surface = &view["tabs"][0]["panes"][0]["surfaces"][0];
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
        let _stream =
            crate::terminal::host_link::open_host_stream(&server.endpoint, &session).unwrap();
        let mut control = HostControl::new(&HostAttachment {
            route: crate::terminal::host_link::HostRoute::Local(server.endpoint.clone()),
            hello,
            session: session.clone(),
            generation,
            host_instance: client.identity().host_instance.clone(),
        });
        let (mirror, _pending, mut events) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let link = HostLinkShared::default();
        link.attached.store(true, Ordering::Release);
        let key = |letter: &str| {
            serde_json::from_value(json!({
                "workspace_id":workspace,"surface_id":surface["surface_id"],
                "key":{"key":format!("key_{letter}"),"mods":"","consumed_mods":"","text":letter,
                       "unshifted_codepoint":0,"composing":false,"action":"press"}
            }))
            .unwrap()
        };
        let id = wire.client_id();
        client.input(&session, generation, b"echo PF").unwrap();
        for (bound, reason, free) in [("y", "broken key", "a"), ("z", "5 s", "b")] {
            control.send_key(&mirror.inner, &link, key(bound));
            control.send_key(&mirror.inner, &link, key(free));
            let event = events.try_recv().unwrap();
            assert!(
                matches!(&event, GhosttyUiEvent::InputRejected(message) if message.contains(reason)),
                "{event:?}"
            );
            assert!(events.try_recv().is_err(), "lost {free} after {bound}");
        }
        client.input(&session, generation, b"END\r").unwrap();
        let deadline = Instant::now() + wait;
        loop {
            let text = client.text(&session).unwrap().text;
            if text.lines().any(|line| line.trim() == "PFabEND") {
                break;
            }
            assert!(Instant::now() < deadline, "{text}");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(wire.client_id(), id);
        assert!(control.last_failure.is_none());
        wire.close();
        control.send_key(&mirror.inner, &link, key("q"));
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
        let mut control = HostControl::new(&host_attachment);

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
            .start_attached(pending, host_attachment, payload, 1_000)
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
            .start_attached(second_pending, second_attachment, second_payload, 1_000)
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
            mirror
                .start_attached(pending, target, stream, 1000)
                .unwrap();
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
    fn views_on_one_control_link_keep_the_owner_grid_until_handoff() {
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
        let (shell, command) = ("cmd.exe", "echo OWNE^R_GRID_STABLE\r\n");
        #[cfg(unix)]
        let (shell, command) = ("/bin/sh", "echo OWNE'R_GRID_STABLE'\r\n");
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
        let attach = |size| {
            let (target, stream) = test_attachment(&endpoint, &greeting, &created);
            let (view, pending, events) = GhosttySession::pending(size);
            view.start_attached(pending, target, stream, 1000)
                .expect("attached view");
            view.promote();
            view.resize(size);
            (view, events)
        };
        let owner_size = TerminalWindowSize::new(90, 27, 8, 16);
        let mirror_size = TerminalWindowSize::new(95, 29, 9, 17);
        let requested_size = TerminalWindowSize::new(100, 30, 9, 17);
        let grid = |view: &GhosttySession| {
            let content = view.render_content(requested_size, 0, 29, false).0;
            (content.cols, content.rows)
        };
        let (first, _first_events) = attach(owner_size);
        let (second, _second_events) = attach(mirror_size);
        let deadline = Instant::now() + Duration::from_secs(30);
        while grid(&first) != (90, 27) {
            assert!(
                Instant::now() < deadline,
                "the first attachment did not set its grid: {:?}",
                grid(&first)
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        second.resize(requested_size);
        assert!(second.write(command.as_bytes().to_vec()).is_sent());
        let marker_is_visible = |view: &GhosttySession| {
            view.screen_text()
                .is_some_and(|screen| screen.contains("OWNER_GRID_STABLE"))
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !marker_is_visible(&first) || !marker_is_visible(&second) {
            assert!(
                Instant::now() < deadline,
                "both views must display output after the second resize request"
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        let grids = [grid(&first), grid(&second)];
        first.shutdown();
        assert_eq!(grids, [(90, 27); 2], "only the owner can resize");
        let deadline = Instant::now() + Duration::from_secs(30);
        while grid(&second) != (100, 30) {
            assert!(
                Instant::now() < deadline,
                "the remaining view must receive its latest requested grid"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        second.shutdown();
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                resume: None,
            })
            .expect("a session created by an app without theme reports");
        let session = created.manifest.session.clone();

        let (mirror, pending, mut events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, host_attachment, payload, 1_000)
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
            !screen.contains("997") && !screen.contains("rgb:"),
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
        let created = client
            .create(&CreateSession {
                session: None,
                workspace: None,
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some("/bin/sh".to_string()),
                args: Vec::new(),
                env: Default::default(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
                resume: None,
            })
            .expect("session");
        let session = created.manifest.session.clone();

        let (mirror, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let (host_attachment, payload) = test_attachment(&endpoint, &hello, &created);
        mirror
            .start_attached(pending, host_attachment, payload, 1_000)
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
                .is_some_and(|report| report.state == ghostty::ProgressState::Indeterminate);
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
                    .map(|report| report.state)
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            reset,
            (Some(String::new()), Some(ghostty::ProgressState::Remove))
        );

        host.stop(&session, None).expect("stop");
        mirror.shutdown();
        server.stop().expect("server stop");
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
            .start_attached(
                pending,
                test_attachment.0.clone(),
                test_attachment.1,
                10_000,
            )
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
                .start_attached(pending, host_attachment, payload, 1_000)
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
        let refused = mirror.start_attached(pending, host_attachment, corrupt, 1_000);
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
            .start_attached(first_pending, first_attachment, first_payload, 1_000)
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
            .start_attached(second_pending, second_attachment, second_payload, 1_000)
            .expect("second mirror");
        second.promote();
        wait_until("the restored cursor", &mut || {
            content(&second).cursor.point == settled
        });
        let (link, bold) = styled(&content(&second));
        assert!(bold, "the bold cell survives the reattach");
        let (link_char, link_point) = link.expect("the OSC 8 cell survives the reattach");
        assert_eq!(link_char, 'l');
        assert!(second.request_hyperlink_at(link_point));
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
                1_000,
            )
            .expect("attached mirror");
        mirror.promote();

        let settle = idle.recompression_after + idle.quiet_after;
        let give_up = Instant::now() + Duration::from_secs(20);
        let mut last_change = Instant::now();
        let mut last_bytes = mirror.processed_output_bytes_for_test();
        while last_change.elapsed() < settle && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(20));
            let bytes = mirror.processed_output_bytes_for_test();
            if bytes != last_bytes {
                last_bytes = bytes;
                last_change = Instant::now();
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        let before = mirror.runtime_iterations_for_test();
        std::thread::sleep(Duration::from_secs(1));
        let woke = mirror.runtime_iterations_for_test() - before;
        assert!(
            woke <= 1,
            "an idle attached mirror wakes at most once a second, woke {woke} times in 1 s"
        );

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
                cwd: Some(std::env::temp_dir().display().to_string()),
                shell: Some(shell.to_string()),
                args,
                env: Default::default(),
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
                1_000,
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
        let evicting = home.path().join("evict.txt");
        let line = format!("{}\r\n", "e".repeat(126));
        std::fs::write(
            &evicting,
            line.repeat(10 * 1024 * 1024 / line.len()) + "EVICTED_END\r\n",
        )
        .expect("the eviction file");
        #[cfg(windows)]
        let print = format!("type \"{}\"\r\n", evicting.display());
        #[cfg(unix)]
        let print = format!("cat '{}'\r\n", evicting.display());
        host.input(&session, Some(generation), print.into_bytes())
            .expect("output past the resume window");
        let printed = Instant::now() + Duration::from_secs(180);
        while !host
            .text(&session)
            .is_ok_and(|text| text.text.contains("EVICTED_END"))
        {
            assert!(
                Instant::now() < printed,
                "the session never printed the eviction file"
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
            Arc::new(SizeView {
                inner: mirror.inner.clone(),
                link: Arc::new(HostLinkShared::default()),
            }),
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
                cols: Some(80),
                rows: Some(24),
                title: None,
                appearance: None,
                cell: None,
                sandbox: false,
                sandbox_unix_scope: false,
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
        let scanner = InbandScanner::new(opened.stream.nonce());
        opened.stream.drop_without_close();
        let link = HostLinkShared::default();
        link.stop.store(true, Ordering::Release);
        let reopened = reopen_host_stream(
            &attachment,
            &pending.mailbox,
            &link,
            Some((token, received, scanner)),
            &mut ReconnectBackoff::new(RuntimeTimings::default()),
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
}
