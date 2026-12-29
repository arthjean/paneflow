use std::os::fd::RawFd;

use super::unix::{Reader, terminal, unread_of};
use super::*;

type Fact = (&'static str, fn() -> Result<(), String>);

const FACTS: [Fact; 5] = [
    (
        "the master counts what a program has not read",
        the_master_counts_unread_input,
    ),
    (
        "a raw terminal holds 1022 bytes, then refuses more",
        a_raw_terminal_holds_1022_bytes,
    ),
    (
        "in line mode the master counts whole lines only",
        line_mode_counts_whole_lines,
    ),
    (
        "in line mode a line past 1024 bytes is accepted and thrown away",
        a_line_past_1024_bytes_is_thrown_away,
    ),
    (
        "the master can drop what is unread",
        the_master_drops_unread_input,
    ),
];

const DEFECT: Fact = (
    "a queue that went round is damaged when line mode returns",
    a_queue_that_went_round_is_damaged,
);

struct Open {
    pty: portable_pty::PtyPair,
    program: Reader,
}

impl Open {
    fn by_line(by_line: bool) -> Self {
        let pty = terminal();
        let program = Reader::of(&pty);
        program.read_by_line(by_line);
        let opened = Self { pty, program };
        let master = opened.master();
        let flags = unsafe { libc::fcntl(master, libc::F_GETFL) };
        let set = unsafe { libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
        opened
    }

    fn master(&self) -> RawFd {
        self.pty.master.as_raw_fd().expect("a real terminal")
    }

    fn accepts(&self, bytes: &[u8]) -> usize {
        let written = unsafe { libc::write(self.master(), bytes.as_ptr().cast(), bytes.len()) };
        usize::try_from(written).unwrap_or(0)
    }

    fn unread(&self) -> usize {
        unread_of(self.master())
    }
}

fn same<T: std::fmt::Debug + PartialEq>(what: &str, got: T, wanted: T) -> Result<(), String> {
    if got == wanted {
        return Ok(());
    }
    Err(format!("{what}: {got:?} instead of {wanted:?}"))
}

fn the_master_counts_unread_input() -> Result<(), String> {
    let mut open = Open::by_line(false);
    same("written", open.accepts(b"0123456789"), 10)?;
    same("unread", open.unread(), 10)?;
    same("read", open.program.read(4), b"0123".to_vec())?;
    same("unread after a read", open.unread(), 6)
}

fn a_raw_terminal_holds_1022_bytes() -> Result<(), String> {
    let open = Open::by_line(false);
    same("taken of 3000", open.accepts(&[b'x'; 3000]), 1022)?;
    same("taken once full", open.accepts(b"x"), 0)
}

fn line_mode_counts_whole_lines() -> Result<(), String> {
    let open = Open::by_line(true);
    open.accepts(b"abc");
    same("unread before the end of the line", open.unread(), 0)?;
    open.accepts(b"\r");
    same("unread after it", open.unread(), 4)
}

fn a_line_past_1024_bytes_is_thrown_away() -> Result<(), String> {
    let mut open = Open::by_line(true);
    same("taken of 3000", open.accepts(&[b'x'; 3000]), 3000)?;
    open.accepts(b"\r");
    same("unread", open.unread(), 0)?;
    open.program.read_by_line(false);
    same("kept", open.program.read(4096).len(), 1024)
}

fn the_master_drops_unread_input() -> Result<(), String> {
    let open = Open::by_line(false);
    open.accepts(&[b'x'; 3000]);
    let dropped = unsafe { libc::tcflush(open.master(), libc::TCIFLUSH) };
    same("tcflush", dropped, 0)?;
    same("unread", open.unread(), 0)?;
    same("taken after it", open.accepts(b"y"), 1)
}

fn a_queue_that_went_round_is_damaged() -> Result<(), String> {
    let mut open = Open::by_line(false);
    let text = numbered_lines(70);
    let first = open.accepts(text.as_bytes());
    let mut read = open.program.read(600);
    open.accepts(&text.as_bytes()[first..]);
    open.program.read_by_line(true);
    open.unread();
    open.program.read_by_line(false);
    read.extend(open.program.read(4096));
    let read = String::from_utf8_lossy(&read).replace('\r', "\n");
    if read == text.replace('\r', "\n") {
        return Err("the text came whole, so this macOS no longer needs paced writes".into());
    }
    Ok(())
}

pub(super) fn what_the_kernel_does() -> String {
    report(&FACTS) + &report(&[DEFECT])
}

fn report(facts: &[Fact]) -> String {
    facts
        .iter()
        .map(|(fact, check)| match check() {
            Ok(()) => format!("as expected: {fact}\n"),
            Err(found) => format!("WRONG: {fact} ({found})\n"),
        })
        .collect()
}

#[test]
fn the_macos_kernel_holds_input_the_way_the_writer_expects() {
    println!("{}", report(&[DEFECT]));
    let found = report(&FACTS);
    assert!(!found.contains("WRONG"), "{found}");
}

#[test]
fn an_interrupt_reaches_a_program_that_reads_nothing_of_a_long_text() {
    for text in [numbered_lines(400), "x".repeat(5000), numbered_lines(1)] {
        let mut spec = echo_shell_spec(80, 24);
        let program =
            "trap 'echo INTER''RUPTED; exit 7' INT; echo REA''DY; while :; do sleep 1; done";
        spec.args = vec!["-c".into(), program.into()];
        let runtime = SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {}))
            .expect("the program starts");
        wait_for_output(&runtime, "READY", 0);
        let length = text.len();
        runtime.input(text.into_bytes()).expect("the text is taken");
        runtime.input(b"\x03".to_vec()).expect("Ctrl+C is taken");
        let interrupted = wait_until(Duration::from_secs(60), || runtime.exit().is_some());
        let exit = runtime.exit();
        let waiting = runtime.resources().input_queued_bytes;
        let _ = runtime.stop();
        assert!(
            interrupted && exit.as_ref().is_some_and(|exit| exit.code == 7),
            "{length} bytes, then Ctrl+C: ended {exit:?}, {waiting} bytes never written\n{}",
            what_the_kernel_does()
        );
    }
}
