use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paneflow_terminal_ghostty as ghostty;
use portable_pty::{CommandBuilder, PtySize};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, COORD, ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleScreenBufferInfo,
    GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleCursorPosition, SetConsoleMode,
};

use crate::runtime::{SessionRuntime, SpawnSpec};

const PROGRAM: &str = "PANEFLOW_TEST_PROGRAM";
const LIMIT: Duration = Duration::from_secs(60);
const IMAGE_ROWS: usize = 10;

fn arguments(test: &str) -> Vec<String> {
    [
        &format!("pty::windows::program_tests::{test}"),
        "--exact",
        "--nocapture",
        "--quiet",
        "--color",
        "never",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn role() -> Option<String> {
    std::env::var(PROGRAM).ok()
}

fn show(text: &str) {
    let mut output = std::io::stdout();
    output.write_all(text.as_bytes()).unwrap();
    output.flush().unwrap();
}

fn read_keys_until(input: HANDLE, last: char) -> String {
    let mut typed = Vec::new();
    while !typed.contains(&(last as u16)) {
        let mut records = [unsafe { std::mem::zeroed::<INPUT_RECORD>() }; 64];
        let mut count = 0;
        assert_ne!(
            unsafe { ReadConsoleInputW(input, records.as_mut_ptr(), 64, &raw mut count) },
            0
        );
        for record in &records[..count as usize] {
            if u32::from(record.EventType) == KEY_EVENT {
                let key = unsafe { record.Event.KeyEvent };
                let unit = unsafe { key.uChar.UnicodeChar };
                if key.bKeyDown != 0 && unit != 0 {
                    typed.push(unit);
                }
            }
        }
    }
    String::from_utf16(&typed).unwrap()
}

fn screen_of(test: &str, role: &str) -> Vec<String> {
    let mut spec: SpawnSpec = crate::runtime::tests::echo_shell_spec(80, 24);
    spec.shell = std::env::current_exe().unwrap().display().to_string();
    spec.args = arguments(test);
    spec.env.insert(PROGRAM.into(), role.into());
    screen_shown_by(spec)
}

fn screen_shown_by(spec: SpawnSpec) -> Vec<String> {
    let runtime = SessionRuntime::spawn(
        spec,
        paneflow_config::schema::SessionGeneration::FIRST,
        Arc::new(|_| {}),
    )
    .unwrap();
    let deadline = Instant::now() + LIMIT;
    let text = loop {
        let text = runtime.text().unwrap_or_else(|error| {
            panic!("the program ended before its screen was read: {error:?}")
        });
        if text.contains("[end]") {
            break text;
        }
        assert!(Instant::now() < deadline, "{text:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = runtime.stop();
    text.lines().map(str::to_owned).collect()
}

#[test]
fn text_placed_after_an_image_lands_below_it() {
    if role().is_some() {
        let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        show(&format!(
            "\x1b[2J\x1b[H[above]\r\n\x1b_Ga=T,q=2,f=24,s=1,v=1,r={IMAGE_ROWS},c=20;AAAA\x1b\\\r\n"
        ));
        let mut screen = unsafe { std::mem::zeroed::<CONSOLE_SCREEN_BUFFER_INFO>() };
        assert_ne!(
            unsafe { GetConsoleScreenBufferInfo(output, &raw mut screen) },
            0
        );
        let place = COORD {
            X: 3,
            Y: screen.dwCursorPosition.Y,
        };
        assert_ne!(unsafe { SetConsoleCursorPosition(output, place) }, 0);
        show("[below]\r\n[end]\r\n");
        std::thread::sleep(LIMIT);
        return;
    }
    let screen = screen_of("text_placed_after_an_image_lands_below_it", "image");
    let row = |text: &str| screen.iter().position(|line| line.contains(text));
    let above = row("[above]").unwrap();
    assert_eq!(row("[below]"), Some(above + 1 + IMAGE_ROWS), "{screen:?}");
}

#[test]
fn a_folder_on_the_path_named_like_a_program_never_hides_the_program() {
    let folders = tempfile::tempdir().unwrap();
    for named_like_it in ["bare/cmd", "whole/cmd.exe"] {
        std::fs::create_dir_all(folders.path().join(named_like_it)).unwrap();
    }
    let path = std::env::var_os("PATH").unwrap();
    let first = ["bare", "whole"].map(|folder| folders.path().join(folder));
    let path = std::env::join_paths(first.into_iter().chain(std::env::split_paths(&path)));
    let mut spec = crate::runtime::tests::echo_shell_spec(80, 24);
    spec.shell = "cmd".into();
    spec.args = ["/d", "/k", "echo started[end]"].map(str::to_owned).into();
    let path = path.unwrap().into_string().unwrap();
    spec.env.insert("PATH".into(), path);

    assert_eq!(screen_shown_by(spec)[0], "started[end]");
}

#[test]
fn a_program_that_asks_whether_images_are_accepted_reads_the_answer() {
    const ANSWER: &str = "\x1b_Gi=31;OK\x1b\\";
    if let Some(mode) = role() {
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let mode = if mode == "sequences" {
            ENABLE_VIRTUAL_TERMINAL_INPUT
        } else {
            0
        };
        assert_ne!(unsafe { SetConsoleMode(input, mode) }, 0);
        show("\x1b[2J\x1b[H\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        let answers = read_keys_until(input, 'c');
        let accepted = answers.starts_with(ANSWER);
        show(&format!(
            "{}\r\naccepted={accepted}\r\n[end]\r\n",
            answers.escape_debug()
        ));
        std::thread::sleep(LIMIT);
        return;
    }
    for mode in ["sequences", "keys"] {
        let screen = screen_of(
            "a_program_that_asks_whether_images_are_accepted_reads_the_answer",
            mode,
        );
        assert!(
            screen.iter().any(|line| line == "accepted=true"),
            "{mode}: {screen:?}"
        );
    }
}

#[test]
fn a_slow_answer_to_the_console_host_is_not_typed_into_the_program() {
    if role().is_some() {
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        assert_ne!(
            unsafe { SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT) },
            0
        );
        show("[ready]");
        let typed = read_keys_until(input, '~');
        show(&format!("typed={}[end]", typed.escape_debug()));
        return;
    }
    let size = PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 640,
        pixel_height: 384,
    };
    let pair = crate::pty::open(size).unwrap();
    let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
    command.args(arguments(
        "a_slow_answer_to_the_console_host_is_not_typed_into_the_program",
    ));
    command.env(PROGRAM, "typing");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let (output, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = reader.read(&mut buffer) {
            if output.send(buffer[..length].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut terminal = ghostty::DisplayTerminal::new(
        ghostty::WindowSize::new(80, 24, 8, 16).unwrap(),
        100,
        ghostty::TerminalAppearance::default(),
    )
    .unwrap();
    let mut shown = Vec::new();
    let deadline = Instant::now() + LIMIT;
    let mut answers = Vec::new();
    let mut is_ready = false;
    let contains = |shown: &[u8], text: &[u8]| shown.windows(text.len()).any(|part| part == text);
    while !contains(&shown, b"[end]") {
        let wait = deadline.saturating_duration_since(Instant::now());
        let bytes = received
            .recv_timeout(wait)
            .unwrap_or_else(|error| panic!("{error}: {}", shown.escape_ascii()));
        terminal.feed(&bytes).unwrap();
        shown.extend_from_slice(&bytes);
        for event in terminal.drain_events() {
            if let ghostty::BackendEvent::WritePty(answer) = event {
                answers.extend_from_slice(&answer);
            }
        }
        if !is_ready && contains(&shown, b"[ready]") {
            is_ready = true;
            answers.extend_from_slice(b"x~");
        }
        if is_ready {
            writer.write_all(&std::mem::take(&mut answers)).unwrap();
        }
    }
    let _ = child.kill();
    let shown = String::from_utf8_lossy(&shown);
    assert!(shown.contains("typed=x~[end]"), "{shown:?}");
}
