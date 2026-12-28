use super::*;
use crate::{BackendEvent, TerminalAppearance};

const SCROLLBACK: usize = 10_000;
const CELL: (u32, u32) = (9, 18);
const HAS_PAGES_OF_16_KIB: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
const LIMITS: EngineLimits = EngineLimits {
    continuation_max_bytes: 64 * 1024,
    images: ImageLimits::SHARED,
};

fn configure(terminal: &mut DisplayTerminal) -> Result<()> {
    terminal.set_continuation_max_bytes(LIMITS.continuation_max_bytes)?;
    terminal.set_terminfo_name("xterm-256color")?;
    terminal.set_glyph_protocol(false)?;
    terminal.enable_program_status()?;
    terminal.capture_unknown_sequences(true)?;
    terminal.set_resize_pull_scrollback(false)
}

fn fresh() -> DisplayTerminal {
    let size = WindowSize::new(100, 30, CELL.0, CELL.1).unwrap();
    let mut terminal =
        DisplayTerminal::new(size, SCROLLBACK, TerminalAppearance::default()).unwrap();
    configure(&mut terminal).unwrap();
    terminal.set_image_limits(LIMITS.images).unwrap();
    terminal.keep_recent_requests();
    terminal.program_status_mut().track_changes();
    terminal
        .set_scrollback_max_bytes(Some(SCROLLBACK * 1024))
        .unwrap();
    terminal
}

fn settings(terminal: &DisplayTerminal) -> WakeSettings {
    terminal.wake_settings(LIMITS, SCROLLBACK * 1024)
}

fn nap(mut terminal: DisplayTerminal) -> DisplayTerminal {
    let state = faithful_copy(&mut terminal).unwrap();
    wake_from(terminal, state)
}

fn faithful_copy(
    terminal: &mut DisplayTerminal,
) -> std::result::Result<SleepingState, SleepRefusal> {
    let state = terminal.copy_to_sleep()?;
    state.checked(&settings(terminal), configure)
}

fn wake_from(terminal: DisplayTerminal, state: SleepingState) -> DisplayTerminal {
    let settings = settings(&terminal);
    let facts = terminal.into_kept_facts();
    let state = SleepingState::from_bytes(state.into_bytes()).unwrap();
    state
        .wake(facts, &settings, configure)
        .map_err(|failed| failed.1)
        .unwrap()
}

fn unlimited(terminal: &mut DisplayTerminal) -> Vec<u8> {
    let limit = terminal.scrollback_max_bytes().unwrap();
    terminal.set_scrollback_max_bytes(None).unwrap();
    let bytes = plain(terminal);
    terminal.set_scrollback_max_bytes(limit).unwrap();
    bytes
}

fn long_fixture() -> Vec<u8> {
    let mut bytes = Vec::new();
    for line in 0..10_029 {
        let text = if line % 10 == 0 {
            format!("\x1b[3{}mline {line:05}\x1b[0m \x1b]8;;https://example.invalid/{}\x07link\x1b]8;;\x07\r\n", line % 8, line % 400)
        } else {
            format!("line {line:05} plain text\r\n")
        };
        bytes.extend_from_slice(text.as_bytes());
    }
    let busy = busy_fixture();
    let screen = busy.windows(8).position(|w| w == b"\x1b[?1049h").unwrap();
    bytes.extend_from_slice(&busy[screen..]);
    bytes
}

fn busy_fixture() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\x1b]2;a title\x07\x1b]7;file:///C:/dev/here\x07\x1b[5;40r\x1b[r");
    bytes.extend_from_slice(b"\x1b]4;1;rgb:12/34/56\x07\x1b]11;rgb:01/02/03\x07");
    for line in 0..10_000 {
        bytes.extend_from_slice(
            format!(
                "\x1b[38;5;{}mline {line:05}\x1b[0m \x1b]8;id=n{};https://example.invalid/{line}\x07link {line}\x1b]8;;\x07 e\u{301} 中文 👨‍👩‍👧 \x1b[1;4mbold\x1b[0m\r\n",
                line % 256,
                line % 50
            )
            .as_bytes(),
        );
    }
    bytes.extend_from_slice(b"\x1b7\x1b)0\x1b[?1049h\x1b[2J\x1b[H\x1b[?1h\x1b=\x1b[?2004h\x1b[?1004h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[4 q\x1b[>1u\x1b[>4;2m\x1b[3;20r\x1b[?6h\x1b[5;5H\x1b[31;7mon the other screen \x1b]8;;https://example.invalid/open\x07half a li");
    bytes
}

fn history_at_its_byte_limit_that_a_nap_keeps_whole() -> (usize, Vec<u8>) {
    if HAS_PAGES_OF_16_KIB {
        (100, busy_fixture())
    } else {
        (200, long_fixture())
    }
}

fn plain(terminal: &DisplayTerminal) -> Vec<u8> {
    terminal.encode_snapshot().unwrap()
}

#[test]
fn a_long_history_and_a_cut_sequence_come_back_whole_nap_after_nap() {
    let (full_cols, full) = history_at_its_byte_limit_that_a_nap_keeps_whole();
    for (name, cols, fixture) in [("10,000 kept lines", 100, long_fixture()), ("history at its byte limit", full_cols, full)] {
    for (cut, tail) in [
        (&b"\x1b[38;2;10;2"[..], &b"0;30mCOLORED\x1b[0m done"[..]),
        (&b"\x1b]8;;https://exa"[..], &b"mple.invalid/late\x07LATE\x1b]8;;\x07"[..]),
        (&b"\xf0\x9f\xa6"[..], &b"\x80 crab"[..]),
        (&b"\x1b"[..], &b"[?1049lprimary again"[..]),
    ] {
        let mut awake = fresh();
        let mut slept = fresh();
        for terminal in [&mut awake, &mut slept] {
            terminal.resize(WindowSize::new(cols, 30, CELL.0, CELL.1).unwrap()).unwrap();
            terminal.feed(&fixture).unwrap();
            terminal.feed(cut).unwrap();
            terminal.drain_events();
        }
        let rows = slept.snapshot().unwrap().history_size;
        let before = unlimited(&mut slept);
        let mut slept = nap(slept);
        let after = unlimited(&mut slept);
        assert_eq!(slept.snapshot().unwrap().history_size, rows);
        let limit = slept.scrollback_max_bytes().unwrap();
        slept = nap(nap(slept));
        assert_eq!(slept.scrollback_max_bytes().unwrap(), limit, "no drift");
        assert_eq!(difference(&before, &unlimited(&mut slept)), None);
        assert_eq!(difference(&before, &after), None);
        assert!(slept.drain_events().is_empty(), "waking has no effect");
        awake.feed(tail).unwrap();
        slept.feed(tail).unwrap();
        assert_same(&mut awake, &mut slept, "after the tail");
        let shown: String = slept
            .snapshot()
            .unwrap()
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect();
        let mut history = Vec::new();
        for terminal in [&mut awake, &mut slept] {
            let mut back = nap(std::mem::replace(terminal, fresh()));
            back.feed(b"\x1b[?1049l").unwrap();
            history.push(back.snapshot().unwrap().history_size);
            *terminal = back;
        }
        assert_eq!(history[0], history[1]);
        if name.starts_with("10,000") {
            assert_eq!(history[0], 10_000);
        }
        assert_same(&mut awake, &mut slept, "back on the primary screen");
        for word in ["COLORED", "LATE", "🦀 crab", "primary again"] {
            if std::str::from_utf8(&[cut, tail].concat()).unwrap().contains(word) {
                assert!(shown.contains(word) || word.contains('🦀') && shown.contains("crab"), "{word} is shown");
            }
        }
    }
    }
}

fn assert_same(awake: &mut DisplayTerminal, slept: &mut DisplayTerminal, what: &str) {
    assert_eq!(slept.drain_events(), awake.drain_events(), "events, {what}");
    let format = crate::FormatterOptions::plain_text();
    assert_eq!(
        slept.format(format).unwrap(),
        awake.format(format).unwrap(),
        "text, {what}"
    );
    let a = awake.snapshot().unwrap();
    let s = slept.snapshot().unwrap();
    assert_eq!(s.cells, a.cells, "cells, {what}");
    assert_eq!(s.cursor, a.cursor, "cursor, {what}");
    assert_eq!(slept.modes().unwrap(), awake.modes().unwrap(), "modes, {what}");
    assert_eq!(
        format!("{:?}", slept.program_status().records().map(|r| r.report().clone()).collect::<Vec<_>>()),
        format!("{:?}", awake.program_status().records().map(|r| r.report().clone()).collect::<Vec<_>>()),
        "status, {what}"
    );
    assert_eq!(slept.requests_seen(), awake.requests_seen(), "requests, {what}");
    let facts = |terminal: &DisplayTerminal| {
        let facts = terminal.program_facts();
        (
            facts.title,
            facts.working_directory,
            facts.progress.map(|progress| progress.report),
        )
    };
    assert_eq!(facts(slept), facts(awake), "facts, {what}");
}

const PROBE: &[u8] = b"\x1b\\\r\nprobe\x1b[3b\x0e\x0fqx\x1b[?1$p\x1b[?25$p\x1b[?2004$p\x1b[?2026$p\x1b[?2031$p\x1b[?2048$p\x1b[?996n\x1b[6n\x1b[?u\x1b[c\x1b[>c\x1b[>q\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07\x1b]4;1;?\x07\x1b[14t\x1b[16t\x1b[18t\x1bP$qm\x1b\\\x1bP$qr\x1b\\\x1bP$q q\x1b\\\x1bP+q544e\x1b\\\x1b[8;1Htab\tstop\x1b8restored\x1b[?1049lprimary\x1b8old\x1b[!p\r\nend\r\n";

#[test]
fn every_cut_of_the_corpus_goes_on_as_if_the_terminal_never_slept() {
    let mut streams = crate::corpus::deterministic_streams();
    let long = streams.len();
    streams.extend(extra_streams());
    let mut cuts = 0;
    let mut refusals = Vec::new();
    let mut losses: Vec<String> = Vec::new();
    for (index, stream) in streams.iter().enumerate() {
        let step = (stream.len() / if index < long { 4 } else { 12 }).max(1);
        for at in (0..=stream.len()).step_by(step) {
            let mut awake = fresh();
            let mut slept = fresh();
            for terminal in [&mut awake, &mut slept] {
                terminal.feed(&stream[..at]).unwrap();
            }
            awake.drain_events();
            slept.drain_events();
            if slept.sleep_refusal().is_some() {
                continue;
            }
            let before = unlimited(&mut slept);
            let mut slept = match faithful_copy(&mut slept) {
                Ok(state) => wake_from(slept, state),
                Err(refusal) => {
                    refusals.push((index, at, refusal));
                    continue;
                }
            };
            if let Some(difference) = difference(&before, &unlimited(&mut slept)) {
                losses.push(format!("stream {index} cut at {at}: {:?}: {difference}", String::from_utf8_lossy(&stream[..at])));
                continue;
            }
            for terminal in [&mut awake, &mut slept] {
                terminal.feed(&stream[at..]).unwrap();
            }
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                assert_same(&mut awake, &mut slept, "after the rest");
                awake.feed(PROBE).unwrap();
                slept.feed(PROBE).unwrap();
                assert_same(&mut awake, &mut slept, "after the probe");
            }));
            if caught.is_err() {
                losses.push(format!("stream {index} cut at {at}: {:?}", String::from_utf8_lossy(&stream[..at.min(80)])));
            }
            cuts += 1;
        }
    }
    assert!(cuts > 900, "{cuts} cuts were tried");
    assert!(refusals.is_empty(), "{refusals:?}");
    assert!(losses.is_empty(), "{losses:#?}");
}

fn extra_streams() -> Vec<Vec<u8>> {
    [
        &b"\x1b]7577;resume=1;abcdef\x1b\\after"[..],
        b"\x1b]7501;state=working:id=build:title=Y29tcGlsaW5n\x1b\\\x1b]7501;state=blocked:kind=question:id=ask:title=eWVz\x1b\\x",
        b"\x1b]9;4;1;42\x07\x1b]777;notify;title;body\x07\x1b]52;c;aGVsbG8=\x07",
        b"\x1b[?2026hheld\x1b[?2026ldone",
        b"\x1b[?2048h\x1b[?2031h\x1b[?1004hreports",
        b"\x1b_Ga=T,f=24,s=1,v=1,i=7;AAAA\x1b\\image",
        b"\x1bP$qm\x1b\\\x1bP+q544e\x1b\\dcs",
        b"\x1bP1$tx\x1b\\\x1b[2;5r\x1b[?69h\x1b[3;9s\x1b[?6hregion\x1bHtabs\x1b[3g",
        b"\x1b)0\x0eqqq\x1b(0xx\x1bNq\x0f\x1b[1\"qprotected\x1b[0\"q\x1b[?2J",
        b"\x1b[>1u\x1b[>5u\x1b[=3;1u\x1b[<u\x1b[?u",
        b"\x1b[>31u\x1b[22;2t\x1b]2;pushed\x07\x1b[23;2t",
        b"\x1b]22;pointer\x07\x1b[>1s\x1b]21;foreground=?\x07",
        b"\x1b]5522;type=write:id=a\x07\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGVsbG8=\x07\x1b]5522;type=wdata\x07x",
        b"\x1b]72;t=a;text/plain\x07\x1b]72;t=q;\x07\x1b]72;t=m;1\x07\x1b]72;t=r:x=1;\x07\x1b]72;t=A;\x07",
        b"\x1b]133;A;cl=m\x07$ \x1b]133;B\x07ls\x1b]133;C\x07out\r\n\x1b]133;D;1\x07",
        b"\x1b]104\x07\x1b]110\x07\x1b]4;200;#abcdef\x07\x1b]10;#123456\x07\x1b[!p",
        b"x\xe4\xb8\xadwide\xcc\x81\x1b[3b\x1b[?7lno wrap",
        b"\x1b[?5h\x1b[?3l\x1b[20h\x1b[4hinsert\x1b[?45h\x1b[?1045h",
        b"\x1b[?1s\x1b[?1h\x1b[?1r\x1b[?2004s\x1b[?2004h\x1b[?2004r",
        b"\x05\x07bell\x1bcreset\x1b]2;t\x07",
    ]
    .iter()
    .map(|bytes| bytes.to_vec())
    .collect()
}

const PIXEL: &[u8] = b"\x1b_Ga=T,f=24,s=2,v=1,i=7;AAECAwQF\x1b\\";

#[test]
fn images_come_back_at_every_cut_of_their_transfer() {
    let streams: &[&[u8]] = &[
        PIXEL,
        b"\x1b_Ga=t,f=24,s=2,v=1,i=9,m=1;AAEC\x1b\\\x1b_Gm=0;AwQF\x1b\\\x1b_Ga=p,i=9,c=4,r=2\x1b\\",
        b"\x1b_Ga=T,f=32,s=1,v=1,i=5;/////w==\x1b\\\x1b_Ga=f,f=32,s=1,v=1,i=5,z=40;AAAA/w==\x1b\\\x1b_Ga=a,i=5,s=3,v=1\x1b\\",
        b"\x1b_Ga=T,f=24,s=2,v=1,i=7;AAECAwQF\x1b\\\x1b_Ga=d,d=I,i=7\x1b\\gone",
        b"\x1b_Ga=T,U=1,f=24,s=2,v=1,i=3,c=2,r=1;AAECAwQF\x1b\\\xf4\x8e\xbb\xae\xcc\x85\xcc\x85",
    ];
    for stream in streams {
        for at in 0..=stream.len() {
            let mut awake = fresh();
            let mut slept = fresh();
            for terminal in [&mut awake, &mut slept] {
                terminal.feed(&stream[..at]).unwrap();
                terminal.drain_events();
            }
            let before = plain(&slept);
            let mut slept = nap(slept);
            assert_eq!(plain(&slept), before, "cut at {at}");
            for terminal in [&mut awake, &mut slept] {
                terminal.feed(&stream[at..]).unwrap();
            }
            assert_eq!(slept.drain_events(), awake.drain_events());
            assert_eq!(plain(&slept), plain(&awake), "cut at {at}");
            let kept = slept.memory_usage().unwrap().primary_image_bytes;
            assert_eq!(kept, awake.memory_usage().unwrap().primary_image_bytes);
        }
    }
}

#[test]
fn a_clipboard_transfer_under_way_refuses_sleep() {
    let mut terminal = fresh();
    terminal.feed(b"\x1b]55").unwrap();
    assert_eq!(terminal.sleep_refusal(), None);
    terminal.feed(b"22;type=write:id=a\x07").unwrap();
    assert_eq!(
        terminal.sleep_refusal(),
        Some(SleepRefusal::ClipboardTransferUnderWay)
    );
    terminal
        .feed(b"\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGVsbG8=\x07\x1b]5522;type=wdata\x07")
        .unwrap();
    assert!(terminal
        .drain_events()
        .iter()
        .any(|event| matches!(event, BackendEvent::ClipboardStore(text) if text == "hello")));
    assert_eq!(terminal.sleep_refusal(), None);
}

#[test]
fn a_sequence_too_long_to_copy_refuses_sleep_until_it_ends() {
    let mut terminal = fresh();
    terminal.feed(b"\x1b]52;c;").unwrap();
    terminal
        .feed(&vec![b'A'; LIMITS.continuation_max_bytes])
        .unwrap();
    assert_eq!(terminal.copy_to_sleep(), Err(SleepRefusal::CannotBeCopied));
    terminal.feed(b"\x07").unwrap();
    terminal.drain_events();
    assert!(terminal.copy_to_sleep().is_ok());
}

#[test]
fn events_a_render_hold_and_a_search_refuse_sleep() {
    let mut terminal = fresh();
    terminal.feed(b"\x1b[6n").unwrap();
    assert_eq!(terminal.sleep_refusal(), Some(SleepRefusal::UndrainedEvents));
    terminal.drain_events();
    terminal.enable_render_hold().unwrap();
    terminal.feed(b"\x1b[?2026h").unwrap();
    assert_eq!(terminal.sleep_refusal(), Some(SleepRefusal::RenderHold));
    terminal.feed(b"\x1b[?2026l").unwrap();
    assert_eq!(terminal.sleep_refusal(), None);
}

#[test]
fn a_copy_that_does_not_come_back_the_same_is_refused() {
    let mut terminal = fresh();
    terminal
        .feed(b"\x1b[?69h\x1b[3;9s\x1b[1;3Hregions")
        .unwrap();
    let state = terminal.copy_to_sleep().unwrap();
    assert_eq!(state.clone().checked(&settings(&terminal), configure).err(), Some(SleepRefusal::CopyIsNotFaithful));
}

#[test]
fn a_woken_terminal_keeps_the_limits_of_application_commands() {
    for (name, command) in [("other", &b"\x1b_X"[..]), ("image", b"\x1b_Ga=t,f=24,s=1,v=1,i=3;")] {
        let mut slept = nap(fresh());
        let mut awake = fresh();
        for terminal in [&mut slept, &mut awake] {
            terminal.feed(command).unwrap();
            terminal.feed(&vec![b'A'; 9 * 1024 * 1024]).unwrap();
            terminal.feed(b"\x1b\\after").unwrap();
        }
        assert_same(&mut awake, &mut slept, name);
        assert_eq!(plain(&slept), plain(&awake), "{name}");
    }
    let file = std::env::temp_dir().join(format!("paneflow-asleep-{}", std::process::id()));
    std::fs::write(&file, [1, 2, 3]).unwrap();
    let path = base64(file.to_string_lossy().as_bytes());
    let mut slept = nap(fresh());
    slept
        .feed(format!("\x1b_Ga=T,f=24,s=1,v=1,i=4,t=f;{path}\x1b\\").as_bytes())
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(slept.memory_usage().unwrap().primary_image_bytes, 0);
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let mut group = [0; 4];
        group[1..=three.len()].copy_from_slice(three);
        let group = u32::from_be_bytes(group);
        for place in 0..4 {
            text.push(if place <= three.len() {
                char::from(LETTERS[(group >> (18 - 6 * place)) as usize & 63])
            } else {
                '='
            });
        }
    }
    text
}

fn themed() -> DisplayTerminal {
    let rgb = |r, g, b| crate::Rgb { r, g, b };
    let mut terminal = fresh();
    let mut palette = crate::default_palette();
    palette[4] = rgb(9, 8, 7);
    palette[1] = rgb(0x99, 0x11, 0x22);
    terminal.set_palette(&palette).unwrap();
    terminal
        .set_appearance(TerminalAppearance::new(
            rgb(1, 2, 3),
            rgb(250, 251, 252),
            rgb(77, 88, 99),
            ColorScheme::Light,
        ))
        .unwrap();
    terminal
        .set_default_cursor(crate::CursorShape::Bar, true)
        .unwrap();
    terminal.drain_events();
    terminal
}

fn stays_the_same(name: &str, make: fn() -> DisplayTerminal, before: &[u8], after: &[u8]) {
    let mut awake = make();
    let mut slept = make();
    for terminal in [&mut awake, &mut slept] {
        terminal.feed(before).unwrap();
        terminal.drain_events();
    }
    let mut slept = nap(slept);
    assert!(slept.drain_events().is_empty(), "{name}");
    for terminal in [&mut awake, &mut slept] {
        terminal.feed(after).unwrap();
    }
    assert_same(&mut awake, &mut slept, name);
}

#[test]
fn themes_defaults_stacks_and_limits_go_on_after_a_nap() {
    let colors = b"\x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07\x1b]4;4;?\x07\x1b]4;1;?\x07\x1b[?996n\x1b[34mblue";
    stays_the_same("a theme", themed, b"x", colors);
    stays_the_same("colors set by the program", themed, b"\x1b]4;1;#010101\x07\x1b]10;#020202\x07\x1b]11;#030303\x07\x1b]12;#040404\x07", colors);
    stays_the_same("a full reset", themed, b"\x1b]11;#030303\x07", b"\x1bc\x1b]11;?\x07\x1b]4;4;?\x07\x1b[?2027$p");
    stays_the_same("the default cursor", themed, b"\x1b[4 q", b"\x1b[0 q\x1bP$q q\x1b\\");
    let family = "\x1b[?2027$p\u{1f468}\u{200d}\u{1f469}";
    stays_the_same("grapheme clusters after a full reset", fresh, b"x", format!("\x1bc{family}").as_bytes());
    stays_the_same("grapheme clusters after a soft reset", fresh, b"x", format!("\x1b[!p{family}").as_bytes());
    stays_the_same("a pending wrap", fresh, &[b'w'; 100], b"X\x1b[6n");
    let lines: Vec<u8> = (0..25_000)
        .flat_map(|line| format!("{line}\r\n").into_bytes())
        .collect();
    stays_the_same("the line limit", fresh, b"start\r\n", &lines);
    let (first, second) = lines.split_at(lines.len() / 2);
    stays_the_same("the line limit with a history", fresh, first, second);
    stays_the_same("the title stack", fresh, b"\x1b]2;one\x07\x1b[22;0t\x1b]2;two\x07\x1b[22;0t\x1b]2;three\x07", b"\x1b[23;0t\x1b[23;0t\x1b[21t");
    stays_the_same("the keyboard stacks", fresh, b"\x1b[>1u\x1b[>5u\x1b[?1049h\x1b[>3u\x1b[>9u", b"\x1b[?u\x1b[<u\x1b[?u\x1b[?1049l\x1b[?u\x1b[<u\x1b[?u\x1b[<u\x1b[?u");
    stays_the_same("character sets and tabs", fresh, b"\x1b[3g\x1b[1;13H\x1bH\x1b[1;77H\x1bH\x1b[H\x1b*0\x1bn", b"qqq\tA\tB\x1b[?5W\r\tC\tD");
}

fn records(snapshot: &[u8]) -> Vec<(u16, &[u8])> {
    let mut at = ENVELOPE_BYTES;
    let mut records = Vec::new();
    while at < snapshot.len() {
        let tag = u16::from_le_bytes([snapshot[at], snapshot[at + 1]]);
        let length = u32::from_le_bytes(snapshot[at + 2..at + 6].try_into().unwrap()) as usize;
        let payload = at + RECORD_HEADER_BYTES;
        records.push((tag, &snapshot[payload..payload + length]));
        at = payload + length;
    }
    records
}

fn difference(before: &[u8], after: &[u8]) -> Option<String> {
    if before == after {
        return None;
    }
    let before = records(before);
    let after = records(after);
    let mut text = format!("{} records against {}", before.len(), after.len());
    for (index, (b, a)) in before.iter().zip(&after).enumerate() {
        if b == a {
            continue;
        }
        let offsets: Vec<usize> = (0..b.1.len().min(a.1.len()))
            .filter(|at| b.1[*at] != a.1[*at])
            .collect();
        text.push_str(&format!(
            "\nrecord {index} tag {} len {}/{} differs at {} offsets, first {:?}: {:?} against {:?}",
            b.0,
            b.1.len(),
            a.1.len(),
            offsets.len(),
            &offsets[..offsets.len().min(12)],
            offsets.iter().take(12).map(|at| b.1[*at]).collect::<Vec<_>>(),
            offsets.iter().take(12).map(|at| a.1[*at]).collect::<Vec<_>>(),
        ));
    }
    Some(text)
}
fn copy_of(program: &[u8]) -> (DisplayTerminal, SleepingState) {
    let mut terminal = fresh();
    terminal.feed(program).unwrap();
    terminal.drain_events();
    let state = terminal.copy_to_sleep().unwrap();
    (terminal, state)
}

#[test]
fn a_terminal_whose_styles_and_links_are_numbered_with_gaps_still_sleeps() {
    let mut program = Vec::new();
    for shade in 0..90 {
        program.extend_from_slice(
            format!("\x1b[38;5;{shade}m\x1b]8;;https://example.invalid/{shade}\x07x").as_bytes(),
        );
    }
    program.extend_from_slice("\x1b[H\x1b[2J\x1b[3J kept é🦀e\u{301}".as_bytes());
    let (terminal, state) = copy_of(&program);
    let twin = state
        .decode(&settings(&terminal))
        .unwrap()
        .encode_snapshot()
        .unwrap();
    assert_ne!(twin, state.copy, "the numbers differ");
    let mut awake = copy_of(&program).0;
    assert_same(&mut awake, &mut nap(terminal), "the contents do not");
}

#[test]
fn a_copy_with_one_cell_color_link_or_letter_changed_is_not_the_same() {
    let screen = |color: u8, link: &str, text: &str| {
        let program = format!(
            "\x1b[31mgone\x1b[2K\r\x1b[38;5;{color}mred\x1b[0m \x1b]8;;https://example.invalid/{link}\x07link\x1b]8;;\x07 {text}\x1b[1;1H"
        );
        copy_of(program.as_bytes()).1.copy
    };
    let one = screen(90, "a", "e\u{301}");
    assert!(hold_the_same(&one, &screen(90, "a", "e\u{301}")));
    for other in [
        screen(91, "a", "e\u{301}"),
        screen(90, "b", "e\u{301}"),
        screen(90, "a", "o\u{301}"),
        screen(90, "a", "e\u{300}"),
        screen(90, "a", "e\u{301}x"),
    ] {
        assert!(!hold_the_same(&one, &other));
    }
    assert!(!hold_the_same(&one, &one[..one.len() - 1]));
}

#[test]
fn a_program_that_changes_the_width_by_itself_keeps_its_history() {
    let mut program = Vec::new();
    for line in 0..200 {
        program.extend_from_slice(format!("line {line}\r\n").as_bytes());
    }
    for width in ["\x1b[?40h\x1b[?3h", "\x1b[?40h\x1b[?3h\x1b[?3l", "\x1b[?40h\x1b[?3l"] {
        let mut program = program.clone();
        program.extend_from_slice(width.as_bytes());
        for line in 200..400 {
            program.extend_from_slice(format!("line {line}\r\n").as_bytes());
        }
        let (mut slept, mut awake) = (copy_of(&program).0, copy_of(&program).0);
        slept = nap(slept);
        assert_same(&mut awake, &mut slept, width);
        let size = WindowSize::new(90, 25, CELL.0, CELL.1).unwrap();
        for terminal in [&mut awake, &mut slept] {
            terminal.feed(PROBE).unwrap();
            terminal.resize(size).unwrap();
            terminal.feed(b"\x1b[18t\x1b[14tafter").unwrap();
        }
        assert_same(&mut awake, &mut slept, width);
    }
}

#[test]
fn a_history_that_its_limit_would_cut_after_a_nap_keeps_the_terminal_awake() {
    let mut terminal = fresh();
    terminal
        .resize(WindowSize::new(200, 30, CELL.0, CELL.1).unwrap())
        .unwrap();
    for line in 0..5_000 {
        let links: String = (0..50)
            .map(|link| format!("\x1b]8;;http://a/{line}/{link}\x07ab\x1b]8;;\x07 "))
            .collect();
        terminal.feed(format!("{links}\r\n").as_bytes()).unwrap();
    }
    terminal.drain_events();
    let before = unlimited(&mut terminal);
    let rows = terminal.scrollback_rows().unwrap();
    assert_eq!(
        faithful_copy(&mut terminal).err(),
        Some(SleepRefusal::CopyIsNotFaithful)
    );
    assert_eq!(terminal.scrollback_rows().unwrap(), rows);
    assert!(unlimited(&mut terminal) == before);
}

#[test]
fn naps_between_output_keep_the_configured_history_limit() {
    let wide = || {
        let mut terminal = fresh();
        let size = WindowSize::new(250, 30, CELL.0, CELL.1).unwrap();
        terminal.resize(size).unwrap();
        terminal
    };
    let (mut awake, mut slept) = (wide(), wide());
    let page = |terminal: &DisplayTerminal| terminal.memory_usage().unwrap().primary_virtual_bytes;
    let mut most_asleep = 0;
    for round in 0..6 {
        for terminal in [&mut awake, &mut slept] {
            for line in 0..12_000 {
                let text = format!("\x1b[38;5;{}mround {round} line {line}\r\n", line % 200);
                terminal.feed(text.as_bytes()).unwrap();
            }
            terminal.drain_events();
        }
        slept = nap(slept);
        assert_eq!(
            slept.scrollback_max_bytes().unwrap(),
            awake.scrollback_max_bytes().unwrap()
        );
        assert_eq!(
            slept.scrollback_rows().unwrap(),
            awake.scrollback_rows().unwrap(),
            "round {round}"
        );
        most_asleep = most_asleep.max(page(&slept));
    }
    assert!(most_asleep < page(&awake) * 11 / 10, "{most_asleep}");
}

fn filled(cols: usize, limit: usize, output: &[u8]) -> DisplayTerminal {
    let mut terminal = fresh();
    terminal.set_scrollback_max_bytes(Some(limit)).unwrap();
    terminal
        .resize(WindowSize::new(cols, 30, CELL.0, CELL.1).unwrap())
        .unwrap();
    terminal.feed(output).unwrap();
    terminal.drain_events();
    terminal
}

fn limit_without_a_byte_to_spare(cols: usize) -> usize {
    let plain = "plain text\r\n".repeat(12_000);
    let full = filled(cols, SCROLLBACK * 1024, plain.as_bytes());
    full.memory_usage().unwrap().primary_virtual_bytes.try_into().unwrap()
}

#[test]
fn a_history_that_fills_its_limit_to_the_last_byte_sleeps_and_comes_back_whole() {
    let mut output = long_fixture();
    output.extend_from_slice(b"\x1b[?1049l");
    for cols in [120, 132, 160, 200, 240, 300] {
        let limit = limit_without_a_byte_to_spare(cols);
        let settings = |terminal: &DisplayTerminal| terminal.wake_settings(LIMITS, limit);
        let (mut awake, mut slept) = (filled(cols, limit, &output), filled(cols, limit, &output));
        let rows = slept.scrollback_rows().unwrap();
        let before = unlimited(&mut slept);
        for nap in ["first", "second"] {
            let settings = settings(&slept);
            let state = slept.copy_to_sleep().unwrap().checked(&settings, configure);
            assert_eq!(state.as_ref().err(), None, "{cols} columns, {nap} nap");
            let state = state.unwrap();
            slept = state.wake(slept.into_kept_facts(), &settings, configure).unwrap();
            assert_eq!(slept.scrollback_max_bytes().unwrap(), Some(limit));
            assert_eq!(slept.scrollback_rows().unwrap(), rows, "{cols} columns, {nap} nap");
            assert!(hold_the_same(&before, &unlimited(&mut slept)), "{cols} columns, {nap} nap");
        }
        for terminal in [&mut awake, &mut slept] {
            terminal.feed(&output).unwrap();
            terminal.drain_events();
        }
        assert_eq!(
            slept.scrollback_rows().unwrap(),
            awake.scrollback_rows().unwrap(),
            "{cols} columns, after more output"
        );
        assert_same(&mut awake, &mut slept, "after more output");
    }
}

#[test]
fn pages_no_larger_than_needed_still_hold_every_link_letter_and_color() {
    let cluster = |length: usize| format!("a{}", "\u{301}".repeat(length));
    let mut output = String::new();
    for line in 0..3_000 {
        output += &format!(
            "\x1b[38;2;{};{};7m{line}\x1b[0m {} {} \x1b]8;id={};http://a/{line}{}\x07link\x1b]8;;\x07 中文 👨\u{200d}👩\u{200d}👧\r\n",
            line % 256,
            line / 256,
            cluster(line % 7),
            cluster(line % 61),
            "n".repeat(1 + line % 90),
            "p".repeat(line * 7 % 1_500),
        );
    }
    let without_limit = 1 << 30;
    let mut terminal = filled(120, without_limit, output.as_bytes());
    let settings = terminal.wake_settings(LIMITS, without_limit);
    let state = terminal.copy_to_sleep().unwrap();
    let copy = with_pages_no_larger_than_needed(&state.copy).unwrap();
    assert!(copy != state.copy);
    let fitted = SleepingState { copy, ..state };
    assert!(fitted.comes_back_whole(&settings, configure));
}
