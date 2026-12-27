use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::host::{CellSize, SessionAppearance};

pub const MAX_INPUT_BYTES: usize = 64 * 1024;
const UNRESPONSIVE_AFTER: Duration = Duration::from_secs(3);
const CLOSE_PATIENCE: Duration = Duration::from_secs(2);
const MAX_ERROR_CHARS: usize = 2_000;
const RESTORE_MODES: &str = concat!(
    "\x18\x1b[?2026l\x1b[=0u\x1b[?1049l\x1b[=0u",
    "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?1016l\x1b[?2004l",
    "\x1b[r\x1b[?25h\x1b[0m",
);

static THREADS_LEFT_BEHIND: AtomicUsize = AtomicUsize::new(0);

pub fn threads_left_behind() -> usize {
    THREADS_LEFT_BEHIND.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenSize {
    pub cols: u16,
    pub rows: u16,
    pub cell: CellSize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    Input(Vec<u8>),
    Resized(ScreenSize),
    Recolored(Box<SessionAppearance>),
    RedrawAsked,
    Woken,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    Event(ScreenEvent),
    Elapsed,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the terminal of this program is closed")]
pub struct ScreenClosed;

type Run = dyn Fn(Screen) -> Result<(), String> + Send + Sync;
type Explain = dyn Fn() -> Option<String> + Send + Sync;

#[derive(Clone)]
pub struct DrawnProgram {
    pub name: String,
    run: Arc<Run>,
    explain: Option<Arc<Explain>>,
}

impl DrawnProgram {
    pub fn new(
        name: impl Into<String>,
        run: impl Fn(Screen) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            run: Arc::new(run),
            explain: None,
        }
    }

    pub fn explained_by(
        mut self,
        explain: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.explain = Some(Arc::new(explain));
        self
    }

    fn notice(&self) -> String {
        self.explain
            .as_ref()
            .and_then(|explain| explain())
            .unwrap_or_else(|| format!("{} is not responding.", self.name))
    }
}

impl fmt::Debug for DrawnProgram {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("DrawnProgram")
            .field(&self.name)
            .finish()
    }
}

impl PartialEq for DrawnProgram {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.run, &other.run)
    }
}

impl Eq for DrawnProgram {}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Returned(Result<(), String>),
    Failed,
}

struct State {
    phase: Phase,
    run: u64,
    closed: bool,
    input: VecDeque<Vec<u8>>,
    input_bytes: usize,
    size: ScreenSize,
    appearance: Option<SessionAppearance>,
    resized: bool,
    recolored: bool,
    redraw_asked: bool,
    woken: bool,
    restart_asked: bool,
    busy_since: Option<Instant>,
    noticed_at: Option<(ScreenSize, u64)>,
    news: u64,
    drawing: u64,
    telling: bool,
}

impl State {
    fn is_over(&self, run: u64) -> bool {
        self.closed || self.run != run || self.phase != Phase::Running
    }

    fn is_over_for(&self, run: u64, drawing: u64) -> bool {
        self.is_over(run) || self.drawing != drawing
    }

    fn next_event(&mut self) -> Option<ScreenEvent> {
        if std::mem::take(&mut self.resized) {
            return Some(ScreenEvent::Resized(self.size));
        }
        if std::mem::take(&mut self.recolored)
            && let Some(appearance) = &self.appearance
        {
            return Some(ScreenEvent::Recolored(Box::new(appearance.clone())));
        }
        if std::mem::take(&mut self.redraw_asked) {
            return Some(ScreenEvent::RedrawAsked);
        }
        if std::mem::take(&mut self.woken) {
            return Some(ScreenEvent::Woken);
        }
        let bytes = self.input.pop_front()?;
        self.input_bytes -= bytes.len();
        Some(ScreenEvent::Input(bytes))
    }

    fn begin_run(&mut self) -> u64 {
        self.run += 1;
        self.phase = Phase::Running;
        self.resized = false;
        self.recolored = false;
        self.redraw_asked = false;
        self.restart_asked = false;
        self.noticed_at = None;
        self.telling = false;
        self.busy_since = Some(Instant::now());
        self.run
    }

    fn unresponsive_at(&self, patience: Duration) -> Option<Instant> {
        (self.phase == Phase::Running && self.noticed_at != Some((self.size, self.news)))
            .then_some(self.busy_since)
            .flatten()
            .map(|since| since + patience)
    }
}

pub(crate) struct Line {
    state: Mutex<State>,
    changed: Condvar,
    output: Box<dyn Fn(Vec<u8>) -> bool + Send + Sync>,
}

impl Line {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.changed.notify_all();
    }

    fn set_busy(&self, state: &mut State) {
        state.busy_since = Some(Instant::now());
        self.changed.notify_all();
    }

    pub(crate) fn resize(&self, size: ScreenSize) {
        self.change(|state| {
            state.resized = true;
            state.size = size;
        });
    }

    pub(crate) fn recolor(&self, appearance: SessionAppearance) {
        self.change(|state| {
            state.recolored = true;
            state.appearance = Some(appearance);
        });
    }

    pub(crate) fn ask_redraw(&self) {
        self.change(|state| state.redraw_asked = true);
    }

    pub(crate) fn input(&self, bytes: Vec<u8>, typed: bool) -> std::io::Result<usize> {
        let mut state = self.state();
        if state.closed {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the drawn program is closed",
            ));
        }
        let count = bytes.len();
        if state.phase != Phase::Running || state.telling {
            state.restart_asked = true;
            if typed {
                drop(state);
                self.changed.notify_all();
                return Ok(count);
            }
        }
        if state.input_bytes + count > MAX_INPUT_BYTES && !state.input.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "the drawn program is not reading its input",
            ));
        }
        state.input_bytes += count;
        state.input.push_back(bytes);
        drop(state);
        self.changed.notify_all();
        Ok(count)
    }

    pub(crate) fn reply(&self, bytes: Vec<u8>) {
        let runs = {
            let state = self.state();
            state.phase == Phase::Running && !state.telling
        };
        if runs && let Err(error) = self.input(bytes, false) {
            log::debug!("paneflow-host: a terminal reply to a drawn program was dropped: {error}");
        }
    }

    pub(crate) fn close(&self) {
        self.change(|state| state.closed = true);
    }
}

pub struct Screen {
    line: Arc<Line>,
    run: u64,
    drawing: u64,
}

#[derive(Clone)]
pub struct ScreenHandle {
    line: Arc<Line>,
    run: u64,
    drawing: u64,
}

impl ScreenHandle {
    pub fn wake(&self) {
        self.line.change(|state| state.woken = true);
    }

    pub fn tell_news(&self) {
        self.line.change(|state| state.news += 1);
    }

    pub fn is_closed(&self) -> bool {
        self.line.state().is_over_for(self.run, self.drawing)
    }

    pub fn interrupt(&self) {
        self.line.change(|state| {
            if state.closed || state.run != self.run || state.drawing != self.drawing {
                return;
            }
            if state.phase == Phase::Running {
                state.drawing += 1;
            }
            state.restart_asked = true;
        });
    }
}

impl Screen {
    pub fn handle(&self) -> ScreenHandle {
        ScreenHandle {
            line: Arc::clone(&self.line),
            run: self.run,
            drawing: self.drawing,
        }
    }

    pub fn next_drawing(&self) -> Self {
        let mut state = self.line.state();
        if !state.is_over(self.run) {
            state.drawing += 1;
            state.restart_asked = false;
        }
        Self {
            line: Arc::clone(&self.line),
            run: self.run,
            drawing: state.drawing,
        }
    }

    pub fn tell(&self, text: &str) -> Result<(), ScreenClosed> {
        self.write(told_text(text).as_bytes())?;
        self.line.change(|state| {
            state.telling = true;
            state.restart_asked = false;
            state.busy_since = None;
        });
        Ok(())
    }

    pub fn news(&self) -> u64 {
        self.line.state().news
    }

    pub fn wait_for_news(&self, known: u64) -> bool {
        let mut state = self
            .line
            .changed
            .wait_while(self.line.state(), |state| {
                state.news == known
                    && !state.restart_asked
                    && !state.is_over_for(self.run, self.drawing)
            })
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut state.restart_asked)
    }

    pub fn stop_telling(&self) {
        self.line.change(|state| {
            if std::mem::take(&mut state.telling) {
                state.busy_since = Some(Instant::now());
            }
        });
    }

    pub fn size(&self) -> ScreenSize {
        self.line.state().size
    }

    pub fn directory(&self, path: &std::path::Path) -> Result<(), ScreenClosed> {
        if let Ok(url) = url::Url::from_directory_path(path) {
            self.write(format!("\x1b]7;{url}\x1b\\").as_bytes())?;
        }
        Ok(())
    }

    pub fn appearance(&self) -> Option<SessionAppearance> {
        self.line.state().appearance.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.line.state().is_over_for(self.run, self.drawing)
    }

    pub fn wait(&self, patience: Option<Duration>) -> Waited {
        let deadline = patience.map(|patience| Instant::now() + patience);
        let mut state = self.line.state();
        if state.is_over_for(self.run, self.drawing) {
            return Waited::Closed;
        }
        state.busy_since = None;
        if state.noticed_at.take().is_some() {
            state.redraw_asked = true;
        }
        loop {
            if state.is_over_for(self.run, self.drawing) {
                return Waited::Closed;
            }
            if let Some(event) = state.next_event() {
                self.line.set_busy(&mut state);
                return Waited::Event(event);
            }
            state = match deadline {
                None => self
                    .line
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        self.line.set_busy(&mut state);
                        return Waited::Elapsed;
                    }
                    self.line
                        .changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), ScreenClosed> {
        {
            let mut state = self.line.state();
            if state.is_over_for(self.run, self.drawing) {
                return Err(ScreenClosed);
            }
            state.busy_since = None;
        }
        let taken = bytes.is_empty() || (self.line.output)(bytes.to_vec());
        let mut state = self.line.state();
        if !taken || state.is_over_for(self.run, self.drawing) {
            return Err(ScreenClosed);
        }
        self.line.set_busy(&mut state);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Patience {
    pub(crate) unresponsive_after: Duration,
    pub(crate) close: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            unresponsive_after: UNRESPONSIVE_AFTER,
            close: CLOSE_PATIENCE,
        }
    }
}

pub(crate) fn start(
    program: DrawnProgram,
    size: ScreenSize,
    appearance: Option<SessionAppearance>,
    patience: Patience,
    output: impl Fn(Vec<u8>) -> bool + Send + Sync + 'static,
    returned: impl FnOnce() + Send + 'static,
) -> Result<Arc<Line>, String> {
    let line = Arc::new(Line {
        state: Mutex::new(State {
            phase: Phase::Running,
            run: 0,
            closed: false,
            input: VecDeque::new(),
            input_bytes: 0,
            size,
            appearance,
            resized: false,
            recolored: false,
            redraw_asked: false,
            woken: false,
            restart_asked: false,
            busy_since: None,
            noticed_at: None,
            news: 0,
            drawing: 0,
            telling: false,
        }),
        changed: Condvar::new(),
        output: Box::new(output),
    });
    let supervised = Arc::clone(&line);
    std::thread::Builder::new()
        .name("paneflow-host-drawn".into())
        .spawn(move || {
            if supervise(&supervised, &program, patience) {
                returned();
            }
        })
        .map_err(|error| format!("cannot start the drawn program: {error}"))?;
    Ok(line)
}

fn supervise(line: &Arc<Line>, program: &DrawnProgram, patience: Patience) -> bool {
    loop {
        run_once(line, program);
        match watch(line, program, patience) {
            Outcome::Returned => return true,
            Outcome::Closed => {
                await_thread(line, program, patience.close);
                return false;
            }
            Outcome::Failed(reason) => {
                log::warn!("paneflow-host: {} failed: {reason}", program.name);
                (line.output)(error_text(&reason).into_bytes());
                if !await_restart(line) {
                    return false;
                }
                (line.output)(b"\x1b[H\x1b[2J".to_vec());
            }
        }
    }
}

struct Leaving {
    line: Arc<Line>,
    run: u64,
    outcome: Result<(), String>,
}

impl Leaving {
    fn with(mut self, outcome: Result<(), String>) {
        self.outcome = outcome;
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        let outcome = std::mem::replace(&mut self.outcome, Ok(()));
        let run = self.run;
        self.line.change(|state| {
            if state.run == run {
                if outcome.is_err() {
                    state.input.clear();
                    state.input_bytes = 0;
                }
                state.phase = Phase::Returned(outcome);
            }
        });
    }
}

fn run_once(line: &Arc<Line>, program: &DrawnProgram) {
    let run = line.state().begin_run();
    let work = Arc::clone(&program.run);
    let leaving = Leaving {
        line: Arc::clone(line),
        run,
        outcome: Err("it ended without an answer".into()),
    };
    let spawned = std::thread::Builder::new()
        .name("paneflow-host-drawing".into())
        .spawn(move || {
            let drawing = leaving.line.state().drawing;
            let screen = Screen {
                line: Arc::clone(&leaving.line),
                run,
                drawing,
            };
            leaving.with(
                catch_unwind(AssertUnwindSafe(move || work(screen)))
                    .unwrap_or_else(|panic| Err(panic_text(&*panic))),
            );
        });
    if let Err(error) = spawned {
        line.change(|state| {
            state.phase = Phase::Returned(Err(format!("cannot start its thread: {error}")));
        });
    }
}

enum Outcome {
    Returned,
    Failed(String),
    Closed,
}

fn watch(line: &Line, program: &DrawnProgram, patience: Patience) -> Outcome {
    let mut state = line.state();
    loop {
        if state.closed {
            return Outcome::Closed;
        }
        if matches!(state.phase, Phase::Returned(_)) {
            return match std::mem::replace(&mut state.phase, Phase::Failed) {
                Phase::Returned(Err(reason)) => Outcome::Failed(reason),
                _ => Outcome::Returned,
            };
        }
        let now = Instant::now();
        let due = state.unresponsive_at(patience.unresponsive_after);
        state = match due {
            Some(due) if due <= now => {
                let size = state.size;
                let noticed = (size, state.news);
                let first = state.noticed_at.replace(noticed).is_none();
                drop(state);
                if first {
                    log::warn!("paneflow-host: {} is not responding", program.name);
                }
                (line.output)(notice_text(&program.notice(), size).into_bytes());
                let mut state = line.state();
                if state.phase == Phase::Running && state.noticed_at.is_none() {
                    state.redraw_asked = true;
                    line.changed.notify_all();
                }
                state
            }
            Some(due) => {
                line.changed
                    .wait_timeout(state, due - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => line
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
}

fn await_restart(line: &Line) -> bool {
    let state = line
        .changed
        .wait_while(line.state(), |state| !state.closed && !state.restart_asked)
        .unwrap_or_else(PoisonError::into_inner);
    !state.closed
}

fn await_thread(line: &Line, program: &DrawnProgram, patience: Duration) {
    let still_runs = |state: &mut State| state.phase == Phase::Running;
    let state = line
        .changed
        .wait_timeout_while(line.state(), patience, still_runs)
        .unwrap_or_else(PoisonError::into_inner)
        .0;
    if state.phase != Phase::Running {
        return;
    }
    THREADS_LEFT_BEHIND.fetch_add(1, Ordering::AcqRel);
    log::warn!(
        "paneflow-host: {} did not return within {patience:?} of its terminal closing; its thread stays until it does",
        program.name
    );
    drop(
        line.changed
            .wait_while(state, still_runs)
            .unwrap_or_else(PoisonError::into_inner),
    );
    THREADS_LEFT_BEHIND.fetch_sub(1, Ordering::AcqRel);
    log::info!(
        "paneflow-host: the thread left behind by {} ended",
        program.name
    );
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    let said = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    match said {
        Some(said) => format!("it panicked: {said}"),
        None => "it panicked".into(),
    }
}

fn printable(text: &str) -> String {
    text.chars()
        .map(|shown| if shown == '\n' { ' ' } else { shown })
        .filter(|shown| !shown.is_control())
        .take(MAX_ERROR_CHARS)
        .collect()
}

fn told_text(text: &str) -> String {
    format!(
        "{RESTORE_MODES}\x1b[H\x1b[2J\x1b[?25l{}\r\n",
        text.lines().map(printable).collect::<Vec<_>>().join("\r\n")
    )
}

fn error_text(reason: &str) -> String {
    format!(
        "{RESTORE_MODES}\r\nError: {}\r\nPress a key to start again.\r\n",
        printable(reason)
    )
}

fn notice_text(said: &str, size: ScreenSize) -> String {
    let said: Vec<char> = format!(" {} ", printable(said)).chars().collect();
    let lines: Vec<String> = said
        .chunks(usize::from(size.cols.max(1)))
        .take(usize::from(size.rows))
        .map(String::from_iter)
        .collect();
    let mut text = "\x18\x1b[?2026l\x1b7\x1b[0m".to_string();
    let first = usize::from(size.rows) + 1 - lines.len();
    for (row, line) in (first..).zip(lines) {
        let _ = write!(text, "\x1b[{row};1H\x1b[2K\x1b[7m{line}\x1b[0m");
    }
    text.push_str("\x1b8");
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    const DEADLINE: Duration = Duration::from_secs(30);
    const SIZE: ScreenSize = size(80, 24);

    const fn size(cols: u16, rows: u16) -> ScreenSize {
        ScreenSize {
            cols,
            rows,
            cell: CellSize {
                width: 8,
                height: 16,
            },
        }
    }

    struct Bench {
        line: Arc<Line>,
        shown: Receiver<Vec<u8>>,
        returned: Receiver<()>,
    }

    impl Bench {
        fn start(
            patience: Patience,
            run: impl Fn(Screen) -> Result<(), String> + Send + Sync + 'static,
        ) -> Self {
            let (output, shown) = channel();
            let (done, returned) = channel();
            let output = Mutex::new(output);
            let line = start(
                DrawnProgram::new("sample", run),
                SIZE,
                None,
                patience,
                move |bytes| output.lock().unwrap().send(bytes).is_ok(),
                move || done.send(()).unwrap(),
            )
            .unwrap();
            Self {
                line,
                shown,
                returned,
            }
        }

        fn shows(&self, wanted: &str) -> String {
            let mut seen = String::new();
            while !seen.contains(wanted) {
                let bytes = self.shown.recv_timeout(DEADLINE).unwrap_or_else(|_| {
                    panic!("{wanted:?} never came after {seen:?}");
                });
                seen.push_str(&String::from_utf8(bytes).unwrap());
            }
            seen
        }
    }

    fn patient() -> Patience {
        Patience {
            unresponsive_after: DEADLINE,
            close: DEADLINE,
        }
    }

    fn look(shade: u8) -> SessionAppearance {
        SessionAppearance {
            foreground: [shade; 3],
            background: [0; 3],
            cursor: [shade; 3],
            palette: Vec::new(),
            dark: true,
        }
    }

    struct Stuck {
        release: Sender<()>,
        events: Receiver<ScreenEvent>,
    }

    fn sticks_on_its_first_input(patience: Patience) -> (Bench, Stuck) {
        let (entered, blocked) = channel();
        let (release, released) = channel::<()>();
        let (seen, events) = channel();
        let shared = Mutex::new((entered, released, seen));
        let run = move |screen: Screen| {
            let shared = shared.lock().unwrap();
            let mut first = true;
            loop {
                match screen.wait(None) {
                    Waited::Event(ScreenEvent::Input(_)) if std::mem::take(&mut first) => {
                        shared.0.send(()).unwrap();
                        let _ = shared.1.recv();
                    }
                    Waited::Event(event) => shared.2.send(event).unwrap(),
                    Waited::Elapsed => {}
                    Waited::Closed => return Ok(()),
                }
            }
        };
        let bench = Bench::start(patience, run);
        bench.line.input(b"block".to_vec(), true).unwrap();
        blocked.recv_timeout(DEADLINE).unwrap();
        let stuck = Stuck { release, events };
        (bench, stuck)
    }

    #[test]
    fn a_full_queue_refuses_input_and_keeps_the_last_size_and_colors() {
        let (bench, Stuck { release, events }) = sticks_on_its_first_input(patient());
        let mut taken = 0;
        while bench.line.input(vec![b'x'; 1024], true).is_ok() {
            taken += 1;
        }
        assert_eq!(taken, MAX_INPUT_BYTES / 1024);
        for step in 1..=200 {
            bench.line.resize(size(80 + step, 24));
            bench.line.recolor(look(u8::try_from(step).unwrap()));
        }
        release.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(DEADLINE).unwrap(),
            ScreenEvent::Resized(size(280, 24))
        );
        assert_eq!(
            events.recv_timeout(DEADLINE).unwrap(),
            ScreenEvent::Recolored(Box::new(look(200)))
        );
        for _ in 0..taken {
            assert_eq!(
                events.recv_timeout(DEADLINE).unwrap(),
                ScreenEvent::Input(vec![b'x'; 1024])
            );
        }
        bench.line.input(b"again".to_vec(), true).unwrap();
        assert_eq!(
            events.recv_timeout(DEADLINE).unwrap(),
            ScreenEvent::Input(b"again".to_vec())
        );
        bench.line.close();
    }

    #[test]
    fn a_stuck_program_is_named_on_its_screen_and_redraws_once_it_answers() {
        let (bench, Stuck { release, events }) = sticks_on_its_first_input(Patience {
            unresponsive_after: Duration::from_millis(50),
            close: DEADLINE,
        });
        assert!(bench.shows("sample is not responding").contains("[24;1H"));
        bench.line.resize(size(60, 10));
        assert!(bench.shows("sample is not responding").contains("[10;1H"));
        release.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(DEADLINE).unwrap(),
            ScreenEvent::Resized(size(60, 10))
        );
        assert_eq!(
            events.recv_timeout(DEADLINE).unwrap(),
            ScreenEvent::RedrawAsked
        );
        bench.line.close();
    }

    #[test]
    fn a_failure_is_written_out_and_a_key_starts_the_program_again() {
        let attempts = AtomicUsize::new(0);
        let bench = Bench::start(patient(), move |screen| {
            match attempts.fetch_add(1, Ordering::SeqCst) {
                0 => Err("the \x1b[31mdisk\n is full".into()),
                1 => panic!("lost its way"),
                _ => {
                    let text = match screen.wait(None) {
                        Waited::Event(ScreenEvent::Input(bytes)) => bytes,
                        other => format!("{other:?}").into_bytes(),
                    };
                    screen.write(&text).unwrap();
                    Ok(())
                }
            }
        });
        let told = bench.shows("Press a key to start again.");
        assert!(told.contains("Error: the [31mdisk  is full"), "{told:?}");
        bench.line.input(b"k".to_vec(), true).unwrap();
        let told = bench.shows("Press a key to start again.");
        assert!(
            told.contains("Error: it panicked: lost its way"),
            "{told:?}"
        );
        bench
            .line
            .input(b"typed by a program".to_vec(), false)
            .unwrap();
        bench.shows("typed by a program");
        bench.returned.recv_timeout(DEADLINE).unwrap();
    }

    #[test]
    fn interrupting_a_drawing_starts_its_program_again_even_after_it_failed() {
        for interrupted_first in [false, true] {
            let (handles, handle) = channel();
            let (go, gone) = channel::<()>();
            let (handles, gone) = (Mutex::new(handles), Mutex::new(gone));
            let attempts = AtomicUsize::new(0);
            let bench = Bench::start(patient(), move |screen| {
                if attempts.fetch_add(1, Ordering::SeqCst) > 0 {
                    screen.write(b"drawn again").unwrap();
                    return Ok(());
                }
                handles.lock().unwrap().send(screen.handle()).unwrap();
                gone.lock().unwrap().recv().unwrap();
                Err("a mistake in the module".into())
            });
            let drawing = handle.recv_timeout(DEADLINE).unwrap();
            if interrupted_first {
                drawing.interrupt();
                go.send(()).unwrap();
            } else {
                go.send(()).unwrap();
                bench.shows("Press a key to start again.");
                drawing.interrupt();
            }
            bench.shows("drawn again");
            bench.returned.recv_timeout(DEADLINE).unwrap();
        }
    }

    #[test]
    fn closing_a_stuck_program_counts_its_thread_until_it_returns() {
        let (bench, stuck) = sticks_on_its_first_input(Patience {
            unresponsive_after: DEADLINE,
            close: Duration::ZERO,
        });
        bench.line.close();
        assert!(bench.line.input(b"late".to_vec(), true).is_err());
        let until = |wanted: usize| {
            let deadline = Instant::now() + DEADLINE;
            while threads_left_behind() != wanted {
                assert!(Instant::now() < deadline, "never {wanted} threads left");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(1);
        stuck.release.send(()).unwrap();
        until(0);
        assert!(bench.returned.try_recv().is_err());
    }
}
