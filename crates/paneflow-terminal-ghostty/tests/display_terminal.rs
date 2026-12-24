#![cfg(all(
    feature = "native",
    any(
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    )
))]

use paneflow_terminal_ghostty::{
    BackendEvent, ClipboardLocation, Color, DisplayTerminal, FocusEvent, Key, KeyAction, KeyInput,
    Modifiers, MouseAction, MouseButton, MouseInput, MouseShape, Overscan, OverscanRow,
    PasteRepresentation, Point, Rgb, SEARCH_CHUNK_CELLS, Scroll, SearchEngine, SearchResult,
    SelectionRange, SnapshotDecoder, SnapshotRestore, TerminalAppearance, WideCell, WindowSize,
};

#[allow(
    clippy::unwrap_used,
    reason = "test fixture search must fail immediately"
)]
fn search(terminal: &DisplayTerminal, query: &str) -> SearchResult {
    let mut engine = SearchEngine::new(query, false).unwrap();
    let mut next_row = 0;
    loop {
        let chunk = terminal.search_chunk(next_row, SEARCH_CHUNK_CELLS).unwrap();
        for line in chunk.lines {
            if !engine.push_line(line.line, &line.text, &line.char_to_column) {
                return engine.finish(false);
            }
        }
        if chunk.next_row >= chunk.total_rows {
            return engine.finish(false);
        }
        next_row = chunk.next_row;
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn paste_plain_text(terminal: &mut DisplayTerminal, data: &[u8]) -> Vec<u8> {
    let _ = terminal.drain_events();
    terminal
        .paste(
            &[PasteRepresentation {
                mime: "text/plain;charset=utf-8",
                data,
            }],
            ClipboardLocation::Standard,
            true,
        )
        .unwrap();
    let events = terminal.drain_events();
    assert!(
        events
            .iter()
            .all(|event| matches!(event, BackendEvent::WritePty(_))),
        "a paste must only write to the pty, got {events:?}"
    );
    events
        .into_iter()
        .filter_map(|event| match event {
            BackendEvent::WritePty(bytes) => Some(bytes),
            _ => None,
        })
        .flatten()
        .collect()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn terminal(cols: usize, rows: usize) -> DisplayTerminal {
    DisplayTerminal::new(
        WindowSize::new(cols, rows, 8, 16).unwrap(),
        10_000,
        TerminalAppearance::default(),
    )
    .unwrap()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn synchronized_output_tracks_the_dec_2026_bracket() {
    let mut terminal = terminal(16, 4);
    terminal.enable_render_hold().unwrap();
    assert!(
        !terminal.synchronized_output().unwrap(),
        "a fresh terminal is not mid-redraw"
    );
    assert!(terminal.render_hold().is_none());

    terminal.feed(b"\x1b[?2026h").unwrap();
    assert!(
        terminal.synchronized_output().unwrap(),
        "BSU must be observable, or the publish gate cannot suppress torn frames"
    );
    let hold = terminal.render_hold().unwrap();

    terminal.feed(b"redraw in progress").unwrap();
    assert!(terminal.synchronized_output().unwrap());
    terminal.feed(b"\x1b[?2026h").unwrap();
    assert_eq!(
        terminal.render_hold(),
        Some(hold),
        "a repeated BSU must not restart the hold"
    );

    terminal.feed(b"\x1b[?2026l").unwrap();
    assert!(
        !terminal.synchronized_output().unwrap(),
        "ESU must clear it"
    );
    assert!(terminal.render_hold().is_none(), "ESU must end the hold");
}

fn row_text(content: &paneflow_terminal_ghostty::Content, row: usize) -> String {
    content.cells[row * content.cols..(row + 1) * content.cols]
        .iter()
        .map(|cell| cell.character)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn a_render_hold_freezes_the_snapshot_on_the_frame_captured_when_it_began() {
    let mut terminal = terminal(20, 3);
    terminal.enable_render_hold().unwrap();
    terminal.snapshot().unwrap();

    terminal
        .feed(b"frame A\x1b[?2026h\x1b[H\x1b[2Jframe B\x1b[?2026l\x1b[?2026h\x1b[H\x1b[2Jframe C")
        .unwrap();
    let held = terminal.snapshot().unwrap();
    assert_eq!(row_text(&held, 0), "frame B");
    assert!(
        held.dirty_rows[0],
        "the captured frame must reach the mirror"
    );
    let again = terminal.snapshot().unwrap();
    assert_eq!(row_text(&again, 0), "frame B");
    assert!(again.dirty_rows.iter().all(|dirty| !dirty));

    let live = terminal.snapshot_live().unwrap();
    assert_eq!(row_text(&live, 0), "frame C");
    assert!(terminal.render_hold().is_some());

    let held_after_live = terminal.snapshot().unwrap();
    assert_eq!(
        row_text(&held_after_live, 0),
        "frame B",
        "a live publication must never overwrite the captured frame"
    );
    assert!(
        held_after_live.dirty_rows[0],
        "returning to the captured frame repaints the rows the live frame changed"
    );
    assert_eq!(row_text(&terminal.snapshot_live().unwrap(), 0), "frame C");
    assert_eq!(row_text(&terminal.snapshot().unwrap(), 0), "frame B");

    terminal.release_render_hold().unwrap();
    assert!(terminal.render_hold().is_none());
    assert!(!terminal.synchronized_output().unwrap());
    assert_eq!(row_text(&terminal.snapshot().unwrap(), 0), "frame C");
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn the_next_hold_captures_rows_a_live_publication_already_consumed() {
    let mut terminal = terminal(20, 3);
    terminal.enable_render_hold().unwrap();
    terminal.snapshot().unwrap();

    terminal
        .feed(b"frame A\x1b[?2026h\x1b[H\x1b[2Jframe B\x1b[?2026l\x1b[?2026h\x1b[H\x1b[2Jframe C")
        .unwrap();
    assert_eq!(row_text(&terminal.snapshot().unwrap(), 0), "frame B");
    assert_eq!(row_text(&terminal.snapshot_live().unwrap(), 0), "frame C");

    terminal.feed(b"\x1b[?2026l\x1b[?2026h").unwrap();
    let recaptured = terminal.snapshot().unwrap();
    assert!(terminal.render_hold().is_some());
    assert_eq!(
        row_text(&recaptured, 0),
        "frame C",
        "a capture after a live publication must not miss the rows that publication consumed"
    );
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn a_live_scroll_during_a_hold_keeps_the_captured_scrollbar() {
    let mut terminal = numbered_lines(10, 5, 50);
    terminal.enable_render_hold().unwrap();
    let before = terminal.snapshot().unwrap();
    assert_eq!(before.display_offset, 0);

    terminal.feed(b"\x1b[?2026h\x1b[Hhalf").unwrap();
    terminal.scroll(Scroll::Delta(10)).unwrap();
    let live = terminal.snapshot_live().unwrap();
    assert_eq!(live.display_offset, 10);

    let held = terminal.snapshot().unwrap();
    assert_eq!(held.display_offset, before.display_offset);
    assert_eq!(held.history_size, before.history_size);
    assert_eq!(row_text(&held, 0), row_text(&before, 0));
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn numbered_lines(cols: usize, rows: usize, lines: usize) -> DisplayTerminal {
    let mut terminal = terminal(cols, rows);
    for line in 0..lines {
        terminal
            .feed(format!("line {line:02}\r\n").as_bytes())
            .unwrap();
    }
    terminal
}

fn overscan_text(row: &OverscanRow) -> String {
    row.cells
        .iter()
        .map(|cell| cell.character)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn overscan_captures_one_row_on_each_side_of_a_scrolled_viewport() {
    let mut terminal = numbered_lines(10, 5, 50);
    terminal.scroll(Scroll::Delta(10)).unwrap();
    terminal.set_overscan(1, 1).unwrap();
    assert_eq!(
        terminal.overscan_request().unwrap(),
        Overscan { above: 1, below: 1 }
    );

    let before = terminal.snapshot().unwrap();
    assert_eq!(before.overscan, Overscan { above: 1, below: 1 });
    assert_eq!(before.cells.len(), 10 * 5, "the viewport stays 0..rows");
    assert_eq!(
        before
            .row_identities
            .iter()
            .map(|row| row.viewport_y)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4]
    );
    let top = row_text(&before, 0);
    let top_line: usize = top.trim_start_matches("line ").parse().unwrap();
    assert_eq!(before.overscan_rows.len(), 2, "{:?}", before.overscan_rows);
    let (above, below) = (&before.overscan_rows[0], &before.overscan_rows[1]);
    assert_eq!(above.identity.viewport_y, -1);
    assert_eq!(below.identity.viewport_y, 5);
    assert_eq!(overscan_text(above), format!("line {:02}", top_line - 1));
    assert_eq!(overscan_text(below), format!("line {:02}", top_line + 5));
    assert!(above.cells.iter().all(|cell| cell.point.line == -1));

    terminal.scroll(Scroll::Delta(1)).unwrap();
    let after = terminal.snapshot().unwrap();
    let captured = |content: &paneflow_terminal_ghostty::Content| {
        content
            .overscan_rows
            .iter()
            .map(|row| row.identity)
            .chain(content.row_identities.iter().copied())
            .collect::<Vec<_>>()
    };
    let after_rows = captured(&after);
    for old in captured(&before) {
        if old.viewport_y == 5 {
            continue;
        }
        let moved = after_rows
            .iter()
            .find(|row| row.id == old.id)
            .map(|row| row.viewport_y);
        assert_eq!(moved, Some(old.viewport_y + 1), "{old:?}");
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn a_viewport_at_the_bottom_captures_no_overscan_below() {
    let mut terminal = numbered_lines(10, 5, 50);
    terminal.set_overscan(1, 1).unwrap();

    let content = terminal.snapshot().unwrap();

    assert_eq!(content.overscan, Overscan { above: 1, below: 0 });
    assert_eq!(content.overscan_rows.len(), 1);
    assert_eq!(content.overscan_rows[0].identity.viewport_y, -1);
    assert_eq!(content.row_identities.len(), 5);
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn an_unbounded_overscan_request_is_refused() {
    let mut terminal = terminal(10, 5);
    assert!(terminal.set_overscan(u16::MAX, 0).is_err());
    assert_eq!(terminal.overscan_request().unwrap(), Overscan::default());
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn osc_22_sets_the_mouse_shape_until_the_next_request_or_a_reset() {
    let mut terminal = terminal(20, 3);
    assert_eq!(terminal.snapshot().unwrap().mouse_shape, MouseShape::Text);

    terminal.feed(b"\x1b]22;pointer\x1b\\").unwrap();
    assert_eq!(
        terminal.snapshot().unwrap().mouse_shape,
        MouseShape::Pointer
    );

    terminal.feed(b"\x1b]22;\x1b\\").unwrap();
    assert_eq!(terminal.snapshot().unwrap().mouse_shape, MouseShape::Text);

    terminal
        .feed(b"\x1b[?1049h\x1b]22;col-resize\x1b\\\x1b[?1049l\r\n$ ")
        .unwrap();
    assert_eq!(
        terminal.snapshot().unwrap().mouse_shape,
        MouseShape::ColResize,
        "the shape outlives the program until the next OSC 22"
    );

    terminal.feed(b"\x1bc").unwrap();
    assert_eq!(
        terminal.snapshot().unwrap().mouse_shape,
        MouseShape::ColResize,
        "upstream RIS keeps the mouse shape"
    );

    terminal.reset();
    assert_eq!(terminal.snapshot().unwrap().mouse_shape, MouseShape::Text);
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
#[test]
fn a_resize_a_program_reset_or_an_embedder_reset_ends_the_hold() {
    let mut terminal = terminal(20, 3);
    terminal.enable_render_hold().unwrap();

    terminal.feed(b"\x1b[?2026hpartial").unwrap();
    assert!(terminal.render_hold().is_some());
    terminal
        .resize(WindowSize::new(22, 4, 8, 16).unwrap())
        .unwrap();
    assert!(terminal.render_hold().is_none());
    assert_eq!(row_text(&terminal.snapshot().unwrap(), 0), "partial");

    terminal.feed(b"\x1b[?2026h").unwrap();
    assert!(terminal.render_hold().is_some());
    terminal.feed(b"\x1bcfresh").unwrap();
    assert!(terminal.render_hold().is_none());
    assert_eq!(row_text(&terminal.snapshot().unwrap(), 0), "fresh");

    terminal.feed(b"\x1b[?2026h").unwrap();
    terminal.reset();
    assert!(terminal.render_hold().is_none());
}

#[test]
fn feed_produces_owned_snapshot_and_ordered_effects() {
    let mut terminal = terminal(16, 4);
    terminal
        .feed(b"\x1b]0;owned title\x07\x07\x07\x1b[31mhello \x1b[0m")
        .unwrap();
    terminal.feed("中e\u{301}".as_bytes()).unwrap();
    terminal.feed(b"\x1b[6n").unwrap();

    let snapshot = terminal.snapshot().unwrap();
    assert_eq!(snapshot.cols, 16);
    assert_eq!(snapshot.rows, 4);
    assert!(
        snapshot
            .cells
            .iter()
            .any(|cell| cell.character == '中' && cell.wide == WideCell::Wide)
    );
    assert!(snapshot.cells.iter().any(|cell| {
        cell.character == 'e' && cell.zerowidth.as_deref() == Some(['\u{301}'].as_slice())
    }));
    assert!(snapshot.cells.iter().take(5).all(|cell| !cell.flags.bold()));

    let events = terminal.drain_events();
    assert!(matches!(events.first(), Some(BackendEvent::Title(title)) if title == "owned title"));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, BackendEvent::Bell))
            .count(),
        1,
        "two bells inside one bell interval ring once"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, BackendEvent::WritePty(bytes) if !bytes.is_empty()))
    );
}

#[test]
fn erased_cells_keep_the_active_rgb_background() {
    let mut terminal = terminal(8, 2);
    terminal.feed(b"\x1b[48;2;10;20;30m\x1b[2K").unwrap();

    let snapshot = terminal.snapshot().unwrap();
    assert!(snapshot.cells.iter().take(8).all(|cell| {
        cell.background
            == Color::Rgb(Rgb {
                r: 10,
                g: 20,
                b: 30,
            })
    }));
}

#[test]
fn encoders_follow_live_terminal_modes() {
    let mut terminal = terminal(80, 24);
    terminal
        .feed(b"\x1b[?1h\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h")
        .unwrap();
    let key = terminal
        .encode_key(&KeyInput {
            key: Key::Up,
            action: KeyAction::Press,
            modifiers: Modifiers::empty(),
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    assert_eq!(key, b"\x1bOA");
    assert_eq!(
        terminal.encode_focus(FocusEvent::Gained).unwrap(),
        b"\x1b[I"
    );
    assert_eq!(
        paste_plain_text(&mut terminal, b"safe"),
        b"\x1b[200~safe\x1b[201~"
    );
    terminal.feed(b"\x1b[?2004l").unwrap();
    assert_eq!(paste_plain_text(&mut terminal, b"one\ntwo"), b"one\rtwo");

    let mouse = terminal
        .encode_mouse(MouseInput {
            action: MouseAction::Press,
            button: Some(MouseButton::Left),
            modifiers: Modifiers::CONTROL,
            x: 8.0,
            y: 16.0,
            screen_width: 640,
            screen_height: 384,
            padding_top: 0,
            padding_bottom: 0,
            padding_left: 0,
            padding_right: 0,
            any_button_pressed: true,
        })
        .unwrap();
    assert!(mouse.starts_with(b"\x1b[<"));

    let wheel = terminal
        .encode_mouse(MouseInput {
            action: MouseAction::Press,
            button: Some(MouseButton::Four),
            modifiers: Modifiers::empty(),
            x: 8.0,
            y: 16.0,
            screen_width: 640,
            screen_height: 384,
            padding_top: 0,
            padding_bottom: 0,
            padding_left: 0,
            padding_right: 0,
            any_button_pressed: false,
        })
        .unwrap();
    assert!(wheel.starts_with(b"\x1b[<64;"));
}

#[test]
fn a_bracketed_paste_as_large_as_the_app_input_queue_streams_intact() {
    let mut terminal = terminal(80, 24);
    terminal.feed(b"\x1b[?2004h").unwrap();
    let _ = terminal.drain_events();
    let paste = vec![b'x'; 960 * 1024];

    let encoded = paste_plain_text(&mut terminal, &paste);

    assert!(encoded.starts_with(b"\x1b[200~"));
    assert!(encoded.ends_with(b"\x1b[201~"));
    assert_eq!(&encoded[6..encoded.len() - 6], paste.as_slice());
}

#[test]
fn keyboard_matrix_covers_modifiers_repeat_and_text() {
    let mut terminal = terminal(80, 24);
    let ctrl_a = terminal
        .encode_key(&KeyInput {
            key: Key::Character('a'),
            action: KeyAction::Press,
            modifiers: Modifiers::CONTROL,
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: Some('a'),
            composing: false,
        })
        .unwrap();
    assert_eq!(ctrl_a, b"\x01");

    let altgr = terminal
        .encode_key(&KeyInput {
            key: Key::Character('@'),
            action: KeyAction::Press,
            modifiers: Modifiers::CONTROL | Modifiers::ALT,
            consumed_modifiers: Modifiers::CONTROL | Modifiers::ALT,
            text: "@".into(),
            unshifted_codepoint: Some('0'),
            composing: false,
        })
        .unwrap();
    assert_eq!(altgr, b"@");

    let ime_commit = terminal
        .encode_key(&KeyInput {
            key: Key::Unidentified,
            action: KeyAction::Press,
            modifiers: Modifiers::empty(),
            consumed_modifiers: Modifiers::empty(),
            text: "日本語".into(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    assert_eq!(ime_commit, "日本語".as_bytes());

    terminal.feed(b"\x1b[>3u").unwrap();
    let press = terminal
        .encode_key(&KeyInput {
            key: Key::Function(5),
            action: KeyAction::Press,
            modifiers: Modifiers::SHIFT | Modifiers::CONTROL,
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    let repeat = terminal
        .encode_key(&KeyInput {
            key: Key::Function(5),
            action: KeyAction::Repeat,
            modifiers: Modifiers::SHIFT | Modifiers::CONTROL,
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    let release = terminal
        .encode_key(&KeyInput {
            key: Key::Function(5),
            action: KeyAction::Release,
            modifiers: Modifiers::SHIFT | Modifiers::CONTROL,
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    assert!(!press.is_empty());
    assert_ne!(repeat, press);
    assert_ne!(release, press);
    assert_ne!(repeat, release);
}

#[test]
fn search_selection_links_and_scrollback_use_fresh_owned_data() {
    let mut terminal = terminal(24, 5);
    assert_eq!(terminal.extract_scrollback().unwrap(), None);
    terminal.feed(b"first\r\nsecond\r\n").unwrap();
    terminal
        .feed(b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\")
        .unwrap();

    let found = search(&terminal, "SECOND");
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].start, Point::new(1, 0));

    terminal
        .set_selection(SelectionRange {
            start: Point::new(0, 0),
            end: Point::new(0, 4),
            rectangle: false,
        })
        .unwrap();
    assert_eq!(terminal.selection_text().unwrap().as_deref(), Some("first"));
    terminal.clear_selection().unwrap();

    assert_eq!(
        terminal
            .hyperlink_at(Point::new(2, 0))
            .unwrap()
            .map(|link| link.uri),
        Some("https://example.com".into())
    );

    terminal
        .feed(b"\r\nthird\r\nfourth\r\nfifth\r\nsixth")
        .unwrap();
    let scrollback = terminal.extract_scrollback().unwrap().unwrap();
    assert!(scrollback.contains("first"));
    assert!(scrollback.contains("second"));
    assert!(!scrollback.contains("fifth"));
    assert!(!scrollback.contains("sixth"));
}

#[test]
fn batched_line_texts_read_matches_from_real_history() {
    let mut terminal = terminal(32, 2);
    terminal
        .feed("EP003-HISTORY-é\r\nviewport-one\r\nviewport-two\r\nviewport-three".as_bytes())
        .unwrap();

    let found = search(&terminal, "EP003-HISTORY-é");
    let rows: Vec<i32> = found.matches.iter().map(|found| found.start.line).collect();
    assert_eq!(rows.len(), 1);
    assert!(rows[0] < 0, "fixture marker must be in real history");

    let lines = terminal.line_texts(&rows).unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].0, rows[0]);
    assert_eq!(lines[0].1.trim_end(), "EP003-HISTORY-é");
}

#[test]
fn search_chunks_never_copy_a_partial_or_over_budget_row() {
    let mut terminal = terminal(32, 2);
    terminal
        .feed(b"history-one\r\nhistory-two\r\nviewport-one\r\nviewport-two")
        .unwrap();

    let below_one_row = terminal.search_chunk(0, 31).unwrap();
    assert!(below_one_row.lines.is_empty());
    assert_eq!(below_one_row.next_row, 0);
    assert!(below_one_row.total_rows > 0);

    let one_row = terminal.search_chunk(0, 32).unwrap();
    assert_eq!(one_row.lines.len(), 1);
    assert_eq!(one_row.next_row, 1);
    assert_eq!(one_row.cols, 32);
}

#[test]
fn positive_scroll_delta_moves_into_history() {
    let mut terminal = terminal(5, 2);
    terminal
        .feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix")
        .unwrap();
    assert!(
        !terminal
            .snapshot()
            .unwrap()
            .cells
            .iter()
            .any(|cell| cell.character == 'h')
    );

    terminal.scroll(Scroll::Delta(3)).unwrap();
    assert!(
        terminal
            .snapshot()
            .unwrap()
            .cells
            .iter()
            .any(|cell| cell.character == 'h')
    );

    terminal.scroll(Scroll::Delta(-3)).unwrap();
    assert!(
        !terminal
            .snapshot()
            .unwrap()
            .cells
            .iter()
            .any(|cell| cell.character == 'h')
    );
}

#[test]
fn absolute_scroll_rows_rebase_on_the_live_viewport() {
    let mut terminal = terminal(5, 2);
    terminal.feed(b"hello\x1bD\x1bD\x1bD").unwrap();
    let history_size = terminal.snapshot().unwrap().history_size;
    assert!(history_size >= 2, "fixture needs at least two history rows");

    for row in [0, 1, history_size] {
        terminal.scroll_to_viewport_row(row).unwrap();
    }
    assert_eq!(terminal.snapshot().unwrap().display_offset, 0);

    terminal.scroll_to_viewport_row(1).unwrap();
    terminal.feed(b"\r\nnew").unwrap();
    terminal.scroll_to_viewport_row(1).unwrap();
    let snapshot = terminal.snapshot().unwrap();
    assert_eq!(snapshot.display_offset + 1, snapshot.history_size);

    terminal.scroll_to_viewport_row(usize::MAX).unwrap();
    assert_eq!(terminal.snapshot().unwrap().display_offset, 0);
    terminal.scroll_to_viewport_row(0).unwrap();
    let snapshot = terminal.snapshot().unwrap();
    assert_eq!(snapshot.display_offset, snapshot.history_size);
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn terminal_with_wrapped_scrollback(prompt_redraw: bool) -> DisplayTerminal {
    let mut terminal = terminal(140, 49);
    let prompt_start = if prompt_redraw {
        b"\x1b]133;A;redraw=1\x07".as_slice()
    } else {
        b"\x1b]133;A;redraw=0\x07".as_slice()
    };
    terminal
        .feed(prompt_start)
        .and_then(|()| terminal.feed(b"prompt> \x1b]133;B\x07codex\r\n\x1b]133;C\x07"))
        .unwrap();
    for index in 0..370 {
        let line = format!("{index:04}{}\r\n", "x".repeat(136));
        terminal.feed(line.as_bytes()).unwrap();
    }
    terminal
        .feed(b"\x1b]133;D;0\x07")
        .and_then(|()| terminal.feed(prompt_start))
        .and_then(|()| terminal.feed(b"prompt> "))
        .unwrap();
    terminal
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture assertion must fail immediately"
)]
fn visible_non_blank(terminal: &mut DisplayTerminal) -> (usize, usize) {
    let snapshot = terminal.snapshot().unwrap();
    let non_blank = snapshot
        .cells
        .iter()
        .filter(|cell| !cell.character.is_whitespace())
        .count();
    (non_blank, snapshot.history_size)
}

#[test]
fn shrinking_wrapped_output_without_prompt_redraw_preserves_the_viewport() {
    let mut terminal = terminal_with_wrapped_scrollback(false);
    let (before_non_blank, before_history) = visible_non_blank(&mut terminal);
    assert!(before_history > 300, "fixture needs real scrollback");
    assert!(before_non_blank > 1_000, "fixture needs visible output");

    terminal
        .resize(WindowSize::new(139, 48, 8, 16).unwrap())
        .unwrap();

    let (after_non_blank, after_history) = visible_non_blank(&mut terminal);
    assert!(
        after_non_blank > 1_000,
        "shrink emptied the viewport: before={before_non_blank}, after={after_non_blank}, history={before_history} -> {after_history}",
    );
}

#[test]
fn shrinking_wrapped_output_with_prompt_redraw_preserves_the_viewport() {
    let mut terminal = terminal_with_wrapped_scrollback(true);
    let (before_non_blank, before_history) = visible_non_blank(&mut terminal);
    assert!(before_history > 300, "fixture needs real scrollback");
    assert!(before_non_blank > 1_000, "fixture needs visible output");

    terminal
        .resize(WindowSize::new(139, 48, 8, 16).unwrap())
        .unwrap();

    let (after_non_blank, after_history) = visible_non_blank(&mut terminal);
    assert!(
        after_non_blank > 1_000,
        "shrink emptied the viewport: before={before_non_blank}, after={after_non_blank}, history={before_history} -> {after_history}",
    );
}

#[test]
fn restore_neutralizes_live_control_sequences() {
    let mut terminal = terminal(40, 4);
    terminal
        .restore_scrollback("safe\u{1b}]0;spoof\u{7}\n\u{9b}31mplain")
        .unwrap();
    let events = terminal.drain_events();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, BackendEvent::Title(_)))
    );
    assert!(search(&terminal, "spoof").matches.len() == 1);
    assert!(search(&terminal, "plain").matches.len() == 1);
}

#[test]
fn dimensions_reject_zero_and_values_above_u16() {
    assert!(WindowSize::new(0, 24, 8, 16).is_err());
    assert!(WindowSize::new(80, 0, 8, 16).is_err());
    assert!(WindowSize::new(usize::from(u16::MAX) + 1, 24, 8, 16).is_err());
}

#[test]
fn the_headless_contract_survives_malformed_input() {
    let size = WindowSize::new(40, 6, 8, 16).unwrap();
    assert!(DisplayTerminal::new(size, usize::MAX, TerminalAppearance::default()).is_err());

    let mut terminal = DisplayTerminal::new(size, 2_000, TerminalAppearance::default()).unwrap();
    terminal.feed(b"\x1b]52;c;@@@\x07\xff").unwrap();
    terminal
        .feed(b"\x1b[?1049h\x1b[2J\x1b[H\x1b[48;5;42mWIN-00-\xce\xa9")
        .unwrap();
    terminal
        .resize(WindowSize::new(41, 7, 8, 16).unwrap())
        .unwrap();

    let snapshot = terminal.snapshot().unwrap();
    assert_eq!((snapshot.cols, snapshot.rows), (41, 7));
    assert!(snapshot.cells.iter().any(|cell| cell.character == 'Ω'));
    assert!(
        snapshot
            .cells
            .iter()
            .any(|cell| cell.background == Color::Palette(42))
    );
    assert!(terminal.modes().unwrap().alternate_screen);

    let encoded = terminal
        .encode_key(&KeyInput {
            key: Key::Enter,
            action: KeyAction::Press,
            modifiers: Modifiers::empty(),
            consumed_modifiers: Modifiers::empty(),
            text: String::new(),
            unshifted_codepoint: None,
            composing: false,
        })
        .unwrap();
    assert_eq!(encoded, b"\r");
}

#[test]
fn memory_usage_grows_with_ten_thousand_lines_of_output() {
    let fresh = terminal(80, 24);
    let fresh_usage = fresh.memory_usage().unwrap();

    let mut written = terminal(80, 24);
    let mut output = Vec::new();
    for line in 0..10_000 {
        output.extend_from_slice(
            format!("line {line:05} of the memory usage fixture\r\n").as_bytes(),
        );
    }
    written.feed(&output).unwrap();
    let written_usage = written.memory_usage().unwrap();

    assert!(
        written_usage.primary_resident_bytes > fresh_usage.primary_resident_bytes,
        "{fresh_usage:?} -> {written_usage:?}"
    );
    assert!(written_usage.primary_pages > fresh_usage.primary_pages);
    for usage in [fresh_usage, written_usage] {
        assert!(usage.primary_virtual_bytes >= usage.primary_resident_bytes);
        assert!(usage.alternate_virtual_bytes >= usage.alternate_resident_bytes);
    }
}

const RESTORED_HISTORY_LINES: usize = 50_000;

const READ_BACK_HISTORY_LINES: usize = 5_000;

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn long_history_snapshot(lines: usize) -> Vec<u8> {
    let mut source = DisplayTerminal::new(
        WindowSize::new(80, 24, 8, 16).unwrap(),
        lines + 1_000,
        TerminalAppearance::default(),
    )
    .unwrap();
    source.set_scrollback_max_bytes(None).unwrap();
    let mut output = Vec::new();
    for line in 0..lines {
        output.extend_from_slice(
            format!(
                "history {line:05} \x1b[3{}mrestored\x1b[0m output\r\n",
                line % 8
            )
            .as_bytes(),
        );
    }
    source.feed(&output).unwrap();
    source.encode_snapshot().unwrap()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture setup must fail immediately"
)]
fn restore_history(snapshot: &[u8], compress: bool, lines: usize) -> DisplayTerminal {
    let mut decoder = SnapshotDecoder::from_bytes(snapshot).unwrap();
    decoder.set_compress_history(compress).unwrap();
    decoder
        .decode(SnapshotRestore {
            cell_width: 8,
            cell_height: 16,
            max_scrollback: Some(lines + 1_000),
            appearance: TerminalAppearance::default(),
        })
        .unwrap();
    decoder.into_terminal().unwrap()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture reads must fail immediately"
)]
fn every_line(terminal: &DisplayTerminal) -> Vec<String> {
    let mut lines = Vec::new();
    let mut next_row = 0;
    loop {
        let chunk = terminal.search_chunk(next_row, SEARCH_CHUNK_CELLS).unwrap();
        lines.extend(chunk.lines.into_iter().map(|line| line.text));
        if chunk.next_row >= chunk.total_rows {
            return lines;
        }
        next_row = chunk.next_row;
    }
}

#[test]
fn a_compressed_restore_of_fifty_thousand_lines_holds_less_resident_memory() {
    let snapshot = long_history_snapshot(RESTORED_HISTORY_LINES);
    let plain = restore_history(&snapshot, false, RESTORED_HISTORY_LINES)
        .memory_usage()
        .unwrap();
    let compressed = restore_history(&snapshot, true, RESTORED_HISTORY_LINES)
        .memory_usage()
        .unwrap();
    println!(
        "history compression: lines={RESTORED_HISTORY_LINES} snapshot_bytes={} supported={} \
         plain_resident={} compressed_resident={} plain_virtual={} compressed_virtual={} \
         compressed_pages={}/{} compressed_bytes={}",
        snapshot.len(),
        compressed.compression_supported,
        plain.primary_resident_bytes,
        compressed.primary_resident_bytes,
        plain.primary_virtual_bytes,
        compressed.primary_virtual_bytes,
        compressed.primary_compressed_pages,
        compressed.primary_pages,
        compressed.primary_compressed_bytes,
    );
    assert_eq!(
        plain.compression_supported,
        compressed.compression_supported
    );
    assert_eq!(plain.primary_compressed_pages, 0);
    if compressed.compression_supported {
        assert!(compressed.primary_compressed_pages > 0);
        assert!(compressed.primary_resident_bytes < plain.primary_resident_bytes);
    } else {
        assert_eq!(compressed, plain);
    }
}

#[test]
fn compressed_history_reads_back_identical_when_scrolled_and_searched() {
    let snapshot = long_history_snapshot(READ_BACK_HISTORY_LINES);
    let mut plain = restore_history(&snapshot, false, READ_BACK_HISTORY_LINES);
    let mut compressed = restore_history(&snapshot, true, READ_BACK_HISTORY_LINES);
    let usage = compressed.memory_usage().unwrap();
    if usage.compression_supported {
        assert!(
            usage.primary_compressed_pages > 0,
            "{READ_BACK_HISTORY_LINES} lines must compress at least one page, or the read-back proves nothing"
        );
    }

    for terminal in [&mut plain, &mut compressed] {
        terminal.scroll(Scroll::Delta(i32::MAX)).unwrap();
    }
    let plain_top = plain.snapshot().unwrap();
    let compressed_top = compressed.snapshot().unwrap();
    assert!(plain_top.history_size >= READ_BACK_HISTORY_LINES - 24);
    assert!(plain_top.display_offset > 0);
    assert!(
        plain_top
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect::<String>()
            .contains("history 00000")
    );
    assert_eq!(compressed_top, plain_top);

    assert_eq!(
        search(&compressed, "history 0123"),
        search(&plain, "history 0123")
    );
    assert_eq!(search(&plain, "history 0123").matches.len(), 10);
    assert_eq!(every_line(&compressed), every_line(&plain));
}
