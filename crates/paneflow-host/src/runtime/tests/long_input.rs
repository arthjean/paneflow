use super::*;
use crate::paced_input::PacedInput;
use crate::paced_input::kernel_model::{ModelTerminal, Program};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;

fn numbered_lines(count: usize) -> String {
    (0..count)
        .map(|number| format!("line {number:04} {number:010}\r"))
        .collect()
}

fn written_to(terminal: &ModelTerminal, inputs: &[&[u8]]) {
    let shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
    let (tx, rx) = channel();
    let mut writer = Some(tx);
    for input in inputs {
        write_pty(
            &mut writer,
            &shared,
            None,
            input.to_vec(),
            Report::default(),
        )
        .expect("the input is accepted");
    }
    let paced = PacedInput::new(Box::new(terminal.clone()) as Box<_>);
    let accounting = Arc::clone(&shared);
    let writing = std::thread::spawn(move || {
        write_pty_queue(&mut WrittenTo::Paced(paced), &rx, &accounting);
    });
    let written = wait_until(Duration::from_secs(60), || {
        shared.input_queued_bytes.load(Ordering::Acquire) == 0
    });
    drop(writer);
    writing.join().expect("the writer ends");
    assert!(written, "the writer still waits");
    assert_eq!(shared.queued_inputs.load(Ordering::Acquire), 0);
}

#[test]
fn an_interrupt_queued_behind_a_long_text_drops_what_came_before_it_and_nothing_after() {
    let terminal = ModelTerminal::running(Program::NeverReads);
    let long = numbered_lines(400);
    written_to(
        &terminal,
        &[long.as_bytes(), b"never run\r", b"\x03", b"after\r"],
    );
    assert_eq!(terminal.kernel().signals, 1);
    terminal.kernel().program = Program::ReadsByLine;
    terminal.kernel().run_until_idle();
    assert_eq!(terminal.kernel().read, b"after\n");
}

#[test]
fn inputs_queued_behind_a_long_text_follow_it_in_order() {
    let terminal = ModelTerminal::running(Program::Shell { running: false });
    let long = numbered_lines(60);
    written_to(&terminal, &[long.as_bytes(), b"l", b"s", b"\r"]);
    terminal.kernel().run_until_idle();
    let read = String::from_utf8(terminal.kernel().read.clone()).unwrap();
    assert_eq!(read, format!("{long}ls\r").replace('\r', "\n"));
}

#[test]
fn enter_sent_apart_from_a_long_line_runs_it_whole_once_a_busy_shell_returns() {
    for length in [1021, 1022, 1023, 1024, 1025, 3000] {
        let terminal = ModelTerminal::running(Program::ShellBusyFor { looks: 12 });
        let line = numbered_lines(200).replace('\r', " ")[..length].to_owned();
        written_to(&terminal, &[line.as_bytes(), b"\r", b"ls\r"]);
        terminal.kernel().run_until_idle();
        let read = String::from_utf8(terminal.kernel().read.clone()).unwrap();
        assert_eq!(read, format!("{line}\nls\n"), "{length} bytes");
    }
}

#[test]
fn an_editing_key_typed_after_a_long_line_reaches_the_shell_behind_the_whole_line() {
    let line = numbered_lines(200).replace('\r', " ");
    for key in [0x7f, 0x15, 0x17, 0x04] {
        let terminal = ModelTerminal::running(Program::ShellBusyFor { looks: 12 });
        written_to(&terminal, &[line.as_bytes(), &[key], b"\r"]);
        terminal.kernel().run_until_idle();
        let wanted = [line.as_bytes(), &[key], b"\n"].concat();
        assert!(terminal.kernel().read == wanted, "after key {key}");
    }
}
