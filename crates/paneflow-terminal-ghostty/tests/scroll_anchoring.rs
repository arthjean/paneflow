#![cfg(all(
    feature = "native",
    any(
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    )
))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_terminal_ghostty::{Content, DisplayTerminal, Scroll, TerminalAppearance, WindowSize};

const ROWS: usize = 5;
const SMALL_SCROLLBACK: usize = 100;
const PAGE_OF_ABOUT_NINETY_ROWS: usize = 500;

fn terminal(cols: usize, max_scrollback: usize) -> DisplayTerminal {
    DisplayTerminal::new(
        WindowSize::new(cols, ROWS, 8, 16).unwrap(),
        max_scrollback,
        TerminalAppearance::default(),
    )
    .unwrap()
}

fn feed_line(terminal: &mut DisplayTerminal, number: usize) {
    terminal
        .feed(format!("line {number:05}\r\n").as_bytes())
        .unwrap();
}

fn top_row(content: &Content) -> String {
    content.cells[..content.cols]
        .iter()
        .map(|cell| cell.character)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn rows_from_the_top(content: &Content) -> usize {
    content.history_size - content.display_offset
}

#[test]
fn output_below_a_scrolled_up_viewport_keeps_the_same_text_on_its_top_row() {
    let mut terminal = terminal(20, 10_000);
    for number in 0..50 {
        feed_line(&mut terminal, number);
    }
    terminal.scroll(Scroll::Delta(10)).unwrap();
    let before = terminal.snapshot().unwrap();
    assert_eq!(top_row(&before), "line 00036");

    for number in 50..57 {
        feed_line(&mut terminal, number);
    }
    let after = terminal.snapshot().unwrap();

    assert_eq!(top_row(&after), "line 00036");
    assert_eq!(after.display_offset, before.display_offset + 7);
    assert_eq!(after.history_size, before.history_size + 7);
    assert_eq!(rows_from_the_top(&after), rows_from_the_top(&before));
}

#[test]
fn eviction_above_a_scrolled_up_viewport_keeps_its_top_row_and_drops_its_rows_from_the_top() {
    let mut terminal = terminal(PAGE_OF_ABOUT_NINETY_ROWS, SMALL_SCROLLBACK);
    let mut number = 0;
    while terminal.snapshot().unwrap().history_size < SMALL_SCROLLBACK {
        feed_line(&mut terminal, number);
        number += 1;
    }
    terminal.scroll(Scroll::Delta(3)).unwrap();
    let before = terminal.snapshot().unwrap();
    assert_eq!(before.display_offset, 3);
    let text = top_row(&before);

    feed_line(&mut terminal, number);
    let after = terminal.snapshot().unwrap();

    assert!(
        after.history_size < before.history_size,
        "the line must evict history: {} then {}",
        before.history_size,
        after.history_size
    );
    let evicted = before.history_size + 1 - after.history_size;
    assert!(evicted > 1, "eviction drops a whole page, got {evicted}");
    assert_eq!(top_row(&after), text);
    assert_eq!(after.display_offset, before.display_offset + 1);
    assert_eq!(
        rows_from_the_top(&after),
        rows_from_the_top(&before) - evicted
    );
}

#[test]
fn evicting_the_oldest_line_under_the_viewport_lands_on_the_new_oldest_line() {
    let mut terminal = terminal(20, SMALL_SCROLLBACK);
    for number in 0..2000 {
        feed_line(&mut terminal, number);
    }
    let history = terminal.snapshot().unwrap().history_size;
    terminal
        .scroll(Scroll::Delta(i32::try_from(history).unwrap()))
        .unwrap();
    let before = terminal.snapshot().unwrap();
    assert_eq!(before.display_offset, before.history_size);

    let mut last = 2000;
    let after = loop {
        feed_line(&mut terminal, last);
        let content = terminal.snapshot().unwrap();
        if content.history_size < before.history_size + (last - 1999) {
            break content;
        }
        last += 1;
        assert!(last < 20_000, "the scrollback never evicted");
    };

    assert_eq!(after.display_offset, after.history_size);
    let oldest = last - (after.history_size + ROWS - 2);
    assert_eq!(top_row(&after), format!("line {oldest:05}"));
}
