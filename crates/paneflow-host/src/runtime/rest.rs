use super::*;

use crate::sealed_file::{SealedFile, SleepRoom};
use crate::stream::SealedTail;

const COMPRESS_AFTER: Duration = Duration::from_millis(250);
const NEXT_TURN_TRY: Duration = Duration::from_millis(250);
const WIDEST_SPACING: u32 = 32;
const MAX_ASLEEP_BYTES: usize = ghostty::MAX_SNAPSHOT_BYTES;
const LIMITS: ghostty::EngineLimits = ghostty::EngineLimits {
    continuation_max_bytes: CONTINUATION_MAX_BYTES,
    images: ghostty::ImageLimits::SHARED,
};
const NOT_RESTORED: &[u8] = b"\x1b[7m The contents of this terminal could not be brought back from disk. The program is still running. \x1b[0m\r\n";

#[derive(Debug, Clone)]
pub(super) struct EngineSetup {
    scrollback_lines: usize,
    captures_reports: bool,
    xt_checksum: XtChecksum,
    resize_pulls_scrollback: bool,
    terminfo_name: String,
}

impl EngineSetup {
    pub(super) fn of(spec: &SpawnSpec) -> Self {
        Self {
            scrollback_lines: spec.scrollback_lines,
            captures_reports: spec.program_resume.is_some(),
            xt_checksum: spec.xt_checksum,
            terminfo_name: spec
                .env
                .get("TERM")
                .cloned()
                .unwrap_or_else(|| crate::terminfo::FALLBACK.to_owned()),
            resize_pulls_scrollback: spec
                .far
                .as_ref()
                .map_or(crate::pty::RESIZE_PULLS_SCROLLBACK, |far| {
                    !far.is_on_windows()
                }),
        }
    }

    fn scrollback_bytes(&self) -> usize {
        self.scrollback_lines
            .saturating_mul(SCROLLBACK_BYTES_PER_LINE)
            .min(MAX_SCROLLBACK_BYTES)
    }

    pub(super) fn empty_terminal(
        &self,
        size: ghostty::WindowSize,
    ) -> Result<ghostty::DisplayTerminal, String> {
        ghostty::DisplayTerminal::new(
            size,
            self.scrollback_lines,
            ghostty::TerminalAppearance::default(),
        )
        .map_err(|e| format!("terminal engine initialization failed: {e}"))
    }

    pub(super) fn remote_terminal(
        &self,
        snapshot: &[u8],
        size: ghostty::WindowSize,
        cell: CellSize,
        appearance: Option<&SessionAppearance>,
    ) -> Result<ghostty::DisplayTerminal, String> {
        let mut terminal = crate::data_stream::restore_snapshot(
            snapshot,
            cell,
            self.scrollback_lines,
            ghostty::TerminalAppearance::default(),
        )?;
        terminal
            .resize(size)
            .map_err(|error| format!("invalid terminal size: {error}"))?;
        self.prepare(terminal, appearance)
    }

    pub(super) fn prepare(
        &self,
        mut terminal: ghostty::DisplayTerminal,
        appearance: Option<&SessionAppearance>,
    ) -> Result<ghostty::DisplayTerminal, String> {
        if let Some(appearance) = appearance {
            apply_appearance(&mut terminal, appearance)
                .map_err(|e| format!("terminal appearance could not be applied: {e}"))?;
        }
        if let Err(error) = ghostty::install_png_decoder() {
            log::warn!("paneflow-host: PNG images cannot be shown: {error}");
        }
        terminal
            .set_image_limits(LIMITS.images)
            .map_err(|e| format!("image limits could not be applied: {e}"))?;
        self.configure(&mut terminal)
            .map_err(|e| format!("continuation tracking could not be enabled: {e}"))?;
        terminal.keep_recent_requests();
        terminal.program_status_mut().track_changes();
        if let Err(error) = terminal.set_scrollback_max_bytes(Some(self.scrollback_bytes())) {
            log::warn!("paneflow-host: scrollback budget could not be configured: {error}");
        }
        Ok(terminal)
    }

    fn configure(&self, terminal: &mut ghostty::DisplayTerminal) -> ghostty::Result<()> {
        terminal.set_continuation_max_bytes(CONTINUATION_MAX_BYTES)?;
        if let Err(error) = terminal.set_terminfo_name(&self.terminfo_name) {
            log::warn!("paneflow-host: terminfo name could not be configured: {error}");
        }
        if let Err(error) = terminal.set_glyph_protocol(false) {
            log::warn!("paneflow-host: the glyph protocol could not be disabled: {error}");
        }
        if let Err(error) = terminal.enable_program_status() {
            log::warn!("paneflow-host: program status reports could not be enabled: {error}");
        }
        if self.captures_reports
            && let Err(error) = terminal.capture_unknown_sequences(true)
        {
            log::warn!("paneflow-host: OSC 7577 reports could not be captured: {error}");
        }
        if let Err(error) = terminal
            .set_xt_checksum_extension(self.xt_checksum.extension)
            .and_then(|()| terminal.set_xt_checksum_report(self.xt_checksum.report))
        {
            log::warn!("paneflow-host: checksum reports could not be configured: {error}");
        }
        if let Err(error) = terminal.set_resize_pull_scrollback(self.resize_pulls_scrollback) {
            log::warn!(
                "paneflow-host: the resize scrollback policy could not be configured: {error}"
            );
        }
        Ok(())
    }
}

struct Asleep {
    since: Instant,
    facts: ghostty::KeptFacts,
    settings: ghostty::WakeSettings,
    file: SealedFile,
    modes: ScreenModes,
    bracketed_paste: bool,
    compression_supported: bool,
}

struct Sealed {
    end_offset: u64,
    settings: ghostty::WakeSettings,
    file: SealedFile,
    tail: Option<SealedTail>,
}

enum NotSealed {
    CannotComeBack(ghostty::SleepRefusal),
    NotWritten(std::io::Error),
}

struct Attempt {
    state_number: u64,
    given_up: Arc<AtomicBool>,
    sealed: Receiver<Result<Sealed, NotSealed>>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.given_up.store(true, Ordering::Release);
    }
}

pub(super) struct Rest {
    setup: EngineSetup,
    room: Option<Arc<SleepRoom>>,
    after: Duration,
    wait: Duration,
    state_number: u64,
    compress_at: Option<Instant>,
    try_at: Option<Instant>,
    attempt: Option<Attempt>,
    asleep: Option<Asleep>,
}

impl Rest {
    pub(super) fn of(spec: &SpawnSpec) -> Self {
        let after = spec.timings.sleep_after;
        let room = spec.sleep_room.clone().filter(|_| !after.is_zero());
        let now = Instant::now();
        Self {
            setup: EngineSetup::of(spec),
            try_at: room.is_some().then(|| now + after),
            room,
            after,
            wait: after,
            state_number: 0,
            compress_at: Some(now + COMPRESS_AFTER),
            attempt: None,
            asleep: None,
        }
    }

    pub(super) fn due_at(&self) -> Option<Instant> {
        earliest([self.compress_at, self.try_at])
    }

    pub(super) fn is_asleep(&self) -> bool {
        self.asleep.is_some()
    }

    fn try_again_in(&mut self, wait: Duration) {
        self.try_at = self.room.is_some().then(|| Instant::now() + wait);
    }

    fn note_change(&mut self) {
        self.state_number = self.state_number.wrapping_add(1);
        if self.attempt.take().is_some() {
            self.space_out();
        }
        self.compress_at = Some(Instant::now() + COMPRESS_AFTER);
        self.try_again_in(self.wait);
    }

    fn widest_wait(&self) -> Duration {
        self.after.saturating_mul(WIDEST_SPACING)
    }

    fn space_out(&mut self) {
        self.wait = self.wait.saturating_mul(2).min(self.widest_wait());
    }

    fn end_sleep(&mut self) -> Option<Asleep> {
        let asleep = self.asleep.take();
        if let Some(asleep) = &asleep {
            if asleep.since.elapsed() < self.widest_wait() {
                self.space_out();
            } else {
                self.wait = self.after;
            }
        }
        self.note_change();
        asleep
    }

    fn finish(&mut self) {
        self.room = None;
        self.attempt = None;
        self.asleep = None;
        self.compress_at = None;
        self.try_at = None;
    }
}

pub(super) enum Records<'a> {
    Live(std::cell::Ref<'a, ProgramStatusRecords>),
    Kept(&'a ProgramStatusRecords),
}

impl std::ops::Deref for Records<'_> {
    type Target = ProgramStatusRecords;

    fn deref(&self) -> &ProgramStatusRecords {
        match self {
            Self::Live(records) => records,
            Self::Kept(records) => records,
        }
    }
}

struct ToSeal {
    state: ghostty::SleepingState,
    setup: EngineSetup,
    settings: ghostty::WakeSettings,
    stream: Arc<OutputStream>,
    end_offset: u64,
    keep_reopened: Duration,
}

fn seal(
    to_seal: ToSeal,
    room: &Arc<SleepRoom>,
    given_up: &AtomicBool,
) -> Result<Sealed, NotSealed> {
    let ToSeal {
        state,
        setup,
        settings,
        stream,
        end_offset,
        keep_reopened,
    } = to_seal;
    let state = state
        .checked(&settings, |terminal| setup.configure(terminal))
        .map_err(NotSealed::CannotComeBack)?;
    let file = room
        .seal(state.as_bytes(), given_up)
        .map_err(NotSealed::NotWritten)?;
    drop(state);
    let copy = stream.copy_tail().map_err(NotSealed::NotWritten)?;
    let tail = match copy.output_to_write() {
        Some(output) => {
            let file = room.seal(output, given_up).map_err(NotSealed::NotWritten)?;
            Some(SealedTail::new(&copy, file, keep_reopened))
        }
        None => None,
    };
    Ok(Sealed {
        end_offset,
        settings,
        file,
        tail,
    })
}

impl Session {
    pub(super) fn replace_remote_screen(&mut self, screen: &crate::far::Screen) -> bool {
        let Some(far) = self
            .far
            .clone()
            .filter(|_| !self.completed && self.stop.is_none())
        else {
            return false;
        };
        let restored = window_size(self.cols, self.rows, self.cell)
            .map_err(|error| error.to_string())
            .and_then(|size| {
                self.rest.setup.remote_terminal(
                    &screen.snapshot,
                    size,
                    self.cell,
                    self.appearance.as_ref(),
                )
            });
        let terminal = match restored {
            Ok(terminal) => terminal,
            Err(error) => {
                log::warn!("paneflow-host: the remote screen could not be restored: {error}");
                return false;
            }
        };
        self.rest.end_sleep();
        self.shared.asleep.store(false, Ordering::Release);
        self.shared.inbox.take_slice(usize::MAX);
        self.unfed.clear();
        self.fed = 0;
        self.image_read = None;
        self.images = ImageRelay::default();
        self.unsent_replies.clear();
        self.terminal = Some(terminal);
        far.shows_program(screen.program);
        self.shared.stream.invalidate_screen();
        true
    }

    pub(super) fn note_change(&mut self) {
        self.rest.note_change();
    }

    pub(super) fn status_records(&self) -> Option<Records<'_>> {
        match (&self.rest.asleep, &self.terminal) {
            (Some(asleep), _) => Some(Records::Kept(&asleep.facts.program_status)),
            (None, Some(terminal)) => Some(Records::Live(terminal.program_status())),
            (None, None) => None,
        }
    }

    pub(super) fn change_records<T>(
        &mut self,
        change: impl FnOnce(&mut ProgramStatusRecords) -> T,
    ) -> Option<T> {
        if let Some(asleep) = self.rest.asleep.as_mut() {
            return Some(change(&mut asleep.facts.program_status));
        }
        self.terminal
            .as_mut()
            .map(|terminal| change(&mut terminal.program_status_mut()))
    }

    pub(super) fn answer_without_waking(&mut self, command: Command) -> Option<Command> {
        match (command, &self.rest.asleep) {
            (Command::Modes(reply), Some(asleep)) => {
                let _ = reply.send(Ok(asleep.modes.clone()));
            }
            (Command::BracketedPaste(reply), Some(asleep)) => {
                let _ = reply.send(Ok(asleep.bracketed_paste));
            }
            (Command::Viewport(reply), Some(_)) => {
                let _ = reply.send(self.viewport_scan());
            }
            (Command::MemoryUsage(reply), _) => {
                let _ = reply.send(self.memory());
            }
            (
                command @ (Command::Modes(_) | Command::BracketedPaste(_) | Command::Viewport(_)),
                None,
            ) => return Some(command),
            (command, _) => {
                self.wake();
                return Some(command);
            }
        }
        None
    }

    fn memory(&self) -> Result<SessionMemory, RuntimeError> {
        let mut memory = match (&self.rest.asleep, &self.terminal) {
            (Some(asleep), _) => SessionMemory {
                asleep: true,
                asleep_file_bytes: asleep.file.file_bytes(),
                compression_supported: asleep.compression_supported,
                ..SessionMemory::default()
            },
            (None, Some(terminal)) => terminal
                .memory_usage()
                .map(SessionMemory::from)
                .map_err(|e| RuntimeError::Engine(e.to_string()))?,
            (None, None) => return Err(RuntimeError::NotLive),
        };
        memory.asleep_file_bytes += self.shared.stream.sealed_file_bytes();
        Ok(memory)
    }

    pub(super) fn finish_resting(&mut self) {
        self.rest.finish();
        self.shared.asleep.store(false, Ordering::Release);
    }

    pub(super) fn go_to_rest(&mut self) {
        let now = Instant::now();
        if self.rest.compress_at.is_some_and(|at| now >= at) {
            self.compress_a_little();
        }
        self.settle_attempt();
        if self.rest.try_at.is_some_and(|at| now >= at) {
            self.try_to_sleep();
        }
    }

    fn compress_a_little(&mut self) {
        let more = match self.terminal.as_mut().map(|t| t.compress_step()) {
            Some(Ok(ghostty::CompressionProgress::Pending)) => true,
            Some(Err(error)) => {
                log::debug!("paneflow-host: a history could not be compressed: {error}");
                false
            }
            _ => false,
        };
        self.rest.compress_at = more.then(Instant::now);
    }

    fn reason_to_stay_awake(&self) -> Option<&'static str> {
        let checksum = self.rest.setup.xt_checksum;
        let terminal_waits = self.images.is_inside_a_command()
            || self.images.awaits_an_outcome()
            || self.images.waits_for_an_image()
            || self.image_read.is_some();
        if self.exit.is_some() || self.stop.is_some() || self.finishing.is_some() {
            Some("its program is ending")
        } else if self.shared.unverified().is_some() {
            Some("its program is unverified")
        } else if self.shared.inbox.usage().1 > 0 || !self.unfed.is_empty() {
            Some("output is waiting")
        } else if terminal_waits {
            Some("an image is on its way")
        } else if !self.pending_ground.is_empty() {
            Some("a change waits for the end of a sequence")
        } else if checksum.report || checksum.extension != 0 {
            Some("checksum reports are on")
        } else {
            None
        }
    }

    fn try_to_sleep(&mut self) {
        self.rest.try_at = None;
        if self.rest.is_asleep() || self.rest.attempt.is_some() {
            return;
        }
        let Some(room) = self.rest.room.clone() else {
            return;
        };
        if let Some(reason) = self.reason_to_stay_awake() {
            log::debug!(
                "paneflow-host: terminal of pid={} stays awake: {reason}",
                self.child_pid
            );
            self.rest.try_again_in(self.rest.wait);
            return;
        }
        let Some(turn) = room.take_turn() else {
            self.rest.try_again_in(NEXT_TURN_TRY);
            return;
        };
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        let state = match terminal.copy_to_sleep() {
            Ok(state) if state.as_bytes().len() <= MAX_ASLEEP_BYTES => state,
            Ok(_) => return self.stay_awake(ghostty::SleepRefusal::CannotBeCopied),
            Err(refusal) => return self.stay_awake(refusal),
        };
        let stream = Arc::clone(&self.shared.stream);
        let to_seal = ToSeal {
            state,
            settings: terminal.wake_settings(LIMITS, self.rest.setup.scrollback_bytes()),
            setup: self.rest.setup.clone(),
            end_offset: stream.end_offset(),
            stream,
            keep_reopened: self.rest.after.max(COMPRESS_AFTER),
        };
        let given_up = Arc::new(AtomicBool::new(false));
        let (done, sealed) = sync_channel(1);
        self.rest.attempt = Some(Attempt {
            state_number: self.rest.state_number,
            given_up: Arc::clone(&given_up),
            sealed,
        });
        let wake = self.listing_wake.clone();
        let place = Arc::clone(&room);
        room.later(move || {
            let sealed = seal(to_seal, &place, &given_up);
            drop(turn);
            if done.send(sealed).is_ok()
                && let Some(session) = wake.upgrade()
            {
                let _ = session.send(Message::Sealed);
            }
        });
    }

    fn stay_awake(&mut self, refusal: ghostty::SleepRefusal) {
        log::debug!(
            "paneflow-host: terminal of pid={} stays awake: {refusal}",
            self.child_pid
        );
        if !matches!(
            refusal,
            ghostty::SleepRefusal::CannotBeCopied | ghostty::SleepRefusal::CopyIsNotFaithful
        ) {
            self.rest.try_again_in(self.rest.wait);
        }
    }

    fn settle_attempt(&mut self) {
        let Some(attempt) = self.rest.attempt.as_ref() else {
            return;
        };
        let sealed = match attempt.sealed.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(sealed) => sealed,
            Err(TryRecvError::Disconnected) => Err(NotSealed::NotWritten(std::io::Error::other(
                "the step panicked",
            ))),
        };
        let is_current = attempt.state_number == self.rest.state_number;
        self.rest.attempt = None;
        match sealed {
            Ok(sealed) if is_current && self.reason_to_stay_awake().is_none() => {
                self.fall_asleep(sealed);
            }
            Ok(_) => self.rest.try_again_in(self.rest.wait),
            Err(NotSealed::CannotComeBack(refusal)) => self.stay_awake(refusal),
            Err(NotSealed::NotWritten(error)) => {
                log::warn!(
                    "paneflow-host: terminal of pid={} stays in memory, its file was not written: {error}",
                    self.child_pid
                );
                self.rest.try_again_in(self.rest.wait);
            }
        }
    }

    fn fall_asleep(&mut self, sealed: Sealed) {
        let Some(terminal) = self.terminal.take() else {
            return;
        };
        let modes = screen_modes(&terminal);
        let bracketed_paste = terminal.modes().map(|modes| modes.bracketed_paste);
        let (Ok(modes), Ok(bracketed_paste)) = (modes, bracketed_paste) else {
            self.terminal = Some(terminal);
            return;
        };
        if terminal.sleep_refusal().is_some()
            || !self
                .shared
                .stream
                .let_go_of_tail(sealed.end_offset, sealed.tail)
        {
            self.terminal = Some(terminal);
            self.rest.try_again_in(self.rest.wait);
            return;
        }
        self.rest.asleep = Some(Asleep {
            compression_supported: terminal
                .memory_usage()
                .is_ok_and(|usage| usage.compression_supported),
            since: Instant::now(),
            settings: sealed.settings,
            facts: terminal.into_kept_facts(),
            file: sealed.file,
            modes,
            bracketed_paste,
        });
        self.shared.asleep.store(true, Ordering::Release);
        if let Some(room) = &self.rest.room {
            room.later(release_freed_heap);
        }
        log::debug!(
            "paneflow-host: terminal of pid={} fell asleep",
            self.child_pid
        );
    }

    pub(super) fn wake(&mut self) {
        let Some(Asleep {
            facts,
            settings,
            file,
            ..
        }) = self.rest.end_sleep()
        else {
            return;
        };
        self.shared.asleep.store(false, Ordering::Release);
        let state = file
            .read()
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                ghostty::SleepingState::from_bytes(bytes).map_err(|error| error.to_string())
            });
        let setup = &self.rest.setup;
        let woken = match state {
            Ok(state) => state
                .wake(facts, &settings, |terminal| setup.configure(terminal))
                .map_err(|failed| (failed.0, failed.1.to_string())),
            Err(error) => Err((facts, error)),
        };
        match woken {
            Ok(terminal) => self.terminal = Some(terminal),
            Err((facts, error)) => {
                log::error!(
                    "paneflow-host: the contents of the terminal of pid={} could not be brought back: {error}",
                    self.child_pid
                );
                self.start_over(facts);
            }
        }
    }

    fn start_over(&mut self, facts: ghostty::KeptFacts) {
        let built = window_size(self.cols, self.rows, self.cell)
            .map_err(|error| error.to_string())
            .and_then(|size| {
                let setup = &self.rest.setup;
                setup.prepare(setup.empty_terminal(size)?, self.appearance.as_ref())
            });
        let mut terminal = match built {
            Ok(terminal) => terminal,
            Err(error) => {
                self.mark_unverified(format!(
                    "the terminal engine could not start again: {error}"
                ));
                return;
            }
        };
        terminal.adopt_facts(facts);
        if let Err(error) = terminal.feed(NOT_RESTORED) {
            log::warn!("paneflow-host: terminal feed failed: {error}");
        }
        self.terminal = Some(terminal);
        self.images.terminal_was_reset();
        self.shared.resets.fetch_add(1, Ordering::AcqRel);
        self.shared
            .stream
            .append_inband(&serde_json::json!({"type": "reset"}));
        self.shared.stream.append(NOT_RESTORED);
        if let Some(line) = &self.drawn {
            line.ask_redraw();
        }
    }
}

#[cfg(test)]
impl Rest {
    pub(super) fn setup(&self) -> &EngineSetup {
        &self.setup
    }

    pub(super) fn use_room(&mut self, room: Arc<SleepRoom>, after: Duration) {
        self.room = Some(room);
        self.after = after;
        self.try_at = None;
    }

    pub(super) fn wait_for_the_room(&self) {
        let room = self.room.as_ref().expect("a room");
        while room.take_turn().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(super) fn sleep_now(&mut self) {
        self.try_at = Some(Instant::now());
    }

    pub(super) fn wait_before_sleep(&self) -> Duration {
        self.wait
    }

    pub(super) fn is_trying(&self) -> bool {
        self.attempt.is_some()
    }

    pub(super) fn will_try_again(&self) -> bool {
        self.try_at.is_some()
    }

    pub(super) fn damage_its_file(&self) {
        self.asleep.as_ref().expect("asleep").file.damage();
    }
}
