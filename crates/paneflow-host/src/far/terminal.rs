use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};

use super::moves::Connection;
use super::{
    Far, InbandScanner, Machine, Opened, Piece, READ_SLICE, Screen, StreamMessage, StreamRead,
    Task, Typed, lock,
};
use crate::data_stream::parse_message;
use crate::host::CellSize;

const MAX_TYPED_WAITING: usize = 1024 * 1024;
const TYPED_AT_ONCE: usize = 32 * 1024;
const LOST_CONNECTION_EXIT: u32 = 1;

pub(crate) struct FarPty(pub(crate) Arc<Far>);

type RestoreScreen = Box<dyn Fn(Screen) -> bool + Send>;

impl FarPty {
    pub(crate) fn reader(
        &self,
        restore_screen: Option<RestoreScreen>,
    ) -> anyhow::Result<Box<dyn Read + Send>> {
        if let Some(screen) = lock(&self.0.last_screen).take() {
            return Ok(Box::new(io::Cursor::new(screen)));
        }
        let opened = lock(&self.0.opened)
            .take()
            .ok_or_else(|| io::Error::other("the terminal stream is already read"))?;
        Ok(Box::new(FarReader {
            scanner: InbandScanner::new(opened.stream.nonce()),
            opened,
            connection: self.0.opened_on.clone(),
            ready: Vec::new(),
            ended: false,
            far: Arc::clone(&self.0),
            restore_screen,
            resumed_at: None,
            resume_pause: RESUME_AGAIN_FIRST,
        }))
    }
}

impl MasterPty for FarPty {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        let pixels = |all: u16, cells: u16| all.checked_div(cells).unwrap_or_default();
        self.0.ask(Task::Size(
            size.cols,
            size.rows,
            CellSize {
                width: pixels(size.pixel_width, size.cols),
                height: pixels(size.pixel_height, size.rows),
            },
        ));
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
        self.reader(None)
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    #[cfg(unix)]
    fn process_group_leader(&self) -> Option<libc::pid_t> {
        None
    }

    #[cfg(unix)]
    fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }

    #[cfg(unix)]
    fn tty_name(&self) -> Option<std::path::PathBuf> {
        None
    }
}

impl Far {
    pub(crate) fn type_in(&self, typed: Typed) -> io::Result<()> {
        let far = self;
        let mut outbox = lock(&far.outbox);
        while outbox.typed > MAX_TYPED_WAITING && outbox.exit.is_none() && !outbox.ending {
            outbox = far
                .changed
                .wait_timeout(outbox, READ_SLICE)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        if outbox.exit.is_some() || outbox.ending {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if let Some(loss) = outbox
            .lost
            .as_mut()
            .filter(|loss| loss.program == typed.program && typed.at <= loss.found_at)
        {
            let tell = typed.by_the_user && !std::mem::replace(&mut loss.told, true);
            let connected = far.machine().is_connected();
            for report in &typed.reports {
                outbox.gap.opens_for(report, Instant::now(), connected);
            }
            drop(outbox);
            if tell {
                far.tell_lost_input();
            }
            return Ok(());
        }
        outbox.typed += typed.bytes.len();
        match outbox.tasks.back_mut() {
            Some(Task::Input(waiting))
                if waiting.program == typed.program
                    && waiting.bytes.len() + typed.bytes.len() <= TYPED_AT_ONCE =>
            {
                waiting.bytes.extend_from_slice(&typed.bytes);
                waiting.by_the_user |= typed.by_the_user;
                waiting.reports.extend(typed.reports);
            }
            _ => outbox.tasks.push_back(Task::Input(typed)),
        }
        far.changed.notify_all();
        Ok(())
    }
}

const RESUME_AGAIN_FIRST: Duration = Duration::from_millis(250);
const RESUME_AGAIN_CEILING: Duration = Duration::from_secs(4);

pub(super) fn set_title(title: &str) -> Vec<u8> {
    let title: String = title.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]2;{title}\x1b\\").into_bytes()
}

struct FarReader {
    opened: Opened,
    connection: Connection,
    scanner: InbandScanner,
    ready: Vec<u8>,
    ended: bool,
    far: Arc<Far>,
    restore_screen: Option<RestoreScreen>,
    resumed_at: Option<Instant>,
    resume_pause: Duration,
}

impl FarReader {
    fn take_in(&mut self, bytes: &[u8]) {
        for piece in self.scanner.feed(bytes) {
            match piece {
                Piece::Bytes(bytes) => self.ready.extend(bytes),
                Piece::Message(message) => match parse_message(&message) {
                    StreamMessage::ChildExited { exit_code } => {
                        let code = exit_code.unwrap_or_default();
                        self.end(code as u32);
                    }
                    StreamMessage::Facts(facts) => {
                        self.take_title(&facts.title.unwrap_or_default());
                    }
                    StreamMessage::InputLost { .. } => self.far.tell_lost_input(),
                    _ => {}
                },
            }
        }
    }

    fn take_title(&mut self, title: &str) {
        if !title.is_empty() {
            self.ready.extend(set_title(title));
        }
    }

    fn end(&mut self, code: u32) {
        self.ended = true;
        self.far.ended(code);
    }

    fn lose(&mut self) {
        if !lock(&self.far.outbox).ending {
            let label = self.far.label();
            self.ready.extend(
                format!("\r\n\x1b[0mThe remote terminal on {label} could not be recovered.\r\n")
                    .bytes(),
            );
        }
        self.end(LOST_CONNECTION_EXIT);
    }

    fn closes_here(&mut self) {
        self.far.close_here();
        self.end(LOST_CONNECTION_EXIT);
    }

    fn end_as_it_did_there(&mut self) -> Result<(), super::FarError> {
        let far = Arc::clone(&self.far);
        match far
            .machine()
            .end_shown_there(&far.remote(), far.exit_policy())?
        {
            Some(end) => {
                self.ready.extend(b"\x1bc\x1b[3J");
                self.take_title(&end.title);
                self.ready.extend(end.screen);
                self.end(end.code);
            }
            None => self.closes_here(),
        }
        Ok(())
    }

    fn reopen(&mut self, machine: &Machine) -> Result<bool, super::FarError> {
        let Some(restore) = &self.restore_screen else {
            return Ok(false);
        };
        let (opened, screen) = machine.open_screen(&self.far.remote().session)?;
        if !restore(screen) {
            return Ok(false);
        }
        self.scanner = InbandScanner::new(opened.stream.nonce());
        self.opened = opened;
        let pending = std::mem::take(&mut self.opened.pending);
        self.take_in(&pending);
        Ok(true)
    }

    fn reads_from_an_old_address(&self) -> bool {
        !Connection::of(&self.far.machine()).is_to_the_machine_of(&self.connection)
    }

    fn resume_or_lose(&mut self, fresh_screen: bool) {
        if self.resume(fresh_screen) {
            self.resumed_at = Some(Instant::now());
        } else {
            self.lose();
        }
    }

    fn when_to_resume(&mut self) -> Instant {
        if let Some(at) = self
            .resumed_at
            .filter(|at| at.elapsed() < RESUME_AGAIN_CEILING)
        {
            let next = at + self.resume_pause;
            self.resume_pause = self
                .resume_pause
                .saturating_mul(2)
                .min(RESUME_AGAIN_CEILING);
            return next;
        }
        self.resume_pause = RESUME_AGAIN_FIRST;
        Instant::now()
    }

    fn resume(&mut self, fresh_screen: bool) -> bool {
        use paneflow_wire::data::{DataStream, OpenError, RESUME_WINDOW, Reject};

        let far = Arc::clone(&self.far);
        let until = Instant::now() + RESUME_WINDOW;
        let mut next = self.when_to_resume();
        let mut delay = super::RECONNECT_FIRST;
        let mut last_reported = None;
        let mut listed_before = None;
        let mut reopen = fresh_screen;
        let left_the_list = |machine: &Machine| {
            let gone = !machine.is_still_listed();
            if gone {
                log::info!(
                    "paneflow-host: {} left the server list, and its terminals close here",
                    machine.label
                );
                machine.leave_the_list();
                far.report_outage(None, false);
            }
            gone
        };
        loop {
            let machine = far.machine();
            let link = &machine.link;
            let connection = Connection::of(&machine);
            let now = Instant::now();
            let (ending, input_waits) = {
                let outbox = lock(&far.outbox);
                (outbox.ending, outbox.sending || outbox.typed > 0)
            };
            if machine.is_over() || ending {
                far.report_outage(None, false);
                return false;
            }
            if input_waits && !machine.questions().went_unanswered() {
                machine.reconnect_soon();
            }
            let next_try = machine.next_reconnect();
            if !link.is_connected() && listed_before != Some(next_try) {
                if left_the_list(&machine) {
                    return false;
                }
                listed_before = Some(next_try);
            }
            reopen |= now >= until || !connection.is_to_the_machine_of(&self.connection);
            if link.is_connected() && now >= next {
                if connection != self.connection && left_the_list(&machine) {
                    return false;
                }
                let is_there = connection == self.connection
                    || match far.find_again(&machine) {
                        Ok(renewed) => {
                            self.connection = connection.clone();
                            reopen |= renewed;
                            true
                        }
                        Err(error) if error.says_it_is_gone() => {
                            log::warn!(
                                "paneflow-host: a terminal that {} lost cannot be created there again, and is closed: {}",
                                far.machine().label,
                                error.message
                            );
                            far.report_outage(None, false);
                            self.closes_here();
                            return true;
                        }
                        Err(_) => false,
                    };
                if is_there && !reopen {
                    let resumed = DataStream::resume(
                        link.endpoint().clone(),
                        crate::data_stream::TERMINAL_SUBPROTOCOL,
                        self.opened.stream.token(),
                        self.opened.stream.received(),
                        super::CALL_TIMEOUT.min(until.saturating_duration_since(now)),
                    );
                    match resumed {
                        Ok(stream) => {
                            self.opened.stream = stream;
                            far.report_outage(None, false);
                            return true;
                        }
                        Err(error) if !error.refuses_an_unpaired_device() => {
                            reopen = !matches!(
                                error,
                                OpenError::Io(_)
                                    | OpenError::Closed(None)
                                    | OpenError::Refused(_)
                                    | OpenError::Malformed(_)
                                    | OpenError::Rejected(
                                        Reject::AlreadyConnected
                                            | Reject::Limit
                                            | Reject::Undecided,
                                        _
                                    )
                            );
                        }
                        Err(error) => {
                            log::warn!(
                                "paneflow-host: a terminal on {} cannot be read further: {error}",
                                far.machine().label
                            );
                            far.report_outage(None, false);
                            return false;
                        }
                    }
                }
                if is_there && reopen {
                    match self.reopen(&machine) {
                        Ok(restored) => {
                            far.report_outage(None, false);
                            return restored;
                        }
                        Err(error)
                            if error.says_it_is_gone()
                                && Connection::of(&machine) == self.connection
                                && self.end_as_it_did_there().is_ok() =>
                        {
                            far.report_outage(None, false);
                            return true;
                        }
                        Err(_) => {}
                    }
                }
                next = Instant::now() + delay;
                delay = delay.saturating_mul(2).min(super::RECONNECT_CEILING);
            }
            let needs_answer = machine.questions().went_unanswered();
            let report = (!needs_answer).then(|| machine.next_reconnect().unwrap_or(next));
            if (needs_answer || report.is_some_and(|at| at > now))
                && last_reported != Some((report, needs_answer))
            {
                far.report_outage(report, needs_answer);
                last_reported = Some((report, needs_answer));
            }
            let _elapsed = far
                .changed
                .wait_timeout(lock(&far.outbox), READ_SLICE)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

impl Read for FarReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let pending = std::mem::take(&mut self.opened.pending);
        self.take_in(&pending);
        while self.ready.is_empty() && !self.ended {
            if lock(&self.far.outbox).ending {
                self.ended = true;
                break;
            }
            if self.reads_from_an_old_address() {
                self.resume_or_lose(true);
                continue;
            }
            match self.opened.stream.read(READ_SLICE) {
                StreamRead::Bytes(bytes) => self.take_in(&bytes),
                StreamRead::Idle if self.far.machine().is_connected() => {}
                event @ (StreamRead::Idle | StreamRead::Closed(_) | StreamRead::Dropped) => {
                    let needs_snapshot = matches!(
                        event,
                        StreamRead::Closed(Some((paneflow_wire::data::CLOSE_RECONNECT, _)))
                    );
                    self.resume_or_lose(needs_snapshot);
                }
            }
        }
        let count = buffer.len().min(self.ready.len());
        buffer[..count].copy_from_slice(&self.ready[..count]);
        self.ready.drain(..count);
        Ok(count)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FarChild(pub(crate) Arc<Far>);

impl Child for FarChild {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(lock(&self.0.outbox).exit.map(ExitStatus::with_exit_code))
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        let mut outbox = lock(&self.0.outbox);
        loop {
            if let Some(code) = outbox.exit {
                return Ok(ExitStatus::with_exit_code(code));
            }
            outbox = self
                .0
                .changed
                .wait(outbox)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn process_id(&self) -> Option<u32> {
        None
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

impl ChildKiller for FarChild {
    fn kill(&mut self) -> io::Result<()> {
        self.0.end();
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}
