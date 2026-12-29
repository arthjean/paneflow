use std::io;
use std::time::Duration;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::OpenTerminal;

#[cfg(test)]
pub(crate) mod kernel_model;
#[cfg(test)]
mod tests;

const MOST_UNREAD: usize = 1021;
const LONGEST_LINE: usize = 1024;
const LONGEST_KEY: usize = 4;
const SHORTEST_PAUSE: Duration = Duration::from_micros(250);
const LONGEST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_WAIT_FOR_A_LONG_LINE: Duration = Duration::from_secs(10);

pub(crate) trait Terminal {
    fn modes(&self) -> io::Result<Modes>;
    fn unread(&self) -> io::Result<usize>;
    fn drop_unread(&self) -> io::Result<()>;
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Modes {
    pub(crate) by_line: bool,
    pub(crate) line_ends: Vec<u8>,
    pub(crate) line_edits: Vec<u8>,
    pub(crate) signals: Vec<u8>,
    pub(crate) signals_keep_unread: bool,
    pub(crate) least_read: usize,
}

pub(crate) trait Arrivals {
    fn next_within(&mut self, pause: Duration) -> Arrival;
    fn take_last(&mut self);
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Arrival {
    Nothing,
    Input {
        only_byte: Option<u8>,
        by_the_user: bool,
    },
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sent {
    Whole,
    CutShortByASignal,
}

enum Room {
    For(usize),
    Busy,
    LineTooLong(usize),
    Unknown(usize),
}

pub(crate) struct PacedInput<T> {
    terminal: T,
    maybe_unread: Vec<u8>,
    lost_count: bool,
}

impl<T: Terminal> PacedInput<T> {
    pub(crate) fn new(terminal: T) -> Self {
        Self {
            terminal,
            maybe_unread: Vec::new(),
            lost_count: false,
        }
    }

    pub(crate) fn write(&mut self, input: &[u8], later: &mut dyn Arrivals) -> io::Result<Sent> {
        if let [key] = input
            && let Some(modes) = self.modes_if_signal(*key)
        {
            self.signal(*key, &modes)?;
            return Ok(Sent::Whole);
        }
        if self.lost_count || !self.maybe_unread.is_empty() {
            let _ = self.modes_once_read();
        }
        let is_a_key = input.len() <= LONGEST_KEY;
        let mut line_may_wait = !is_a_key;
        let mut closed = false;
        let mut pause = SHORTEST_PAUSE;
        let mut long_line_waited = Duration::ZERO;
        let mut left = input;
        while !left.is_empty() {
            let room = self.room_for(left).unwrap_or(Room::Unknown(left.len()));
            let ready = match room {
                Room::For(count) => {
                    self.maybe_unread.extend_from_slice(&left[..count]);
                    Some(count)
                }
                Room::Unknown(count) => Some(self.lose_count(count)),
                Room::Busy if is_a_key && self.lost_count => Some(left.len()),
                Room::LineTooLong(count) if !line_may_wait => Some(self.lose_count(count)),
                Room::Busy | Room::LineTooLong(_) if closed => Some(self.lose_count(left.len())),
                Room::Busy | Room::LineTooLong(_) => None,
            };
            if let Some(count) = ready {
                self.terminal.write_all(&left[..count])?;
                left = &left[count..];
                pause = SHORTEST_PAUSE;
                continue;
            }
            let a_long_line_waits = matches!(room, Room::LineTooLong(_));
            match later.next_within(pause) {
                Arrival::Nothing if a_long_line_waits => {
                    long_line_waited += pause;
                    line_may_wait = long_line_waited < LONGEST_WAIT_FOR_A_LONG_LINE;
                    pause = LONGEST_PAUSE.min(pause * 2);
                }
                Arrival::Nothing => pause = LONGEST_PAUSE.min(pause * 2),
                Arrival::Closed => closed = true,
                Arrival::Input {
                    only_byte,
                    by_the_user,
                } => {
                    let signal = only_byte.and_then(|key| Some((key, self.modes_if_signal(key)?)));
                    if let Some((key, modes)) = signal {
                        self.signal(key, &modes)?;
                        if !modes.signals_keep_unread {
                            return Ok(Sent::CutShortByASignal);
                        }
                        later.take_last();
                    } else if by_the_user {
                        line_may_wait = false;
                    }
                }
            }
        }
        Ok(Sent::Whole)
    }

    fn modes_if_signal(&self, key: u8) -> Option<Modes> {
        let modes = self.terminal.modes().ok()?;
        modes.signals.contains(&key).then_some(modes)
    }

    fn signal(&mut self, key: u8, modes: &Modes) -> io::Result<()> {
        if !modes.signals_keep_unread {
            if self.lost_count || self.maybe_unread.len() > MOST_UNREAD {
                let _ = self.terminal.drop_unread();
            }
            self.maybe_unread.clear();
            self.lost_count = false;
        }
        self.terminal.write_all(&[key])
    }

    fn lose_count(&mut self, written: usize) -> usize {
        self.maybe_unread.clear();
        self.lost_count = true;
        written
    }

    fn room_for(&mut self, left: &[u8]) -> io::Result<Room> {
        if !self.lost_count && self.maybe_unread.len() < MOST_UNREAD {
            return Ok(self.room_after_the_unread(left));
        }
        let Some(modes) = self.modes_once_read()? else {
            return Ok(Room::Busy);
        };
        if !modes.by_line {
            return Ok(self.room_after_the_unread(left));
        }
        let line = left
            .iter()
            .position(|byte| modes.line_ends.contains(byte))
            .map_or(left.len(), |at| at + 1);
        let started = &self.maybe_unread;
        let edited = started
            .iter()
            .chain(&left[..line])
            .any(|byte| modes.line_edits.contains(byte));
        Ok(if self.lost_count || edited {
            Room::Unknown(line)
        } else if started.len() + line <= LONGEST_LINE {
            Room::For(line)
        } else if started.len() < MOST_UNREAD {
            Room::For(MOST_UNREAD - started.len())
        } else {
            Room::LineTooLong(line)
        })
    }

    fn modes_once_read(&mut self) -> io::Result<Option<Modes>> {
        let before = self.terminal.modes()?;
        if self.terminal.unread()? > 0 {
            return Ok(None);
        }
        let after = self.terminal.modes()?;
        if !after.by_line && self.terminal.unread()? > 0 {
            return Ok(None);
        }
        let modes = if after.by_line { after } else { before };
        if modes.by_line {
            let ends_a_line = |byte: &u8| modes.line_ends.contains(byte);
            let last_end = self.maybe_unread.iter().rposition(ends_a_line);
            self.maybe_unread.drain(..last_end.map_or(0, |at| at + 1));
        } else {
            self.lost_count = false;
            self.maybe_unread
                .truncate(modes.least_read.saturating_sub(1));
        }
        Ok(Some(modes))
    }

    fn room_after_the_unread(&self, left: &[u8]) -> Room {
        Room::For(left.len().min(MOST_UNREAD - self.maybe_unread.len()))
    }
}

impl<T: Terminal + ?Sized> Terminal for Box<T> {
    fn modes(&self) -> io::Result<Modes> {
        (**self).modes()
    }

    fn unread(&self) -> io::Result<usize> {
        (**self).unread()
    }

    fn drop_unread(&self) -> io::Result<()> {
        (**self).drop_unread()
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        (**self).write_all(bytes)
    }
}
