use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use super::{Modes, Terminal};

const RING: usize = 1024;
const WRITER_WAITS_AT: usize = 1022;
const LINES_BETWEEN_TWO_LOOKS: usize = 8;
const SIGNALS: [u8; 3] = [3, 26, 28];
const END_OF_FILE: u8 = 4;
const ERASE: u8 = 0x7f;

struct Ring {
    cells: [u8; RING],
    first: usize,
    count: usize,
}

impl Ring {
    fn new() -> Self {
        Self {
            cells: [0; RING],
            first: 0,
            count: 0,
        }
    }

    fn put(&mut self, byte: u8) {
        if self.count == 0 {
            self.first = 0;
        }
        if self.count < RING {
            self.cells[(self.first + self.count) % RING] = byte;
            self.count += 1;
        }
    }

    fn take(&mut self) -> Option<u8> {
        if self.count == 0 {
            return None;
        }
        let byte = self.cells[self.first];
        self.first = (self.first + 1) % RING;
        self.count -= 1;
        Some(byte)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Program {
    NeverReads,
    ReadsByLine,
    ShellBusyFor { looks: usize },
    Shell { running: bool },
}

pub(crate) struct Kernel {
    raw: Ring,
    lines: Ring,
    by_line: bool,
    retype: bool,
    pub(crate) signals_keep_unread: bool,
    pub(crate) program: Program,
    pub(crate) busy_after_each_line: usize,
    pub(crate) read: Vec<u8>,
    pub(crate) signals: usize,
    pub(crate) thrown_away: usize,
    pub(crate) looks_during_a_blink_of_line_mode: usize,
}

impl Kernel {
    fn unread(&self) -> usize {
        self.raw.count + self.lines.count
    }

    fn receive(&mut self, byte: u8) {
        self.retype_after_a_change();
        if SIGNALS.contains(&byte) {
            if !self.signals_keep_unread {
                self.drop_unread();
            }
            self.signals += 1;
            return;
        }
        let byte = if self.by_line && byte == b'\r' {
            b'\n'
        } else {
            byte
        };
        if self.by_line && byte == ERASE {
            self.raw.count = self.raw.count.saturating_sub(1);
            return;
        }
        if self.unread() >= RING {
            self.thrown_away += 1;
            return;
        }
        self.raw.put(byte);
        if self.by_line && matches!(byte, b'\n' | END_OF_FILE) {
            while let Some(byte) = self.raw.take() {
                self.lines.put(byte);
            }
        }
    }

    fn retype_after_a_change(&mut self) {
        if !std::mem::take(&mut self.retype) {
            return;
        }
        let (mut from, count) = (self.raw.first, self.raw.count);
        self.raw.count = 0;
        for _ in 0..count {
            let byte = self.raw.cells[from];
            from = (from + 1) % RING;
            self.receive(byte);
        }
    }

    fn drop_unread(&mut self) {
        self.raw.count = 0;
        self.lines.count = 0;
        self.retype = false;
    }

    pub(crate) fn set_by_line(&mut self, by_line: bool) {
        if by_line && !self.by_line {
            self.retype = true;
        } else if !by_line && self.by_line {
            while let Some(byte) = self.raw.take() {
                self.lines.put(byte);
            }
            std::mem::swap(&mut self.raw, &mut self.lines);
            self.retype = false;
        }
        self.by_line = by_line;
    }

    fn step(&mut self) -> bool {
        match self.program {
            Program::NeverReads | Program::ShellBusyFor { .. } => false,
            Program::ReadsByLine => self.lines.take().map(|byte| self.read.push(byte)).is_some(),
            Program::Shell { running: true } => {
                self.program = Program::Shell { running: false };
                self.retype_after_a_change();
                self.set_by_line(false);
                true
            }
            Program::Shell { running: false } => {
                let Some(byte) = self.raw.take() else {
                    return false;
                };
                let ended = matches!(byte, b'\r' | b'\n');
                self.read.push(if ended { b'\n' } else { byte });
                if ended {
                    self.program = match self.busy_after_each_line {
                        0 => Program::Shell { running: true },
                        looks => Program::ShellBusyFor { looks },
                    };
                    self.set_by_line(true);
                }
                true
            }
        }
    }

    fn read_a_few_lines(&mut self) {
        if let Program::ShellBusyFor { looks } = self.program {
            self.program = match looks {
                0 => Program::Shell { running: true },
                _ => Program::ShellBusyFor { looks: looks - 1 },
            };
            return;
        }
        let mut ended = 0;
        while ended < LINES_BETWEEN_TWO_LOOKS && self.step() {
            if self.read.last() == Some(&b'\n') && self.by_line {
                ended += 1;
            }
        }
    }

    pub(crate) fn run_until_idle(&mut self) {
        while self.step() {}
    }
}

#[derive(Clone)]
pub(crate) struct ModelTerminal(Arc<Mutex<Kernel>>);

impl ModelTerminal {
    pub(crate) fn running(program: Program) -> Self {
        Self(Arc::new(Mutex::new(Kernel {
            raw: Ring::new(),
            lines: Ring::new(),
            by_line: !matches!(program, Program::Shell { running: false }),
            retype: false,
            signals_keep_unread: false,
            program,
            busy_after_each_line: 0,
            read: Vec::new(),
            signals: 0,
            thrown_away: 0,
            looks_during_a_blink_of_line_mode: 0,
        })))
    }

    pub(crate) fn kernel(&self) -> MutexGuard<'_, Kernel> {
        self.0.lock().unwrap()
    }

    pub(crate) fn waiting(&self) -> usize {
        self.kernel().unread()
    }
}

impl Terminal for ModelTerminal {
    fn modes(&self) -> io::Result<Modes> {
        let kernel = self.kernel();
        Ok(Modes {
            by_line: kernel.by_line,
            line_ends: vec![b'\n', b'\r', END_OF_FILE],
            line_edits: [&[ERASE][..], &SIGNALS].concat(),
            signals: SIGNALS.to_vec(),
            signals_keep_unread: kernel.signals_keep_unread,
            least_read: 1,
        })
    }

    fn unread(&self) -> io::Result<usize> {
        let mut kernel = self.kernel();
        if kernel.looks_during_a_blink_of_line_mode > 0 && !kernel.by_line {
            kernel.looks_during_a_blink_of_line_mode -= 1;
            for _ in 0..RING / 2 {
                kernel.step();
            }
            kernel.set_by_line(true);
            kernel.retype_after_a_change();
            let whole_lines = kernel.lines.count;
            kernel.set_by_line(false);
            return Ok(whole_lines);
        }
        kernel.read_a_few_lines();
        kernel.retype_after_a_change();
        let raw = if kernel.by_line { 0 } else { kernel.raw.count };
        Ok(kernel.lines.count + raw)
    }

    fn drop_unread(&self) -> io::Result<()> {
        self.kernel().drop_unread();
        Ok(())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut kernel = self.kernel();
        for byte in bytes {
            while kernel.unread() >= WRITER_WAITS_AT && (kernel.lines.count > 0 || !kernel.by_line)
            {
                if !kernel.step() {
                    return Err(io::Error::other(
                        "the write waits for a program that never reads",
                    ));
                }
            }
            kernel.receive(*byte);
        }
        Ok(())
    }
}
