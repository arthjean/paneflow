use std::ops::RangeInclusive;

use super::*;

#[derive(Debug)]
pub(crate) enum GhosttyUiEvent {
    Wakeup(Arc<UiEventState>),
    Title(Arc<UiEventState>),
    WorkingDirectory(Arc<UiEventState>),
    Progress(Arc<UiEventState>),
    Notification(Arc<UiEventState>),
    Bell(Arc<UiEventState>),
    Clipboard(Arc<UiEventState>),
    ServiceOutputReady(Arc<UiEventState>),
    ChildExited {
        code: i32,
        signal: Option<String>,
    },
    HyperlinkResolved {
        point: Point,
        seen: ghostty::SeenCell,
        link: Option<HyperlinkZone>,
    },
    SelectionDragMissed,
    InputRejected(String),
    RuntimeFailed(String),
    HostLink(HostLinkState),
    ControlLane(bool),
    HostNotice(String),
    HostNoticeOver(&'static str),
    ReturnToBottom(UserScroll),
}

impl GhosttyUiEvent {
    pub(in crate::terminal) fn is_wakeup(&self) -> bool {
        if let Self::Wakeup(events) = self {
            events.wakeup_queued.store(false, Ordering::Release);
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
struct CoalescedSlot<T> {
    latest: Option<T>,
    queued: bool,
}

impl<T> Default for CoalescedSlot<T> {
    fn default() -> Self {
        Self {
            latest: None,
            queued: false,
        }
    }
}

#[derive(Debug)]
pub(in crate::terminal) struct ProgramFolder {
    pub(in crate::terminal) path: String,
    pub(in crate::terminal) reported_in_skipped_text: bool,
}

#[derive(Debug)]
pub(in crate::terminal) struct ProgramCopy {
    pub(in crate::terminal) text: String,
    pub(in crate::terminal) copied_within: Option<RangeInclusive<Instant>>,
}

#[derive(Debug, Default)]
struct ClipboardSlot {
    pending: VecDeque<ProgramCopy>,
    queued: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ProgramNotification {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) receipt: Option<ShownReceipt>,
}

impl ProgramNotification {
    fn says_the_same_as(&self, other: &Self) -> bool {
        self.title == other.title && self.body == other.body
    }
}

#[derive(Debug, Default)]
struct NotificationSlot {
    pending: VecDeque<ProgramNotification>,
    queued: bool,
    accepted: VecDeque<(Instant, ProgramNotification)>,
}

impl NotificationSlot {
    fn admit(&mut self, notification: &ProgramNotification, now: Instant) -> bool {
        while self
            .accepted
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= NOTIFICATION_WINDOW)
        {
            self.accepted.pop_front();
        }
        if self.accepted.len() >= MAX_NOTIFICATIONS_PER_WINDOW
            || self
                .accepted
                .iter()
                .any(|(_, accepted)| accepted.says_the_same_as(notification))
        {
            return false;
        }
        self.accepted.push_back((now, notification.clone()));
        true
    }
}

#[derive(Debug, Default)]
pub(crate) struct UiEventState {
    wakeup_queued: AtomicBool,
    service_output_queued: AtomicBool,
    bell_queued: AtomicBool,
    title: Mutex<CoalescedSlot<String>>,
    working_directory: Mutex<CoalescedSlot<ProgramFolder>>,
    progress: Mutex<CoalescedSlot<ghostty::ProgramProgress>>,
    notifications: Mutex<NotificationSlot>,
    clipboard: Mutex<ClipboardSlot>,
    effects_overflow_warned_at: Mutex<Option<Instant>>,
}

impl UiEventState {
    fn store<T>(slot: &Mutex<CoalescedSlot<T>>, value: T) -> bool {
        let mut slot = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.latest = Some(value);
        if slot.queued {
            false
        } else {
            slot.queued = true;
            true
        }
    }

    fn take<T>(slot: &Mutex<CoalescedSlot<T>>) -> Option<T> {
        let mut slot = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.queued = false;
        slot.latest.take()
    }

    pub(in crate::terminal) fn take_title(&self) -> Option<String> {
        Self::take(&self.title)
    }

    pub(in crate::terminal) fn take_working_directory(&self) -> Option<ProgramFolder> {
        Self::take(&self.working_directory)
    }

    pub(in crate::terminal) fn take_progress(&self) -> Option<ghostty::ProgramProgress> {
        Self::take(&self.progress)
    }

    pub(in crate::terminal) fn take_notifications(&self) -> Vec<ProgramNotification> {
        let mut slot = self
            .notifications
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.queued = false;
        slot.pending.drain(..).collect()
    }

    pub(in crate::terminal) fn take_clipboard(&self) -> Vec<ProgramCopy> {
        let mut slot = self
            .clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.queued = false;
        slot.pending.drain(..).collect()
    }

    pub(in crate::terminal) fn acknowledge_wakeup(&self) {
        self.wakeup_queued.store(false, Ordering::Release);
    }

    pub(in crate::terminal) fn acknowledge_bell(&self) {
        self.bell_queued.store(false, Ordering::Release);
    }

    pub(in crate::terminal) fn acknowledge_service_output(&self) {
        self.service_output_queued.store(false, Ordering::Release);
    }
}

#[cfg(test)]
static WAKEUPS_FOR_TEST: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

#[cfg(test)]
pub(in crate::terminal) fn wakeups_for_test() -> u64 {
    *WAKEUPS_FOR_TEST
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
pub(in crate::terminal) fn wait_for_wakeup_after_for_test(seen: u64, timeout: Duration) {
    let (count, signal) = &WAKEUPS_FOR_TEST;
    let guard = count
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(
        signal
            .wait_timeout_while(guard, timeout, |count| *count <= seen)
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
}

pub(super) fn queue_wakeup(inner: &SessionInner) {
    #[cfg(test)]
    {
        let (count, signal) = &WAKEUPS_FOR_TEST;
        *count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        signal.notify_all();
    }
    if !inner.ui_events.wakeup_queued.swap(true, Ordering::AcqRel) {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::Wakeup(inner.ui_events.clone()));
    }
}

pub(super) fn queue_service_output_ready(inner: &SessionInner) {
    if !inner
        .ui_events
        .service_output_queued
        .swap(true, Ordering::AcqRel)
    {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::ServiceOutputReady(inner.ui_events.clone()));
    }
}

fn queue_bell(inner: &SessionInner) {
    if !inner.ui_events.bell_queued.swap(true, Ordering::AcqRel) {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::Bell(inner.ui_events.clone()));
    }
}

fn queue_title(inner: &SessionInner, title: String) {
    if ghostty::is_executable_path_title(&title) {
        return;
    }
    if UiEventState::store(&inner.ui_events.title, title) {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::Title(inner.ui_events.clone()));
    }
}

fn queue_working_directory(inner: &SessionInner, folder: ProgramFolder) {
    if UiEventState::store(&inner.ui_events.working_directory, folder) {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::WorkingDirectory(inner.ui_events.clone()));
    }
}

pub(super) const NO_PROGRESS: ghostty::ProgressReport = ghostty::ProgressReport {
    state: ghostty::ProgressState::Remove,
    percent: None,
};

pub(super) fn queue_progress(
    inner: &SessionInner,
    report: ghostty::ProgressReport,
    reported_at: Instant,
) {
    let progress = ghostty::ProgramProgress {
        report,
        reported_at,
    };
    if UiEventState::store(&inner.ui_events.progress, progress) {
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::Progress(inner.ui_events.clone()));
    }
}

pub(super) fn sanitized_notification(title: String, body: String) -> ProgramNotification {
    ProgramNotification {
        title: crate::agents::notifications::sanitize_notification_message(&title),
        body: crate::agents::notifications::sanitize_notification_message(&body),
        receipt: None,
    }
}

pub(super) fn queue_notification(inner: &SessionInner, notification: ProgramNotification) {
    let mut slot = inner
        .ui_events
        .notifications
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if notification.receipt.is_none() && !slot.admit(&notification, Instant::now()) {
        return;
    }
    if slot.pending.len() == MAX_NOTIFICATION_EVENTS {
        slot.pending.pop_front();
    }
    slot.pending.push_back(notification);
    if slot.queued {
        return;
    }
    slot.queued = true;
    drop(slot);
    let _ = inner
        .events_tx
        .unbounded_send(GhosttyUiEvent::Notification(inner.ui_events.clone()));
}

pub(super) fn queue_clipboard(
    inner: &SessionInner,
    text: String,
    copied_within: Option<RangeInclusive<Instant>>,
) {
    if !inner.clipboard_gate.allows_store() {
        return;
    }
    let mut slot = inner
        .ui_events
        .clipboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.pending.len() == MAX_CLIPBOARD_EVENTS {
        slot.pending.pop_front();
    }
    slot.pending.push_back(ProgramCopy {
        text,
        copied_within,
    });
    if !slot.queued {
        slot.queued = true;
        let _ = inner
            .events_tx
            .unbounded_send(GhosttyUiEvent::Clipboard(inner.ui_events.clone()));
    }
}

pub(super) fn deliver_missed_requests(
    inner: &SessionInner,
    already_seen: u64,
    missed: paneflow_host::data_stream::MissedRequests,
    asked_for_at: Instant,
) {
    if inner.server_tells_announcements.load(Ordering::Acquire) {
        return;
    }
    let mut notifications = missed.notifications;
    notifications.retain(|asked| asked.number > already_seen);
    let newest = notifications
        .len()
        .saturating_sub(MAX_NOTIFICATIONS_PER_WINDOW);
    for asked in notifications.drain(newest..) {
        queue_notification(inner, sanitized_notification(asked.title, asked.body));
    }
    if let Some(asked) = missed.last_copy.filter(|asked| asked.number > already_seen)
        && let Some(skipped_since) = asked_for_at.checked_sub(Duration::from_millis(asked.age_ms))
    {
        queue_clipboard(inner, asked.text, Some(skipped_since..=skipped_since));
    }
}

pub(super) fn show_program_facts(
    inner: &SessionInner,
    facts: paneflow_host::data_stream::CurrentFacts,
    asked_for_at: Instant,
) {
    if let Some(title) = facts.title {
        queue_title(inner, title);
    }
    if let Some(path) = facts.cwd {
        queue_working_directory(
            inner,
            ProgramFolder {
                path,
                reported_in_skipped_text: true,
            },
        );
    }
    if inner.server_tells_announcements.load(Ordering::Acquire) {
        return;
    }
    let (report, reported_at) = facts
        .progress
        .and_then(|progress| {
            let age = Duration::from_millis(progress.age_ms);
            Some((progress.report(), asked_for_at.checked_sub(age)?))
        })
        .unwrap_or((NO_PROGRESS, asked_for_at));
    queue_progress(inner, report, reported_at);
}

fn warn_effects_overflow(inner: &SessionInner, dropped_events: usize, dropped_bytes: usize) {
    let now = Instant::now();
    let mut warned_at = inner
        .ui_events
        .effects_overflow_warned_at
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if warned_at.is_some_and(|at| now.duration_since(at) < EFFECTS_OVERFLOW_WARN_INTERVAL) {
        return;
    }
    *warned_at = Some(now);
    log::warn!(
        target: "paneflow::terminal::ghostty",
        "Ghostty dropped terminal effects past their per-batch cap ({dropped_events} events, {dropped_bytes} bytes)"
    );
}

fn unknown_sequence_label(kind: ghostty::UnknownSequenceKind) -> &'static str {
    match kind {
        ghostty::UnknownSequenceKind::Apc => "APC sequence",
        ghostty::UnknownSequenceKind::Osc(ghostty::OscTerminator::St) => "OSC sequence ended by ST",
        ghostty::UnknownSequenceKind::Osc(ghostty::OscTerminator::Bel) => {
            "OSC sequence ended by BEL"
        }
    }
}

fn unknown_sequence_line(
    kind: ghostty::UnknownSequenceKind,
    content: &str,
    truncated: bool,
) -> String {
    let number = match kind {
        ghostty::UnknownSequenceKind::Osc(_) => content
            .split_once(';')
            .map_or(content, |(number, _)| number)
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>(),
        ghostty::UnknownSequenceKind::Apc => String::new(),
    };
    let named = if number.is_empty() {
        String::new()
    } else {
        format!(" {number}")
    };
    format!(
        "Ghostty ignored an unsupported {}{named} of {} bytes{}",
        unknown_sequence_label(kind),
        content.len(),
        if truncated { " (truncated)" } else { "" }
    )
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct EngineDrain {
    pub(super) program_reset: bool,
}

pub(super) fn handle_engine_events(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    writer: &mut Option<Box<dyn Write + Send>>,
) -> Result<EngineDrain, String> {
    handle_engine_events_to(inner, terminal, &mut |bytes| match writer.as_mut() {
        Some(active_writer) => active_writer
            .write_all(bytes)
            .and_then(|()| active_writer.flush())
            .map_err(|error| format!("Ghostty protocol reply failed: {error}")),
        None => Ok(()),
    })
}

pub(super) fn handle_engine_events_to(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    reply_sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<EngineDrain, String> {
    let mut drain = EngineDrain::default();
    let told_by_the_server = inner.server_tells_announcements.load(Ordering::Acquire);
    for event in terminal.drain_events() {
        match event {
            ghostty::BackendEvent::ClipboardStore(_)
            | ghostty::BackendEvent::DesktopNotification { .. }
            | ghostty::BackendEvent::Progress(_)
                if told_by_the_server => {}
            ghostty::BackendEvent::Reset => {
                drain.program_reset = true;
                queue_title(inner, String::new());
                if !told_by_the_server {
                    queue_progress(inner, NO_PROGRESS, Instant::now());
                }
            }
            ghostty::BackendEvent::SemanticPrompt { .. } => {}
            ghostty::BackendEvent::WritePty(bytes) => reply_sink(&bytes)?,
            ghostty::BackendEvent::ClipboardStore(text) => queue_clipboard(inner, text, None),
            ghostty::BackendEvent::Title(title) => queue_title(inner, title),
            ghostty::BackendEvent::WorkingDirectory(cwd) => {
                queue_working_directory(
                    inner,
                    ProgramFolder {
                        path: cwd,
                        reported_in_skipped_text: false,
                    },
                );
            }
            ghostty::BackendEvent::Progress(report) => {
                queue_progress(inner, report, Instant::now());
            }
            ghostty::BackendEvent::DesktopNotification { title, body } => {
                queue_notification(inner, sanitized_notification(title, body));
            }
            ghostty::BackendEvent::UnknownSequence {
                kind,
                content,
                truncated,
                ..
            } => {
                log::debug!(
                    target: "paneflow::terminal::ghostty",
                    "{}",
                    unknown_sequence_line(kind, &content, truncated)
                );
            }
            ghostty::BackendEvent::Bell => queue_bell(inner),
            ghostty::BackendEvent::CallbackPanicked => {
                return Err("Ghostty callback panicked at the FFI boundary".into());
            }
            ghostty::BackendEvent::InputDropped { bytes } => {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty dropped oversized callback input ({bytes} bytes)"
                );
            }
            ghostty::BackendEvent::EffectsOverflow {
                dropped_events,
                dropped_bytes,
            } => warn_effects_overflow(inner, dropped_events, dropped_bytes),
        }
    }
    Ok(drain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effects_terminal() -> ghostty::DisplayTerminal {
        ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 8, 16).expect("window size"),
            1_000,
            ghostty::TerminalAppearance::default(),
        )
        .expect("terminal")
    }

    #[test]
    fn a_burst_of_terminal_effects_in_one_chunk_never_fails_the_runtime() {
        let (session, _pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let mut terminal = effects_terminal();
        let mut burst = b"\x07".repeat(10_000);
        burst.extend(b"\x1b]9;build done\x07".repeat(20));
        burst.extend(b"\x1b]52;c;aGk=\x07".repeat(40));
        burst.extend(b"\x1b_Zpayload\x1b\\".repeat(40));
        terminal.feed(&burst).expect("feed the burst");

        let drained = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));

        assert_eq!(drained, Ok(EngineDrain::default()));
        let notifications = session.inner.ui_events.take_notifications();
        assert_eq!(
            notifications.len(),
            1,
            "identical program notifications are merged: {notifications:?}"
        );
    }

    #[test]
    fn a_program_bell_reaches_the_pane_once_until_it_is_heard() {
        let (session, _pending, mut events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let bells = |events_rx: &mut futures::channel::mpsc::UnboundedReceiver<GhosttyUiEvent>| {
            let mut bells = 0;
            while let Ok(event) = events_rx.try_recv() {
                if let GhosttyUiEvent::Bell(state) = event {
                    state.acknowledge_bell();
                    bells += 1;
                }
            }
            bells
        };
        queue_bell(&session.inner);
        queue_bell(&session.inner);
        assert_eq!(bells(&mut events_rx), 1);

        let mut terminal = effects_terminal();
        terminal.feed(b"\x07").expect("a bell parses");
        let _ = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));
        assert_eq!(bells(&mut events_rx), 1);
    }

    #[test]
    fn an_unknown_osc_is_logged_with_its_kind_and_never_fails_the_runtime() {
        let (session, _pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let mut terminal = effects_terminal();
        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");
        terminal
            .feed(b"\x1b]7400;status=busy\x07")
            .expect("unknown OSC parses");

        let drained = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));

        assert_eq!(drained, Ok(EngineDrain::default()));
        assert_eq!(
            unknown_sequence_label(ghostty::UnknownSequenceKind::Osc(
                ghostty::OscTerminator::Bel
            )),
            "OSC sequence ended by BEL"
        );
        assert_eq!(
            unknown_sequence_label(ghostty::UnknownSequenceKind::Apc),
            "APC sequence"
        );
    }

    #[test]
    fn an_unknown_sequence_is_logged_by_number_and_length_never_by_body() {
        let body = "7577;pid=74877:time=1795543200:argv=bnZpbQ==:mac=00";
        let line = unknown_sequence_line(
            ghostty::UnknownSequenceKind::Osc(ghostty::OscTerminator::St),
            body,
            false,
        );
        assert_eq!(
            line,
            format!(
                "Ghostty ignored an unsupported OSC sequence ended by ST 7577 of {} bytes",
                body.len()
            )
        );
        assert!(!line.contains("argv"), "{line}");
        assert!(!line.contains("bnZpbQ"), "{line}");
        assert_eq!(
            unknown_sequence_line(ghostty::UnknownSequenceKind::Apc, "Gsecret", true),
            "Ghostty ignored an unsupported APC sequence of 7 bytes (truncated)"
        );
    }

    fn assert_reset_reaches_the_pane(
        session: &GhosttySession,
        drained: Result<EngineDrain, String>,
    ) {
        assert_eq!(
            drained,
            Ok(EngineDrain {
                program_reset: true
            })
        );
        assert_eq!(session.inner.ui_events.take_title().as_deref(), Some(""));
        assert_eq!(
            session
                .inner
                .ui_events
                .take_progress()
                .map(|progress| progress.report.state),
            Some(ghostty::ProgressState::Remove)
        );
    }

    #[test]
    fn a_program_reset_is_signaled_to_the_publisher_and_clears_title_and_progress() {
        let (session, _pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let mut terminal = effects_terminal();
        terminal
            .feed(b"\x1b]2;htop\x07\x1b]9;4;3\x07\x1bc")
            .expect("reset parses");

        let drained = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));

        assert_reset_reaches_the_pane(&session, drained);
    }

    #[test]
    fn a_manual_reset_clears_title_and_progress_like_a_program_reset() {
        let (session, _pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let mut terminal = effects_terminal();
        terminal
            .feed(b"\x1b]2;htop\x07\x1b]9;4;3\x07")
            .expect("title parses");
        let _ = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));

        terminal.reset();
        let drained = handle_engine_events_to(&session.inner, &mut terminal, &mut |_| Ok(()));

        assert_reset_reaches_the_pane(&session, drained);
    }

    #[test]
    fn program_notifications_are_limited_to_three_per_minute_and_merged() {
        let mut slot = NotificationSlot::default();
        let start = Instant::now();
        let notification = |body: &str| ProgramNotification {
            title: "build".into(),
            body: body.into(),
            receipt: None,
        };

        assert!(slot.admit(&notification("one"), start));
        assert!(!slot.admit(&notification("one"), start + Duration::from_secs(1)));
        assert!(slot.admit(&notification("two"), start + Duration::from_secs(2)));
        assert!(slot.admit(&notification("three"), start + Duration::from_secs(3)));
        assert!(!slot.admit(&notification("four"), start + Duration::from_secs(4)));
        assert!(!slot.admit(&notification("five"), start + Duration::from_secs(59)));
        assert!(slot.admit(&notification("six"), start + Duration::from_secs(60)));
        assert!(!slot.admit(&notification("two"), start + Duration::from_secs(61)));
    }

    #[test]
    fn an_effects_overflow_warns_at_most_once_per_minute() {
        let (session, _pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        warn_effects_overflow(&session.inner, 4, 8);
        let first = *session
            .inner
            .ui_events
            .effects_overflow_warned_at
            .lock()
            .expect("warn gate");
        warn_effects_overflow(&session.inner, 4, 8);
        let second = *session
            .inner
            .ui_events
            .effects_overflow_warned_at
            .lock()
            .expect("warn gate");

        assert!(first.is_some());
        assert_eq!(first, second);
    }

    #[test]
    fn clipboard_store_is_filtered_at_the_ghostty_source() {
        let gate = Arc::new(ClipboardGate::default());
        let (session, _pending, mut events_rx) = GhosttySession::pending_with_clipboard_gate(
            TerminalWindowSize::new(80, 24, 8, 16),
            gate.clone(),
        );

        queue_clipboard(&session.inner, "unfocused".into(), None);
        assert!(events_rx.try_recv().is_err());

        gate.set_policy(true);
        gate.set_focused(true);
        queue_clipboard(&session.inner, "focused".into(), None);
        let event_state = match events_rx.try_recv() {
            Ok(GhosttyUiEvent::Clipboard(state)) => state,
            other => panic!("expected a focused clipboard event, got {other:?}"),
        };
        let copies = event_state.take_clipboard();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].text, "focused");

        gate.set_focused(false);
        queue_clipboard(&session.inner, "lost-focus".into(), None);
        assert!(events_rx.try_recv().is_err());
    }
}
