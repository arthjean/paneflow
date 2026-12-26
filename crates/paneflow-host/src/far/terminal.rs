use std::io::{self, Read, Write};
use std::sync::Arc;

use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};

use super::{Far, InbandScanner, Opened, Piece, READ_SLICE, StreamMessage, StreamRead, Task, lock};
use crate::data_stream::parse_message;
use crate::host::CellSize;

const MAX_TYPED_WAITING: usize = 1024 * 1024;
const LOST_CONNECTION_EXIT: u32 = 1;

pub(crate) struct FarPty(pub(crate) Arc<Far>);

type RestoreScreen = Box<dyn Fn(Vec<u8>) -> bool + Send>;

impl FarPty {
    pub(crate) fn reader(
        &self,
        restore_screen: Option<RestoreScreen>,
    ) -> anyhow::Result<Box<dyn Read + Send>> {
        let opened = lock(&self.0.opened)
            .take()
            .ok_or_else(|| io::Error::other("the terminal stream is already read"))?;
        Ok(Box::new(FarReader {
            scanner: InbandScanner::new(opened.stream.nonce()),
            opened,
            ready: Vec::new(),
            ended: false,
            far: Arc::clone(&self.0),
            restore_screen,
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
        Ok(Box::new(FarWriter(Arc::clone(&self.0))))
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

struct FarWriter(Arc<Far>);

impl Write for FarWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let far = &self.0;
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
        outbox.typed += bytes.len();
        match outbox.tasks.back_mut() {
            Some(Task::Input(waiting)) => waiting.extend_from_slice(bytes),
            _ => outbox.tasks.push_back(Task::Input(bytes.to_vec())),
        }
        far.changed.notify_all();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct FarReader {
    opened: Opened,
    scanner: InbandScanner,
    ready: Vec<u8>,
    ended: bool,
    far: Arc<Far>,
    restore_screen: Option<RestoreScreen>,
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
                        if let Some(title) = facts.title.filter(|title| !title.is_empty()) {
                            let title: String = title.chars().filter(|c| !c.is_control()).collect();
                            self.ready.extend(format!("\x1b]2;{title}\x1b\\").bytes());
                        }
                    }
                    _ => {}
                },
            }
        }
    }

    fn end(&mut self, code: u32) {
        self.ended = true;
        self.far.ended(code);
    }

    fn lose(&mut self) {
        if !lock(&self.far.outbox).ending {
            let label: String = self
                .far
                .machine
                .label
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            self.ready.extend(
                format!("\r\n\x1b[0mThe remote terminal on {label} could not be recovered.\r\n")
                    .bytes(),
            );
        }
        self.end(LOST_CONNECTION_EXIT);
    }

    fn reopen(&mut self) -> Result<bool, super::FarError> {
        let Some(restore) = &self.restore_screen else {
            return Ok(false);
        };
        let (opened, snapshot) = self.far.machine.open_screen(&self.far.remote.session)?;
        if !restore(snapshot) {
            return Ok(false);
        }
        self.scanner = InbandScanner::new(opened.stream.nonce());
        self.opened = opened;
        let pending = std::mem::take(&mut self.opened.pending);
        self.take_in(&pending);
        Ok(true)
    }

    fn resume(&mut self, fresh_screen: bool) -> bool {
        use paneflow_wire::data::{DataStream, OpenError, RESUME_WINDOW, Reject};
        use std::time::Instant;

        let far = Arc::clone(&self.far);
        let link = &far.machine.link;
        let until = Instant::now() + RESUME_WINDOW;
        let mut next = Instant::now();
        let mut delay = super::RECONNECT_FIRST;
        let mut last_reported = None;
        let mut reopen = fresh_screen;
        loop {
            let now = Instant::now();
            if link.is_closed() || lock(&far.outbox).ending {
                far.report_outage(None, false);
                return false;
            }
            reopen |= now >= until;
            if link.is_connected() && now >= next {
                if !reopen {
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
                        Err(
                            OpenError::Io(_)
                            | OpenError::Closed(None)
                            | OpenError::Rejected(Reject::AlreadyConnected | Reject::Limit, _),
                        ) => {}
                        Err(
                            OpenError::Rejected(Reject::Unknown | Reject::Unavailable, _)
                            | OpenError::Closed(Some((paneflow_wire::data::CLOSE_RECONNECT, _))),
                        ) => {
                            reopen = true;
                        }
                        Err(error) => {
                            log::warn!(
                                "paneflow-host: a terminal on {} cannot be read further: {error}",
                                far.machine.label
                            );
                            far.report_outage(None, false);
                            return false;
                        }
                    }
                }
                if reopen {
                    match self.reopen() {
                        Ok(restored) => {
                            far.report_outage(None, false);
                            return restored;
                        }
                        Err(error) if error.code == super::ERR_HOST_UNREACHABLE => {}
                        Err(error) => {
                            log::warn!(
                                "paneflow-host: a terminal on {} cannot be opened again: {}",
                                far.machine.label,
                                error.message
                            );
                            far.report_outage(None, false);
                            return false;
                        }
                    }
                }
                next = Instant::now() + delay;
                delay = delay.saturating_mul(2).min(super::RECONNECT_CEILING);
            }
            let needs_answer = far.machine.questions.went_unanswered();
            let report = (!needs_answer).then(|| link.next_reconnect().unwrap_or(next));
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
            match self.opened.stream.read(READ_SLICE) {
                StreamRead::Bytes(bytes) => self.take_in(&bytes),
                StreamRead::Idle if self.far.machine.is_connected() => {}
                event @ (StreamRead::Idle | StreamRead::Closed(_) | StreamRead::Dropped) => {
                    let needs_snapshot = matches!(
                        event,
                        StreamRead::Closed(Some((paneflow_wire::data::CLOSE_RECONNECT, _)))
                    );
                    if !self.resume(needs_snapshot) {
                        self.lose();
                    }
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
