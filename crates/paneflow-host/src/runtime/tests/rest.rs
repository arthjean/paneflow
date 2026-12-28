use super::*;
use crate::sealed_file::SleepRoom;
use crate::sealed_file::tests::files_in;

const PATIENCE: Duration = Duration::from_secs(60);
const WITNESS: &[u8] = b"WITNESS";

pub(super) struct Sleeper {
    session: Session,
    _messages: Receiver<Message>,
    pub(super) replies: SentInput,
    unread: Arc<Shared>,
    _program_input: Option<Sender<PtyInput>>,
}

impl std::ops::Deref for Sleeper {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.session
    }
}

impl std::ops::DerefMut for Sleeper {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.session
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        self.session.begin_stop(None, Instant::now() + STOP_BUDGET);
        self.unread.inbox.close();
    }
}

pub(super) fn room() -> (tempfile::TempDir, Arc<SleepRoom>) {
    let home = tempfile::tempdir().unwrap();
    let room = SleepRoom::reserve(home.path()).unwrap();
    (home, room)
}

pub(super) fn sleeper(room: &Arc<SleepRoom>) -> Sleeper {
    sleeper_as(room, |_| {})
}

fn sleeper_as(room: &Arc<SleepRoom>, change: impl FnOnce(&mut SpawnSpec)) -> Sleeper {
    let mut spec = echo_shell_spec(100, 30);
    spec.scrollback_lines = 10_000;
    spec.program_resume = Some(crate::program_resume::PaneToken::generate().expect("token"));
    change(&mut spec);
    let (tx, messages) = sync_channel(64);
    let unread = Shared::new(MAX_OUTPUT_TAIL_BYTES);
    let mut session = start(
        spec,
        SessionGeneration::FIRST,
        tx,
        Weak::new(),
        &unread,
        Arc::new(|_| {}),
    )
    .expect("session starts");
    session.shared = Shared::new(MAX_OUTPUT_TAIL_BYTES);
    session.rest.use_room(Arc::clone(room), PATIENCE);
    let (writer, replies) = channel();
    let program_input = session.writer.replace(writer);
    Sleeper {
        session,
        _messages: messages,
        replies: SentInput(replies),
        unread,
        _program_input: program_input,
    }
}

fn until(session: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(session) {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
        session.advance();
    }
}

pub(super) fn try_to_sleep(session: &mut Session) -> bool {
    session.rest.wait_for_the_room();
    session.rest.sleep_now();
    session.advance();
    until(session, "the try ends", |session| !session.rest.is_trying());
    session.rest.is_asleep()
}

fn put_to_sleep(session: &mut Session) {
    assert!(try_to_sleep(session), "the terminal falls asleep");
    assert!(session.terminal.is_none());
    assert!(session.shared.asleep.load(Ordering::Acquire));
}

fn until_empty(room: &SleepRoom) {
    let deadline = Instant::now() + PATIENCE;
    while !files_in(room.path()).is_empty() {
        assert!(Instant::now() < deadline, "the files are deleted");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn answer<T>(
    session: &mut Session,
    command: impl FnOnce(SyncSender<Result<T, RuntimeError>>) -> Command,
) -> T {
    let (reply, answered) = sync_channel(1);
    session.handle(command(reply));
    answered.try_recv().expect("an answer").expect("no error")
}

fn memory(session: &mut Session) -> SessionMemory {
    answer(session, Command::MemoryUsage)
}

fn full_text(session: &mut Session) -> String {
    answer(session, Command::Text)
}

fn assert_same(slept: &mut Session, awake: &mut Session, what: &str) {
    let copy = |session: &mut Session| answer(session, Command::Checkpoint);
    let (slept_copy, awake_copy) = (copy(slept), copy(awake));
    assert_eq!(slept_copy.offset, awake_copy.offset, "{what}");
    assert_eq!(
        (slept_copy.cols, slept_copy.rows),
        (awake_copy.cols, awake_copy.rows),
        "{what}"
    );
    let mut windows = [&slept_copy, &awake_copy].map(window_on);
    let shown = windows
        .each_mut()
        .map(|window| window.snapshot().expect("a screen"));
    assert_eq!(shown[0].cells, shown[1].cells, "{what}");
    assert_eq!(shown[0].cursor, shown[1].cursor, "{what}");
    assert_eq!(shown[0].history_size, shown[1].history_size, "{what}");
    assert_eq!(
        shown_images(&windows[0]),
        shown_images(&windows[1]),
        "{what}"
    );
    assert_eq!(
        answer(slept, Command::Modes),
        answer(awake, Command::Modes),
        "{what}"
    );
    assert_eq!(full_text(slept), full_text(awake), "{what}");
    let from = awake_copy
        .offset
        .saturating_sub(MAX_OUTPUT_TAIL_BYTES as u64);
    assert!(streamed(slept, from) == streamed(awake, from), "{what}");
}

fn history() -> Vec<u8> {
    let mut bytes = Vec::new();
    for line in 0..10_020 {
        let text = if line % 10 == 0 {
            format!(
                "line {line:05} \x1b]8;;https://example.invalid/{}\x07WITNESS\x1b]8;;\x07\r\n",
                line % 900
            )
        } else {
            let mixed = (line as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            format!("line {line:05} WITNESS {mixed:016x}\r\n")
        };
        bytes.extend_from_slice(text.as_bytes());
    }
    bytes.extend_from_slice(b"\x1b]2;the title\x07\x1b[?1049h\x1b[?2004h\x1b[?1h\x1b[?2026h\x1b[?2048h\x1b]7501;state=working:id=job\x1b\\\x1b[38;2;10;2");
    bytes
}

fn up_key() -> Box<ghostty::KeyInput> {
    Box::new(ghostty::KeyInput {
        key: ghostty::Key::Up,
        action: ghostty::KeyAction::Press,
        modifiers: ghostty::Modifiers::empty(),
        consumed_modifiers: ghostty::Modifiers::empty(),
        text: String::new(),
        unshifted_codepoint: None,
        composing: false,
    })
}

fn theme(shade: u8) -> SessionAppearance {
    SessionAppearance {
        foreground: [shade, 1, 2],
        background: [3, shade, 4],
        cursor: [5, 6, shade],
        palette: ghostty::default_palette()
            .iter()
            .map(|color| [color.r, color.g, shade])
            .collect(),
        dark: shade < 100,
    }
}

type Change = (&'static str, fn(&mut Session));

const CHANGES: [Change; 10] = [
    ("output", |session| {
        session.feed(b"0;30mCOLORED\x1b[0m\x1b[6n")
    }),
    ("typed text", |session| {
        let typed = answer(session, |reply| {
            Command::Input(b"ls".to_vec(), InputOrigin::Typed, Aim::default(), reply)
        });
        assert_eq!(typed, 2);
    }),
    ("a key", |session| {
        let key = answer(session, |reply| Command::EncodeKey(up_key(), None, reply));
        assert_eq!(key, b"\x1bOA");
    }),
    ("text in parts", |session| {
        let parts = vec![crate::input_parts::Part::Text("ls".into())];
        let sent = answer(session, |reply| {
            Command::InputParts(parts, Aim::default(), reply)
        });
        assert_eq!(sent, 2);
    }),
    ("a size", |session| {
        answer(session, |reply| Command::Resize {
            cols: 90,
            rows: 25,
            cell: None,
            owner: None,
            reply,
        });
    }),
    ("a theme", |session| {
        answer(session, |reply| Command::Appearance(theme(200), reply));
    }),
    ("a clear", |session| answer(session, Command::ClearHistory)),
    ("a reset", |session| answer(session, Command::Reset)),
    ("a read", |session| {
        assert!(full_text(session).contains("shown"));
    }),
    ("a new window", |session| {
        answer(session, Command::Checkpoint);
    }),
];

const SHOWN: &[u8] =
    b"\x1b[?1hbefore\r\nshown \x1b[1mWITNESS\x1b[0m\r\n\x1b]11;#102030\x07\x1b[38;2;10;2";

#[test]
fn a_sleeping_terminal_keeps_only_its_files_and_its_program() {
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut awake = sleeper(&room);
    for session in [&mut slept, &mut awake] {
        session.feed(&history());
    }
    let identity = ProcessIdentity::capture(slept.child_pid);
    let modes = answer(&mut slept, Command::Modes);
    let scan = slept.viewport_scan().expect("a scan");
    assert!(memory(&mut slept).resident_bytes > 0);
    put_to_sleep(&mut slept);

    let kept = memory(&mut slept);
    assert!(kept.asleep && kept.asleep_file_bytes > 0);
    assert_eq!(
        (kept.resident_bytes, kept.virtual_bytes, kept.image_bytes),
        (0, 0, 0)
    );
    let stream = slept.shared.stream.status();
    assert_eq!((stream.allocated_bytes, stream.retained_bytes), (0, 0));
    let files = files_in(room.path());
    assert_eq!(files.len(), 2, "the terminal and its recent output");
    for file in files {
        let bytes = std::fs::read(file).unwrap();
        assert!(!bytes.windows(WITNESS.len()).any(|part| part == WITNESS));
    }

    assert_eq!(slept.viewport_scan().expect("a scan"), scan);
    assert_eq!(answer(&mut slept, Command::Viewport), scan);
    assert_eq!(answer(&mut slept, Command::Modes), modes);
    assert!(answer(&mut slept, Command::BracketedPaste));
    assert!(slept.rest.is_asleep(), "none of these wakes it");
    assert!(identity.is_provably_live());

    assert_same(&mut slept, &mut awake, "after the wake");
    assert!(!slept.shared.asleep.load(Ordering::Acquire));
    for session in [&mut slept, &mut awake] {
        session.feed(b"m\x1b[?1049l");
    }
    assert_same(&mut slept, &mut awake, "back on the main screen");
    assert!(full_text(&mut slept).contains("line 05000"));
    assert!(identity.is_provably_live());
}

#[test]
fn every_change_wakes_the_terminal_as_it_was() {
    let (_home, room) = room();
    for (name, change) in CHANGES {
        let mut slept = sleeper(&room);
        let mut awake = sleeper(&room);
        for session in [&mut slept, &mut awake] {
            session.feed(SHOWN);
        }
        put_to_sleep(&mut slept);
        change(&mut slept);
        change(&mut awake);
        assert!(!slept.rest.is_asleep(), "{name}");
        for session in [&mut slept, &mut awake] {
            session.feed(b"0;30m after \x1b[6n\x1b[?2026$p\x1b]11;?\x07");
        }
        assert_same(&mut slept, &mut awake, name);
        assert_eq!(
            slept.replies.try_iter().collect::<Vec<_>>(),
            awake.replies.try_iter().collect::<Vec<_>>(),
            "{name}"
        );
    }
}

struct Gate {
    reached: Receiver<()>,
    open: SyncSender<()>,
}

fn block_writing(room: &SleepRoom) -> Gate {
    let (arrived, reached) = sync_channel(1);
    let (open, opened) = sync_channel::<()>(1);
    let mut blocks = true;
    *room.on_write.lock().unwrap() = Some(Box::new(move |_| {
        if std::mem::take(&mut blocks) {
            arrived.send(()).expect("a listener");
            let _ = opened.recv_timeout(PATIENCE);
        }
        Ok(())
    }));
    Gate { reached, open }
}

#[test]
fn every_change_during_a_blocked_write_is_served_and_leaves_no_file() {
    let (_home, room) = room();
    for (name, change) in CHANGES {
        let mut slept = sleeper(&room);
        let mut awake = sleeper(&room);
        for session in [&mut slept, &mut awake] {
            session.feed(SHOWN);
        }
        let gate = block_writing(&room);
        slept.rest.sleep_now();
        slept.advance();
        gate.reached.recv_timeout(PATIENCE).expect("a write starts");
        assert!(slept.rest.is_trying(), "{name}");
        change(&mut slept);
        change(&mut awake);
        assert!(!slept.rest.is_trying(), "{name} gives the sleep up");
        assert_same(&mut slept, &mut awake, name);
        gate.open.send(()).expect("the writer waits");
        until_empty(&room);
        slept.advance();
        assert!(slept.terminal.is_some(), "{name}");
        for session in [&mut slept, &mut awake] {
            session.feed(b"0;30m after \x1b[6n");
        }
        assert_same(&mut slept, &mut awake, name);
        assert_eq!(
            slept.replies.try_iter().collect::<Vec<_>>(),
            awake.replies.try_iter().collect::<Vec<_>>(),
            "{name}"
        );
        put_to_sleep(&mut slept);
        assert_same(&mut slept, &mut awake, name);
        drop((slept, awake));
        until_empty(&room);
    }
}

#[test]
fn a_stop_during_a_blocked_write_or_a_sleep_leaves_no_file() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    session.feed(SHOWN);
    let gate = block_writing(&room);
    session.rest.sleep_now();
    session.advance();
    gate.reached.recv_timeout(PATIENCE).expect("a write starts");
    session.begin_stop(None, Instant::now() + STOP_BUDGET);
    assert!(!session.rest.is_trying());
    gate.open.send(()).expect("the writer waits");
    until_empty(&room);
    drop(session);

    let mut session = sleeper(&room);
    session.feed(SHOWN);
    put_to_sleep(&mut session);
    session.begin_stop(None, Instant::now() + STOP_BUDGET);
    session.retire_terminal();
    session.shared.stream.release();
    until_empty(&room);
}

#[test]
fn output_that_waits_during_a_write_is_neither_lost_nor_repeated() {
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut awake = sleeper(&room);
    let mut output = Vec::new();
    for line in 0..60 {
        output.extend_from_slice(
            format!("\x1b[38;5;{line}mrow {line}\x1b[0m é🦀 \x1b[6n\x1b[?2026$p\r\n").as_bytes(),
        );
    }
    let (tx, _told) = sync_channel(output.len());
    for (round, chunk) in output.chunks(37).enumerate() {
        if round % 2 == 0 {
            let gate = block_writing(&room);
            slept.rest.sleep_now();
            slept.advance();
            gate.reached.recv_timeout(PATIENCE).expect("a write starts");
            assert!(slept.shared.inbox.push(chunk.to_vec(), &tx));
            gate.open.send(()).expect("the writer waits");
            until(&mut slept, "the try ends", |session| {
                !session.rest.is_trying()
            });
            assert!(!slept.rest.is_asleep(), "waiting output keeps it awake");
        } else {
            put_to_sleep(&mut slept);
            assert!(slept.shared.inbox.push(chunk.to_vec(), &tx));
        }
        while slept.drain_inbox() {}
        assert!(!slept.rest.is_asleep());
        awake.feed(chunk);
        let replies = slept.replies.try_iter().flatten().collect::<Vec<_>>();
        assert_eq!(
            replies,
            awake.replies.try_iter().flatten().collect::<Vec<_>>(),
            "the program gets each answer once"
        );
    }
    assert_eq!(streamed(&slept, 0), output, "windows get each byte once");
    assert_same(&mut slept, &mut awake, "at the end");
}

#[test]
fn a_full_disk_keeps_the_terminal_and_sleep_works_later() {
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut awake = sleeper(&room);
    for session in [&mut slept, &mut awake] {
        session.feed(&history());
    }
    for refused_after in [0, 20_000] {
        *room.on_write.lock().unwrap() = Some(Box::new(move |written| {
            if written >= refused_after {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            Ok(())
        }));
        assert!(!try_to_sleep(&mut slept));
        assert!(slept.terminal.is_some());
        assert!(slept.rest.will_try_again());
        until_empty(&room);
        assert_same(&mut slept, &mut awake, "a full disk");
    }
    *room.on_write.lock().unwrap() = None;
    put_to_sleep(&mut slept);
    assert_same(&mut slept, &mut awake, "once there is room");
}

#[test]
fn a_file_that_does_not_read_back_keeps_the_terminal() {
    let (_home, room) = room();
    let mut slept = sleeper(&room);
    let mut awake = sleeper(&room);
    for session in [&mut slept, &mut awake] {
        session.feed(SHOWN);
    }
    for damaged in 1..=2 {
        let mut written = 0;
        *room.on_written.lock().unwrap() = Some(Box::new(move |file| {
            written += 1;
            if written == damaged {
                file.damage();
            }
        }));
        assert!(!try_to_sleep(&mut slept), "file {damaged}");
        assert!(slept.rest.will_try_again());
        until_empty(&room);
        assert_same(&mut slept, &mut awake, "a damaged file");
    }
    *room.on_written.lock().unwrap() = None;
    put_to_sleep(&mut slept);
    assert_same(&mut slept, &mut awake, "once it reads back");
}

#[test]
fn a_terminal_that_finds_the_place_taken_sleeps_once_it_is_free() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    session.feed(SHOWN);
    session.rest.wait_for_the_room();
    let turn = room.take_turn().expect("the place");
    session.rest.sleep_now();
    session.advance();
    assert!(!session.rest.is_trying() && !session.rest.is_asleep());
    drop(turn);
    until(&mut session, "it sleeps by itself", |session| {
        session.rest.is_asleep()
    });
}

#[test]
fn an_unverified_program_keeps_its_terminal_awake() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    session.feed(SHOWN);
    let unverified = Some("its owner is unknown".to_owned());
    session.shared.set_unverified(unverified.clone());
    assert!(!try_to_sleep(&mut session));
    assert!(session.rest.will_try_again());
    session.shared.set_unverified(None);

    let gate = block_writing(&room);
    session.rest.sleep_now();
    session.advance();
    gate.reached.recv_timeout(PATIENCE).expect("a write starts");
    session.shared.set_unverified(unverified);
    gate.open.send(()).expect("the writer waits");
    until(&mut session, "the try ends", |session| {
        !session.rest.is_trying()
    });
    assert!(!session.rest.is_asleep(), "found out during the write");
    until_empty(&room);
    session.shared.set_unverified(None);
    put_to_sleep(&mut session);
}

#[test]
fn a_program_that_changes_the_width_by_itself_sleeps_and_keeps_its_history() {
    let (_home, room) = room();
    for width in ["\x1b[?40h\x1b[?3h", "\x1b[?40h\x1b[?3h\x1b[?3l"] {
        let mut slept = sleeper(&room);
        let mut awake = sleeper(&room);
        let mut program = Vec::new();
        for line in 0..200 {
            program.extend_from_slice(format!("line {line}\r\n").as_bytes());
            if line == 100 {
                program.extend_from_slice(width.as_bytes());
            }
        }
        for session in [&mut slept, &mut awake] {
            session.feed(&program);
        }
        put_to_sleep(&mut slept);
        assert_same(&mut slept, &mut awake, width);
        assert!(full_text(&mut slept).contains("line 199"));
    }
}

#[test]
fn a_terminal_that_keeps_waking_sleeps_less_and_less_often() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    session.feed(SHOWN);
    assert_eq!(session.rest.wait_before_sleep(), PATIENCE);
    let mut spaced = PATIENCE;
    for _ in 0..3 {
        put_to_sleep(&mut session);
        session.feed(b"more");
        assert!(session.rest.wait_before_sleep() > spaced);
        spaced = session.rest.wait_before_sleep();
    }
    let gate = block_writing(&room);
    session.rest.sleep_now();
    session.advance();
    gate.reached.recv_timeout(PATIENCE).expect("a write starts");
    session.feed(b"more");
    gate.open.send(()).expect("the writer waits");
    assert!(session.rest.wait_before_sleep() > spaced, "a cut write");

    let short = Duration::from_millis(1);
    session.rest.use_room(Arc::clone(&room), short);
    put_to_sleep(&mut session);
    std::thread::sleep(short * 40);
    session.feed(b"more");
    assert_eq!(
        session.rest.wait_before_sleep(),
        short,
        "after a long sleep"
    );
}

#[test]
fn a_wake_that_fails_is_shown_and_the_program_goes_on() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    let identity = ProcessIdentity::capture(session.child_pid);
    session.feed(b"kept on screen\x1b]7501;state=working:id=job\x1b\\");
    let opened = session.capture().unwrap();
    let mut window = crate::data_stream::Replica::restore(
        &opened.snapshot,
        77,
        CellSize {
            width: 9,
            height: 18,
        },
        1000,
    )
    .unwrap();
    put_to_sleep(&mut session);
    session.rest.damage_its_file();
    session.feed(b"after");
    let text = full_text(&mut session);
    assert!(
        text.contains("could not be brought back") && text.contains("after"),
        "{text}"
    );
    assert_eq!(session.viewport_scan().unwrap().program_records.len(), 1);
    assert!(identity.is_provably_live());
    assert!(session.shared.unverified().is_none());
    let news = session
        .shared
        .stream
        .read_sealed(opened.offset, usize::MAX, 77)
        .unwrap()
        .data;
    window.feed(&news).unwrap();
    assert_eq!(
        window.terminal().snapshot().unwrap().cells,
        session.terminal.as_mut().unwrap().snapshot().unwrap().cells,
        "an open window shows the same"
    );
    put_to_sleep(&mut session);
    assert_eq!(full_text(&mut session), text, "it sleeps and wakes again");
}

#[test]
fn what_cannot_come_back_exactly_never_sleeps() {
    let (_home, room) = room();
    let kept_awake: [(&str, &[u8], &[u8]); 4] = [
        (
            "a clipboard write under way",
            b"\x1b]5522;type=write:id=a\x07",
            b"\x1b]5522;type=wdata\x07",
        ),
        (
            "an image cut in two",
            b"\x1b_Ga=T,f=24,s=1,v=1,i=3;AA",
            b"AA\x1b\\",
        ),
        (
            "a wrap pending inside margins",
            b"\x1b[?69h\x1b[3;9s\x1b[1;3Hregions",
            b"\x1b[H",
        ),
        (
            "a sequence too long to copy",
            &[b"\x1b]52;c;".as_slice(), &[b'A'; CONTINUATION_MAX_BYTES]].concat(),
            b"\x07",
        ),
    ];
    for (name, before, end) in kept_awake {
        let mut session = sleeper(&room);
        session.feed(before);
        assert!(!try_to_sleep(&mut session), "{name}");
        assert!(session.terminal.is_some(), "{name}");
        until_empty(&room);
        session.feed(end);
        assert!(session.rest.will_try_again(), "{name}");
        assert!(try_to_sleep(&mut session), "after {name}");
    }
    let mut session = sleeper_as(&room, |spec| spec.xt_checksum.report = true);
    assert!(!try_to_sleep(&mut session), "checksum reports");
}

#[test]
fn a_wide_terminal_with_a_full_history_sleeps_and_wakes_whole() {
    let (_home, room) = room();
    let full_with_pages_of_4_kib = 9_700;
    let full_with_pages_of_16_kib = 10_000;
    let limits = [full_with_pages_of_4_kib, full_with_pages_of_16_kib];
    for (cols, lines) in [120, 160, 200, 240]
        .into_iter()
        .flat_map(|cols| limits.map(|lines| (cols, lines)))
    {
        let wide = |spec: &mut SpawnSpec| {
            spec.cols = cols;
            spec.scrollback_lines = lines;
        };
        let (mut slept, mut awake) = (sleeper_as(&room, wide), sleeper_as(&room, wide));
        for session in [&mut slept, &mut awake] {
            session.feed(&history());
        }
        assert!(try_to_sleep(&mut slept), "{cols} columns, {lines} lines");
        for session in [&mut slept, &mut awake] {
            session.feed(b"0;30mCOLORED\x1b[0m\x1b[?2026l\x1b[?1049lback");
        }
        assert_same(&mut slept, &mut awake, &format!("{cols} columns"));
    }
}

fn lines_with_links(lines: usize, links: usize) -> Vec<u8> {
    (0..lines)
        .map(|line| {
            let links: String = (0..links)
                .map(|link| format!("\x1b]8;;http://a/{line}/{link}\x07ab\x1b]8;;\x07 "))
                .collect();
            format!("{links}\r\n")
        })
        .collect::<String>()
        .into_bytes()
}

#[test]
fn a_full_history_with_links_on_every_line_sleeps_and_wakes_whole() {
    let (_home, room) = room();
    for (cols, links) in [(120, 3), (160, 1), (200, 2), (300, 3), (100, 25)] {
        let wide = |spec: &mut SpawnSpec| spec.cols = cols;
        let (mut slept, mut awake) = (sleeper_as(&room, wide), sleeper_as(&room, wide));
        for session in [&mut slept, &mut awake] {
            session.feed(&lines_with_links(10_020, links));
        }
        let text = full_text(&mut slept);
        let what = format!("{cols} columns, {links} links");
        assert!(try_to_sleep(&mut slept), "{what}");
        assert!(full_text(&mut slept) == text, "{what}");
        assert_same(&mut slept, &mut awake, &what);
    }
}

#[test]
fn naps_between_lines_with_links_and_a_wider_window_lose_no_line() {
    let (_home, room) = room();
    let wide = |spec: &mut SpawnSpec| spec.cols = 160;
    let (mut slept, mut awake) = (sleeper_as(&room, wide), sleeper_as(&room, wide));
    for session in [&mut slept, &mut awake] {
        session.feed(&lines_with_links(12_000, 3));
    }
    let assert_no_line_lost = |slept: &mut Session, awake: &mut Session, what: &str| {
        let (kept, expected) = (
            full_text(slept).lines().count(),
            full_text(awake).lines().count(),
        );
        assert!(
            kept + 300 >= expected,
            "{what}: {kept} lines against {expected}"
        );
    };
    for nap in 0..30 {
        assert!(try_to_sleep(&mut slept), "nap {nap}");
        for session in [&mut slept, &mut awake] {
            session.feed(&lines_with_links(150, 3));
        }
        assert_no_line_lost(&mut slept, &mut awake, &format!("nap {nap}"));
    }
    assert!(try_to_sleep(&mut slept));
    for session in [&mut slept, &mut awake] {
        session.wake();
        let size = window_size(240, 30, session.cell).unwrap();
        session.terminal.as_mut().unwrap().resize(size).unwrap();
        session.cols = 240;
    }
    assert_no_line_lost(&mut slept, &mut awake, "a wider window");
}

#[test]
fn an_attempt_to_sleep_keeps_every_line_of_a_terminal_over_its_limit() {
    let (_home, room) = room();
    for cols in [120, 160, 200, 240] {
        let mut session = sleeper_as(&room, |spec| spec.cols = cols);
        session.feed(&lines_with_links(10_020, 1));
        for _ in 0..12 {
            session.feed(&lines_with_links(20, 40));
            let text = full_text(&mut session);
            assert!(try_to_sleep(&mut session), "{cols} columns");
            assert!(full_text(&mut session) == text, "{cols} columns");
        }
    }
}

#[test]
fn images_sleep_and_wake_with_their_terminal() {
    let (_home, room) = room();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("shown.png");
    std::fs::write(&path, crate::image_file::tests::png()).unwrap();
    let mut noise = vec![0; 1200 * 1000 * 3];
    getrandom::fill(&mut noise).unwrap();
    let in_parts = |id: usize| {
        let encoded = base64_of(&noise);
        let mut command = Vec::new();
        let parts: Vec<_> = encoded.as_bytes().chunks(4096).collect();
        for (index, part) in parts.iter().enumerate() {
            let more = u8::from(index + 1 < parts.len());
            let control = if index == 0 {
                format!("a=T,f=24,s=1200,v=1000,c=4,r=2,i={id},m={more}")
            } else {
                format!("m={more}")
            };
            command.extend_from_slice(format!("\x1b_G{control};").as_bytes());
            command.extend_from_slice(part);
            command.extend_from_slice(b"\x1b\\");
        }
        command
    };
    let large = in_parts(1);
    let past_the_limit = (1..=11).flat_map(in_parts).collect::<Vec<_>>();
    let sent = [
        ("a large image", large, 1),
        ("a storage limit reached", past_the_limit, 1),
        (
            "an image sent by file",
            named_image("a=T,f=100,t=f,i=7", &path),
            1,
        ),
    ];
    for (name, command, at_least) in sent {
        let mut slept = sleeper(&room);
        let mut awake = sleeper(&room);
        for session in [&mut slept, &mut awake] {
            session.image_sources =
                Arc::new(ImageSources::everywhere(vec![folder.path().to_path_buf()]));
            session.feed(&command);
            session.replies.try_iter().for_each(drop);
        }
        let shown = shown_images(awake.terminal.as_ref().unwrap());
        assert!(shown.len() >= at_least, "{name}");
        put_to_sleep(&mut slept);
        assert_eq!(memory(&mut slept).image_bytes, 0, "{name}");
        let usage = memory(&mut awake).image_bytes;
        assert_same(&mut slept, &mut awake, name);
        assert_eq!(memory(&mut slept).image_bytes, usage, "{name}");
        for session in [&mut slept, &mut awake] {
            session.feed(&named_image("a=T,f=100,t=f,i=90", &path));
            session.feed(&image_command("a=T,f=24,s=16,v=32,i=91", &red_pixels()));
            session.feed(b"\x1b_Ga=p,i=7\x1b\\\x1b_Ga=d,d=I,i=1\x1b\\");
        }
        assert_same(&mut slept, &mut awake, name);
        assert_eq!(
            shown_images(slept.terminal.as_ref().unwrap()),
            shown_images(awake.terminal.as_ref().unwrap()),
            "{name}"
        );
        assert_eq!(
            slept.replies.try_iter().collect::<Vec<_>>(),
            awake.replies.try_iter().collect::<Vec<_>>(),
            "{name}"
        );
    }
}

#[test]
fn a_session_does_not_wait_for_its_output_to_be_read_back() {
    let (_home, room) = room();
    let mut session = sleeper(&room);
    session.feed(SHOWN);
    put_to_sleep(&mut session);
    let sealed = session.shared.stream.sealed_output();
    let held = sealed.hold();
    let stream = Arc::clone(&session.shared.stream);
    let reader = std::thread::spawn(move || stream.read(0, usize::MAX).unwrap().data);
    session.feed(b"0;30m after");
    assert!(full_text(&mut session).contains("after"));
    session.advance();
    assert!(!reader.is_finished());
    drop(held);
    let expected = [SHOWN, b"0;30m after"].concat();
    assert_eq!(reader.join().unwrap(), expected);
}

#[test]
fn output_reopened_by_a_late_window_is_closed_without_waking_the_terminal() {
    let (_home, _room, runtime) = live(|_| {});
    runtime
        .input(b"echo shown before the sleep\r".to_vec())
        .expect("input");
    assert!(wait_until(PATIENCE, || {
        runtime
            .text()
            .is_ok_and(|text| text.matches("before the sleep").count() >= 2)
    }));
    assert!(wait_until(PATIENCE, || runtime.is_asleep()));
    let stream = runtime.stream();
    for _ in 0..2 {
        assert_eq!(stream.read(0, 5).unwrap().data.len(), 5);
        assert!(wait_until(PATIENCE, || {
            stream.status().allocated_bytes == 0
        }));
        assert!(runtime.is_asleep());
    }
    runtime.stop().expect("stopped");
}

fn live(
    change: impl FnOnce(&mut SpawnSpec),
) -> (tempfile::TempDir, Arc<SleepRoom>, SessionRuntime) {
    let (home, room) = room();
    let mut spec = echo_shell_spec(80, 24);
    spec.sleep_room = Some(Arc::clone(&room));
    spec.timings.sleep_after = Duration::from_millis(300);
    change(&mut spec);
    let runtime =
        SessionRuntime::spawn(spec, SessionGeneration::FIRST, Arc::new(|_| {})).expect("a session");
    (home, room, runtime)
}

#[test]
fn an_idle_shell_sleeps_by_itself_and_works_after_a_new_size() {
    let (_home, room, runtime) = live(|_| {});
    let process = runtime.process();
    for (round, cols) in [90, 70, 110].into_iter().enumerate() {
        assert!(wait_until(PATIENCE, || runtime.is_asleep()));
        runtime.resize(cols, 25, None).expect("a new size");
        runtime
            .input(format!("echo woke-{round}\r").into_bytes())
            .expect("input");
        assert!(wait_until(PATIENCE, || {
            runtime
                .text()
                .is_ok_and(|text| text.matches(&format!("woke-{round}")).count() >= 2)
        }));
        let window = runtime.checkpoint().expect("a new window");
        assert_eq!((window.cols, window.rows), (cols, 25));
    }
    assert_eq!(runtime.process(), process);
    assert!(wait_until(PATIENCE, || runtime.is_asleep()));
    runtime.stop().expect("stopped");
    until_empty(&room);
}

#[test]
fn a_program_that_ends_during_the_sleep_leaves_its_last_text() {
    let (_home, room) = room();
    let mut spec = echo_shell_spec(80, 24);
    spec.sleep_room = Some(Arc::clone(&room));
    spec.timings.sleep_after = Duration::from_millis(300);
    let (told, completed) = std::sync::mpsc::channel();
    let told = std::sync::Mutex::new(told);
    let runtime = SessionRuntime::spawn(
        spec,
        SessionGeneration::FIRST,
        Arc::new(move |notice| {
            if let RuntimeNotice::Completed(record) = notice {
                let _ = told.lock().unwrap().send(record);
            }
        }),
    )
    .expect("a session");
    runtime
        .input(b"echo the last words\r".to_vec())
        .expect("input");
    assert!(wait_until(PATIENCE, || runtime
        .text()
        .is_ok_and(|text| text.matches("the last words").count() >= 2)));
    assert!(wait_until(PATIENCE, || runtime.is_asleep()));
    runtime.stop().expect("stopped");
    let record = completed.recv_timeout(PATIENCE).expect("the end");
    assert!(record.text.contains("the last words"));
    assert!(!runtime.is_asleep());
    drop(runtime);
    until_empty(&room);
}

#[test]
fn a_quiet_history_is_compressed() {
    let (home, _room, runtime) = live(|spec| {
        spec.timings.sleep_after = Duration::ZERO;
        spec.scrollback_lines = 10_000;
    });
    let written_at_once = home.path().join("history.txt");
    let history: String = (1..=3000)
        .map(|line| format!("a line of history {line}\r\n"))
        .collect();
    std::fs::write(&written_at_once, history).unwrap();
    let print = if cfg!(windows) { "type" } else { "cat" };
    let command = format!("{print} \"{}\"\r", written_at_once.display());
    runtime.input(command.into_bytes()).expect("input");
    let compressed = || {
        runtime
            .request_memory_usage(Instant::now() + PATIENCE)
            .and_then(PendingReply::wait)
            .is_ok_and(|memory| !memory.compression_supported || memory.compressed_bytes > 0)
    };
    assert!(wait_until(PATIENCE, || runtime
        .text()
        .is_ok_and(|text| text.contains("a line of history 3000"))));
    assert!(wait_until(PATIENCE, compressed));
    assert!(!runtime.is_asleep(), "zero turns sleeping off");
    runtime.stop().expect("stopped");
}

#[test]
fn a_block_drawn_by_the_server_sleeps_and_wakes_the_same_way() {
    use crate::drawn::{ScreenEvent, Waited};
    let (_home, room, runtime) = live(|spec| {
        spec.drawn = Some(DrawnProgram::new("sample", |screen| {
            screen.write(b"drawn once\r\n").map_err(|e| e.to_string())?;
            loop {
                match screen.wait(None) {
                    Waited::Event(ScreenEvent::Input(bytes)) => screen
                        .write(&[b"got ", bytes.as_slice()].concat())
                        .map_err(|e| e.to_string())?,
                    Waited::Closed => return Ok(()),
                    _ => {}
                }
            }
        }));
    });
    assert!(wait_until(PATIENCE, || runtime.is_asleep()));
    let memory = runtime
        .request_memory_usage(Instant::now() + PATIENCE)
        .and_then(PendingReply::wait)
        .expect("memory");
    assert!(memory.asleep && memory.resident_bytes == 0);
    runtime.input(b"a key".to_vec()).expect("input");
    assert!(wait_until(PATIENCE, || runtime.text().is_ok_and(
        |text| text.contains("drawn once") && text.contains("got a key")
    )));
    assert!(wait_until(PATIENCE, || runtime.is_asleep()));
    runtime.stop().expect("stopped");
    until_empty(&room);
}
