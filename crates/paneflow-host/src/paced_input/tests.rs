use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::kernel_model::{ModelTerminal, Program};
use super::{Arrival, Arrivals, PacedInput, Sent, Terminal as _};

const SHELL: Program = Program::Shell { running: false };
const BUSY_SHELL: Program = Program::Shell { running: true };

struct Later {
    began: Instant,
    arrivals: VecDeque<Arrival>,
    waits: usize,
    waited: Duration,
    taken: usize,
}

impl Default for Later {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            arrivals: VecDeque::new(),
            waits: 0,
            waited: Duration::ZERO,
            taken: 0,
        }
    }
}

impl Later {
    fn then(arrivals: impl IntoIterator<Item = Arrival>) -> Self {
        Self {
            arrivals: arrivals.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl Arrivals for Later {
    fn now(&self) -> Instant {
        self.began + self.waited
    }

    fn next_within(&mut self, pause: Duration) -> Arrival {
        self.waits += 1;
        self.waited += pause;
        assert!(self.waits < 1_000_000, "the writer waits forever");
        self.arrivals.pop_front().unwrap_or(Arrival::Nothing)
    }

    fn take_last(&mut self) {
        self.taken += 1;
    }
}

fn typed(byte: u8) -> Arrival {
    Arrival::Input {
        only_byte: Some(byte),
    }
}

fn commands(count: usize, width: usize) -> String {
    (0..count)
        .map(|number| format!("echo {number:04} {number:0width$}\r"))
        .collect()
}

fn as_read(sent: &str) -> String {
    sent.replace('\r', "\n")
}

fn read_by_the_program(terminal: &ModelTerminal) -> String {
    let mut kernel = terminal.kernel();
    kernel.run_until_idle();
    String::from_utf8(kernel.read.clone()).unwrap()
}

#[test]
fn a_text_written_at_once_reaches_a_shell_damaged_once_it_passes_the_kernel_queue() {
    let short = commands(40, 10);
    let mut terminal = ModelTerminal::running(SHELL);
    terminal.write_all(short.as_bytes()).unwrap();
    assert_eq!(read_by_the_program(&terminal), as_read(&short));

    let long = commands(76, 10);
    let mut terminal = ModelTerminal::running(SHELL);
    terminal.write_all(long.as_bytes()).unwrap();
    assert_ne!(read_by_the_program(&terminal), as_read(&long));
}

#[test]
fn a_long_text_reaches_a_shell_whole_and_in_order() {
    for (count, width) in [
        (40, 10),
        (76, 10),
        (400, 10),
        (20, 900),
        (12, 1500),
        (3, 9000),
    ] {
        for program in [SHELL, BUSY_SHELL] {
            let text = commands(count, width);
            let terminal = ModelTerminal::running(program);
            let mut input = PacedInput::new(terminal.clone());
            let sent = input.write(text.as_bytes(), &mut Later::default());
            assert_eq!(sent.unwrap(), Sent::Whole);
            assert_eq!(
                read_by_the_program(&terminal),
                as_read(&text),
                "{count} lines of {width} characters to {program:?}"
            );
            assert_eq!(terminal.kernel().thrown_away, 0);
        }
    }
}

#[test]
fn a_shell_that_blinks_to_line_mode_as_the_writer_looks_loses_nothing() {
    let text = format!("{}\r{}", "x".repeat(1021), commands(100, 10));
    let terminal = ModelTerminal::running(SHELL);
    terminal.kernel().looks_during_a_blink_of_line_mode = 1;
    let mut input = PacedInput::new(terminal.clone());
    input.write(text.as_bytes(), &mut Later::default()).unwrap();
    assert_eq!(terminal.kernel().looks_during_a_blink_of_line_mode, 0);
    assert_eq!(read_by_the_program(&terminal), as_read(&text));
}

#[test]
fn a_line_too_long_for_line_mode_waits_for_a_shell_but_never_without_end() {
    let text = format!("{}\r", "x".repeat(3000));
    let terminal = ModelTerminal::running(Program::NeverReads);
    let mut input = PacedInput::new(terminal.clone());
    let mut alone = Later::default();
    input.write(text.as_bytes(), &mut alone).unwrap();
    assert!(alone.waited >= super::LONGEST_WAIT_FOR_A_LONG_LINE);
    assert_eq!(terminal.waiting(), 1024);
}

#[test]
fn nothing_that_comes_after_a_long_line_shortens_or_extends_its_wait() {
    let answer = Arrival::Input { only_byte: None };
    for arrival in [typed(b'\r'), typed(b'a'), typed(0x7f), answer] {
        let terminal = ModelTerminal::running(Program::NeverReads);
        let mut input = PacedInput::new(terminal.clone());
        let mut later = Later::then([Arrival::Nothing, arrival].repeat(1000));
        input
            .write("x".repeat(3000).as_bytes(), &mut later)
            .unwrap();
        assert!(later.waited >= super::LONGEST_WAIT_FOR_A_LONG_LINE);
        assert!(later.waited <= super::LONGEST_WAIT_FOR_A_LONG_LINE + super::LONGEST_PAUSE);
        assert_eq!(terminal.waiting(), 1024);
    }
}

#[test]
fn a_signal_typed_after_a_long_line_and_enter_passes_at_once() {
    for signal in [3, 26, 28] {
        let terminal = ModelTerminal::running(Program::NeverReads);
        let mut input = PacedInput::new(terminal.clone());
        let mut later = Later::then([typed(b'\r'), typed(0x7f), typed(signal)]);
        let sent = input
            .write("x".repeat(3000).as_bytes(), &mut later)
            .unwrap();
        assert_eq!(sent, Sent::CutShortByASignal);
        assert_eq!(later.waits, 3);
        assert_eq!(terminal.kernel().signals, 1);
        assert_eq!(terminal.waiting(), 0);
    }
}

#[test]
fn enter_alone_waits_for_a_shell_when_the_line_fills_the_kernel_but_never_without_end() {
    let terminal = ModelTerminal::running(Program::NeverReads);
    let mut input = PacedInput::new(terminal.clone());
    let mut alone = Later::default();
    input
        .write("x".repeat(1024).as_bytes(), &mut alone)
        .unwrap();
    assert_eq!(alone.waits, 0);
    input.write(b"\r", &mut alone).unwrap();
    assert!(alone.waited >= super::LONGEST_WAIT_FOR_A_LONG_LINE);
    let waits = alone.waits;
    for key in b"ls\r" {
        input.write(&[*key], &mut alone).unwrap();
    }
    assert_eq!(alone.waits, waits, "the keys after it do not wait again");
}

#[test]
fn a_shell_busy_a_few_seconds_before_each_long_line_gets_them_all_whole() {
    let text = commands(4, 3000);
    let terminal = ModelTerminal::running(Program::ShellBusyFor { looks: 150 });
    terminal.kernel().busy_after_each_line = 150;
    let mut input = PacedInput::new(terminal.clone());
    let mut later = Later::default();
    input.write(text.as_bytes(), &mut later).unwrap();
    assert!(later.waited > super::LONGEST_WAIT_FOR_A_LONG_LINE);
    assert_eq!(read_by_the_program(&terminal), as_read(&text));
}

#[test]
fn keys_and_texts_mixed_reach_a_shell_whole_and_in_order() {
    let terminal = ModelTerminal::running(SHELL);
    let mut input = PacedInput::new(terminal.clone());
    let mut all = String::new();
    for round in 0..40 {
        let text = commands(round, round);
        for part in [text.as_str(), "ls", " ", "-", "l", "\r"] {
            input.write(part.as_bytes(), &mut Later::default()).unwrap();
            all.push_str(part);
        }
    }
    assert_eq!(read_by_the_program(&terminal), as_read(&all));
}

#[test]
fn a_program_that_reads_by_line_gets_every_line_the_kernel_can_hold() {
    let longest = format!("{}\r", "x".repeat(1023));
    let text = format!(
        "{}{longest}{}{longest}",
        commands(200, 10),
        commands(3, 700)
    );
    let terminal = ModelTerminal::running(Program::ReadsByLine);
    let mut input = PacedInput::new(terminal.clone());
    input.write(text.as_bytes(), &mut Later::default()).unwrap();
    assert_eq!(read_by_the_program(&terminal), as_read(&text));

    for key in longest.bytes() {
        input.write(&[key], &mut Later::default()).unwrap();
    }
    assert_eq!(
        read_by_the_program(&terminal),
        as_read(&format!("{text}{longest}"))
    );
}

#[test]
fn an_interrupt_passes_at_once_whatever_waits_for_a_program_that_never_reads() {
    for text in [
        commands(400, 10),
        "x".repeat(5000),
        format!("{}\r", "x".repeat(1023)),
        commands(1, 10),
    ] {
        let terminal = ModelTerminal::running(Program::NeverReads);
        let mut input = PacedInput::new(terminal.clone());
        let sent = input
            .write(text.as_bytes(), &mut Later::then([typed(3)]))
            .unwrap();
        if sent == Sent::Whole {
            input.write(&[3], &mut Later::default()).unwrap();
        }
        assert_eq!(terminal.kernel().signals, 1, "{} bytes", text.len());
        assert_eq!(terminal.waiting(), 0);

        terminal.kernel().program = Program::ReadsByLine;
        let after = commands(100, 10);
        input
            .write(after.as_bytes(), &mut Later::default())
            .unwrap();
        assert_eq!(read_by_the_program(&terminal), as_read(&after));
    }
}

#[test]
fn an_interrupt_that_keeps_unread_input_passes_and_the_text_goes_on() {
    let text = commands(200, 10);
    let terminal = ModelTerminal::running(Program::NeverReads);
    terminal.kernel().signals_keep_unread = true;
    let mut input = PacedInput::new(terminal.clone());
    let mut later = InterruptThenRead {
        terminal: terminal.clone(),
        interrupted: false,
    };
    assert_eq!(
        input.write(text.as_bytes(), &mut later).unwrap(),
        Sent::Whole
    );
    assert!(later.interrupted);
    assert_eq!(terminal.kernel().signals, 1);
    assert_eq!(read_by_the_program(&terminal), as_read(&text));
}

struct InterruptThenRead {
    terminal: ModelTerminal,
    interrupted: bool,
}

impl Arrivals for InterruptThenRead {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn next_within(&mut self, _pause: Duration) -> Arrival {
        if self.interrupted {
            return Arrival::Nothing;
        }
        typed(3)
    }

    fn take_last(&mut self) {
        self.interrupted = true;
        self.terminal.kernel().program = Program::ReadsByLine;
    }
}

#[test]
fn once_a_long_line_has_waited_the_keys_after_it_edit_what_the_kernel_kept() {
    let terminal = ModelTerminal::running(Program::NeverReads);
    let mut input = PacedInput::new(terminal.clone());
    input
        .write("x".repeat(3000).as_bytes(), &mut Later::then([typed(0x7f)]))
        .unwrap();
    assert_eq!(terminal.waiting(), 1024);

    let mut alone = Later::default();
    for _ in 0..1020 {
        input.write(&[0x7f], &mut alone).unwrap();
    }
    input.write(b"\r", &mut alone).unwrap();
    assert_eq!(alone.waits, 0, "no key waits");
    terminal.kernel().program = Program::ReadsByLine;
    assert_eq!(read_by_the_program(&terminal), "xxxx\n");
}

#[test]
fn a_line_corrected_as_it_is_typed_never_waits() {
    let terminal = ModelTerminal::running(Program::NeverReads);
    let mut input = PacedInput::new(terminal.clone());
    let mut alone = Later::default();
    for _ in 0..900 {
        input.write(b"ab\x7f", &mut alone).unwrap();
        input.write(b"\x7f", &mut alone).unwrap();
    }
    input.write(b"end of a line\r", &mut alone).unwrap();
    assert_eq!(alone.waits, 0);
    terminal.kernel().program = Program::ReadsByLine;
    assert_eq!(read_by_the_program(&terminal), "end of a line\n");
}

#[test]
fn keys_typed_ahead_of_a_busy_program_never_wait_while_the_kernel_has_room() {
    for typed_before in ["one more line\r", "a line\x7f\x7fne corrected\r"] {
        let terminal = ModelTerminal::running(Program::ReadsByLine);
        let mut input = PacedInput::new(terminal.clone());
        let mut alone = Later::default();
        let mut type_in = |text: &str| {
            for key in text.bytes() {
                input.write(&[key], &mut alone).unwrap();
            }
        };
        type_in(&typed_before.repeat(100));
        terminal.kernel().run_until_idle();
        terminal.kernel().program = Program::NeverReads;
        type_in(&"ls\r".repeat(300));
        assert_eq!(alone.waits, 0);
        assert_eq!(terminal.waiting(), 900);
    }
}

#[test]
fn a_closed_terminal_ends_the_wait() {
    let terminal = ModelTerminal::running(Program::NeverReads);
    let mut input = PacedInput::new(terminal);
    let closed = std::iter::repeat_n(Arrival::Closed, 4);
    input
        .write(commands(400, 10).as_bytes(), &mut Later::then(closed))
        .expect_err("the write goes to the terminal, which says how it ended");
}
