#![cfg(all(
    feature = "native",
    any(
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    )
))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_terminal_ghostty::program_status::{
    MAX_APP_BYTES, MAX_MESSAGE_BYTES, MAX_TITLE_BYTES,
};
use paneflow_terminal_ghostty::{
    DisplayTerminal, ProgramStatusReport, ProgramStatusState, TerminalAppearance, WindowSize,
};

const SEQUENCE_LIMIT: usize = 4096;
const OPENER: &str = "\x1b]7501;";
const TERMINATOR: &str = "\x1b\\";

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (index, byte)| {
            word | u32::from(*byte) << (16 - 8 * index)
        });
        for position in 0..4 {
            if position <= chunk.len() {
                encoded.push(char::from(
                    TABLE[(word >> (18 - 6 * position)) as usize & 63],
                ));
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

fn sequence(body: &str) -> String {
    format!("{OPENER}{body}{TERMINATOR}")
}

fn host_terminal() -> DisplayTerminal {
    let mut terminal = DisplayTerminal::new(
        WindowSize::new(80, 24, 8, 16).unwrap(),
        1_000,
        TerminalAppearance::default(),
    )
    .unwrap();
    terminal.enable_program_status().unwrap();
    terminal
}

fn stored_after(seed: Option<&str>, body: &str) -> Vec<ProgramStatusReport> {
    let mut terminal = host_terminal();
    if let Some(seed) = seed {
        terminal.feed(sequence(seed).as_bytes()).unwrap();
    }
    terminal.feed(sequence(body).as_bytes()).unwrap();
    let _ = terminal.drain_events();
    let records = terminal.program_status();
    records.reports().cloned().collect()
}

fn changes_no_record(body: &str) -> bool {
    stored_after(None, body).is_empty()
}

#[test]
fn a_report_of_exactly_4096_bytes_reaches_the_record_store() {
    let prefix = "state=done:pad=";
    let padding = SEQUENCE_LIMIT - OPENER.len() - TERMINATOR.len() - prefix.len();
    let body = format!("{prefix}{}", "a".repeat(padding));
    assert_eq!(sequence(&body).len(), SEQUENCE_LIMIT);

    let stored = stored_after(None, &body);

    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].state, ProgramStatusState::Done);
}

#[test]
fn every_report_past_a_limit_of_r1_changes_no_record() {
    let prefix = "state=done:pad=";
    let padding = SEQUENCE_LIMIT + 1 - OPENER.len() - TERMINATOR.len() - prefix.len();
    let cases: Vec<(&str, String)> = vec![
        (
            "sequence of 4097 bytes",
            format!("{prefix}{}", "a".repeat(padding)),
        ),
        (
            "msg of 2733 encoded bytes",
            format!("state=done:msg={}", "Q".repeat(2733)),
        ),
        (
            "msg decoding to 2049 bytes within 2732 encoded",
            format!("state=done:msg={}", base64(&[b'm'; 2049])),
        ),
        (
            "title of 193 decoded bytes",
            format!("state=done:title={}", base64(&[b't'; 193])),
        ),
        (
            "app of 33 bytes",
            format!("state=done:app={}", "a".repeat(33)),
        ),
        ("id of 9 levels", "state=done:id=a/b/c/d/e/f/g/h/i".into()),
        (
            "decoded msg holding U+0007",
            format!("state=done:msg={}", base64(b"one\x07two")),
        ),
        ("unknown state", "state=sleeping".into()),
    ];
    assert_eq!(sequence(&cases[0].1).len(), SEQUENCE_LIMIT + 1);
    assert_eq!(base64(&[b'm'; 2049]).len(), 2732);

    let applied: Vec<&str> = cases
        .iter()
        .filter(|(_, body)| !changes_no_record(body))
        .map(|(name, _)| *name)
        .collect();

    assert!(applied.is_empty(), "applied against R1: {applied:?}");
}

#[test]
fn an_id_with_a_33_byte_segment_leaves_the_root_record_untouched() {
    let stored = stored_after(
        Some("state=working:app=root"),
        &format!("state=done:id=job/{}", "s".repeat(33)),
    );

    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, "");
    assert_eq!(stored[0].state, ProgramStatusState::Working);
    assert_eq!(stored[0].app, "root");
}

#[test]
fn a_repeated_key_keeps_its_last_value() {
    let stored = stored_after(None, "state=working:app=first:app=second:state=done");

    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].app, "second");
    assert_eq!(stored[0].state, ProgramStatusState::Done);
}

#[test]
fn an_unknown_key_is_ignored_and_the_report_applied() {
    let stored = stored_after(None, "state=blocked:color=red:app=cargo");

    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].state, ProgramStatusState::Blocked);
    assert_eq!(stored[0].app, "cargo");
}

#[test]
fn fields_at_their_limits_are_stored_without_a_cut() {
    let app = "a".repeat(MAX_APP_BYTES);
    let title = "t".repeat(MAX_TITLE_BYTES);
    let message = "m".repeat(MAX_MESSAGE_BYTES);
    let body = format!("state=done:app={app}:title={}", base64(title.as_bytes()));
    let stored = stored_after(None, &body);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].app, app);
    assert_eq!(stored[0].title, title);

    let stored = stored_after(
        None,
        &format!("state=done:msg={}", base64(message.as_bytes())),
    );
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].message, message);
}

#[test]
fn the_engine_passes_no_report_that_departs_from_r1() {
    let departures: Vec<&str> = [
        (
            "id segment of 33 bytes",
            format!("state=done:id={}", "s".repeat(33)),
        ),
        (
            "id of 129 bytes",
            format!("state=done:id={}", vec!["s".repeat(32); 4].join("/") + "/s"),
        ),
        ("id with an empty segment", "state=done:id=a//b".into()),
        (
            "decoded title holding a tab",
            format!("state=done:title={}", base64(b"a\tb")),
        ),
        (
            "decoded msg holding U+0085",
            format!("state=done:msg={}", base64("a\u{85}b".as_bytes())),
        ),
        (
            "decoded msg holding U+007F",
            format!("state=done:msg={}", base64(b"a\x7fb")),
        ),
        (
            "msg that is not UTF-8",
            format!("state=done:msg={}", base64(&[0xff, 0xfe])),
        ),
        (
            "key of 17 bytes",
            format!("state=done:{}=v", "k".repeat(17)),
        ),
        ("report without a state", "app=cargo".into()),
    ]
    .iter()
    .filter(|(name, body)| {
        let (stored, reached_the_callback) = stored_and_dropped(body);
        assert!(stored.is_empty(), "{name} changed a record");
        reached_the_callback
    })
    .map(|(name, _)| *name)
    .collect();

    assert!(
        departures.is_empty(),
        "the engine passed these to the callback, which dropped them: {departures:?}"
    );
}

fn stored_and_dropped(body: &str) -> (Vec<ProgramStatusReport>, bool) {
    let mut terminal = host_terminal();
    terminal.feed(sequence(body).as_bytes()).unwrap();
    let _ = terminal.drain_events();
    let records = terminal.program_status();
    (
        records.reports().cloned().collect(),
        records.dropped_departures() > 0,
    )
}
