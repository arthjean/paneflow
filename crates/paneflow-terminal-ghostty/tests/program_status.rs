#![cfg(all(
    feature = "native",
    any(
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    )
))]

use paneflow_terminal_ghostty::{
    BackendEvent, DisplayTerminal, ProgramStatusKind, ProgramStatusReport, ProgramStatusState,
    PromptKind, SemanticPromptKind, TerminalAppearance, WindowSize,
};

const STATUS_QUERY: &[u8] = b"\x1b]7501;?\x1b\\";
const STATUS_SUPPORT_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn terminal(program_status: bool) -> DisplayTerminal {
    let mut terminal = DisplayTerminal::new(
        WindowSize::new(80, 24, 8, 16).unwrap(),
        1_000,
        TerminalAppearance::default(),
    )
    .unwrap();
    if program_status {
        terminal.enable_program_status().unwrap();
    }
    terminal
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn feed(terminal: &mut DisplayTerminal, bytes: &[u8]) -> Vec<BackendEvent> {
    terminal.feed(bytes).unwrap();
    terminal.drain_events()
}

fn reports(terminal: &DisplayTerminal) -> Vec<ProgramStatusReport> {
    terminal.program_status().reports().cloned().collect()
}

fn replies(events: &[BackendEvent]) -> Vec<Vec<u8>> {
    events
        .iter()
        .filter_map(|event| match event {
            BackendEvent::WritePty(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_full_report_reaches_the_wrapper_with_every_field_copied() {
    let mut terminal = terminal(true);
    feed(
        &mut terminal,
        b"\x1b]7501;state=blocked:kind=permission:progress=42:id=tf/plan:app=terraform:title=UGxhbg==:msg=QXBwbHk/\x1b\\",
    );

    assert_eq!(
        reports(&terminal),
        [ProgramStatusReport {
            state: ProgramStatusState::Blocked,
            kind: Some(ProgramStatusKind::Permission),
            progress: Some(42),
            id: "tf/plan".into(),
            app: "terraform".into(),
            title: "Plan".into(),
            message: "Apply?".into(),
        }]
    );
}

#[test]
fn a_report_without_progress_or_kind_maps_both_to_none() {
    let mut terminal = terminal(true);
    feed(&mut terminal, b"\x1b]7501;state=done\x1b\\");

    assert_eq!(
        reports(&terminal),
        [ProgramStatusReport {
            state: ProgramStatusState::Done,
            kind: None,
            progress: None,
            id: String::new(),
            app: String::new(),
            title: String::new(),
            message: String::new(),
        }]
    );
}

#[test]
fn an_unknown_blocked_kind_becomes_none() {
    let mut terminal = terminal(true);
    feed(
        &mut terminal,
        b"\x1b]7501;state=blocked:kind=telepathy\x1b\\",
    );

    let reports = reports(&terminal);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].state, ProgramStatusState::Blocked);
    assert_eq!(reports[0].kind, None);
}

#[test]
fn a_message_that_decodes_to_invalid_utf8_produces_no_record() {
    let mut terminal = terminal(true);
    feed(&mut terminal, b"\x1b]7501;state=done:msg=/w==\x1b\\");

    assert!(reports(&terminal).is_empty());
}

#[test]
fn only_a_terminal_with_program_status_answers_the_support_query() {
    let mut desktop = terminal(false);
    let events = feed(&mut desktop, STATUS_QUERY);
    assert!(replies(&events).is_empty(), "{events:?}");

    let mut host = terminal(true);
    let events = feed(&mut host, STATUS_QUERY);
    assert_eq!(replies(&events), [STATUS_SUPPORT_REPLY.to_vec()]);
}

#[test]
fn a_full_reset_removes_every_record_and_is_reported_last() {
    let mut terminal = terminal(true);
    let events = feed(
        &mut terminal,
        b"\x1b]7501;state=done:app=cargo\x1b\\\x1b]133;A\x1b\\\x1bc",
    );

    assert!(reports(&terminal).is_empty(), "{events:?}");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, BackendEvent::SemanticPrompt { .. }))
    );
    assert_eq!(events.last(), Some(&BackendEvent::Reset));
}

#[test]
fn a_soft_reset_keeps_program_status_and_raises_no_reset() {
    let mut terminal = terminal(true);
    let events = feed(
        &mut terminal,
        b"\x1b]7501;state=working:app=cargo\x1b\\\x1b[!p",
    );

    assert!(
        !events.contains(&BackendEvent::Reset),
        "DECSTR must not reach the reset callback: {events:?}"
    );
    let reports = reports(&terminal);
    assert_eq!(reports.len(), 1, "{events:?}");
    assert_eq!(reports[0].state, ProgramStatusState::Working);
    assert_eq!(reports[0].app, "cargo");
}

#[test]
fn a_full_reset_is_reported_without_program_status() {
    let mut terminal = terminal(false);
    let events = feed(&mut terminal, b"\x1bc");

    assert_eq!(
        events
            .iter()
            .filter(|event| **event == BackendEvent::Reset)
            .count(),
        1
    );
}

#[test]
fn an_embedder_reset_is_reported_like_a_program_reset() {
    let mut terminal = terminal(true);
    let _ = feed(&mut terminal, b"\x1b]7501;state=working\x1b\\");

    assert!(terminal.feed(b"\x1b]7501;state=blocked\x1b\\").is_ok());
    terminal.reset();
    let events = terminal.drain_events();

    assert!(reports(&terminal).is_empty(), "{events:?}");
    assert_eq!(events, [BackendEvent::Reset]);
}

#[test]
fn semantic_prompts_carry_their_kind_and_exit_code() {
    let mut terminal = terminal(true);
    let events = feed(&mut terminal, b"\x1b]133;A\x1b\\\x1b]133;D;2\x1b\\");

    assert_eq!(
        events,
        [
            BackendEvent::SemanticPrompt {
                kind: SemanticPromptKind::PromptStart,
                prompt_kind: PromptKind::Primary,
                exit_code: None,
            },
            BackendEvent::SemanticPrompt {
                kind: SemanticPromptKind::CommandEnd,
                prompt_kind: PromptKind::Primary,
                exit_code: Some(2),
            },
        ]
    );
}

#[test]
fn semantic_prompts_are_not_reported_without_program_status() {
    let mut terminal = terminal(false);
    let events = feed(&mut terminal, b"\x1b]133;A\x1b\\");

    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn a_read_chunk_of_minimal_reports_loses_no_report() {
    let mut terminal = terminal(true);
    let mut chunk = Vec::new();
    let mut sent = 0;
    while chunk.len() < 32 * 1024 - 32 {
        chunk.extend_from_slice(format!("\x1b]7501;state=done:id={sent}\x07").as_bytes());
        sent += 1;
    }
    let events = feed(&mut terminal, &chunk);

    assert_eq!(terminal.program_status().finished(), sent);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, BackendEvent::EffectsOverflow { .. })),
        "{events:?}"
    );
}

const PENDING_BUDGET_BEFORE_THE_STORE_MOVED: usize = 256 * 1024;

fn flood_of_b(message: &str) -> Vec<u8> {
    let mut flood = Vec::new();
    let mut index = 0;
    while flood.len() < 2 * PENDING_BUDGET_BEFORE_THE_STORE_MOVED {
        flood.extend_from_slice(
            format!(
                "\x1b]7501;state=working:id=b:progress={}:msg={message}\x1b\\",
                index % 100
            )
            .as_bytes(),
        );
        index += 1;
    }
    flood.extend_from_slice(b"\x1b]7501;state=blocked:id=b:kind=question:msg=TGFzdA==\x1b\\");
    flood
}

#[test]
fn a_done_record_survives_a_flood_of_another_id_in_one_write() {
    let mut terminal = terminal(true);
    feed(&mut terminal, b"\x1b]7501;state=done:id=a\x1b\\");
    let message = "eHh4".repeat(500);

    let events = feed(&mut terminal, &flood_of_b(&message));

    let records = terminal.program_status();
    assert_eq!(
        records.get("a").map(|report| report.state),
        Some(ProgramStatusState::Done)
    );
    let b = records.get("b").expect("b holds its last report");
    assert_eq!(b.state, ProgramStatusState::Blocked);
    assert_eq!(b.kind, Some(ProgramStatusKind::Question));
    assert_eq!(b.message, "Last");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, BackendEvent::EffectsOverflow { .. })),
        "{events:?}"
    );
}

#[test]
fn a_full_reset_after_a_flood_removes_every_record() {
    let mut terminal = terminal(true);
    feed(&mut terminal, b"\x1b]7501;state=error:id=a\x1b\\");
    feed(&mut terminal, &flood_of_b(&"eHh4".repeat(500)));

    feed(&mut terminal, b"\x1bc");

    assert!(terminal.program_status().is_empty());
}
