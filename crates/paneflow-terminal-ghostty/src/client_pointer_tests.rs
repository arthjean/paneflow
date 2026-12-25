use super::*;
use crate::{TerminalAppearance, WindowSize};

const CELL: (u16, u16) = (10, 20);

fn terminal(cols: usize, rows: usize, output: &[u8]) -> DisplayTerminal {
    let size = WindowSize::new(cols, rows, 10, 20).expect("valid terminal size");
    let mut terminal = DisplayTerminal::new(size, 100, TerminalAppearance::default())
        .expect("terminal must initialize");
    terminal.feed(output).expect("output must parse");
    terminal
}

struct Mouse {
    client: &'static str,
    modifiers: Modifiers,
    clicks: Option<u32>,
    at: Instant,
}

impl Mouse {
    fn of(client: &'static str) -> Self {
        Self {
            client,
            modifiers: Modifiers::empty(),
            clicks: None,
            at: Instant::now(),
        }
    }

    fn holding(modifiers: Modifiers) -> Self {
        Self {
            modifiers,
            ..Self::of("a")
        }
    }

    fn sends(
        &self,
        terminal: &mut DisplayTerminal,
        action: MouseAction,
        (row, column): (u16, f32),
    ) -> PointerOutcome {
        terminal
            .client_pointer(&ClientPointer {
                client: self.client,
                action,
                button: (action != MouseAction::Motion).then_some(MouseButton::Left),
                left_held: action != MouseAction::Release,
                modifiers: self.modifiers,
                x: column * f32::from(CELL.0),
                y: f32::from(row * CELL.1) + 5.0,
                cell_width: CELL.0,
                cell_height: CELL.1,
                click_count: self.clicks,
                at: self.at,
            })
            .expect("the engine takes the event")
    }

    fn press(&self, terminal: &mut DisplayTerminal, at: (u16, f32)) -> PointerOutcome {
        self.sends(terminal, MouseAction::Press, at)
    }

    fn drag(&self, terminal: &mut DisplayTerminal, at: (u16, f32)) -> PointerOutcome {
        self.sends(terminal, MouseAction::Motion, at)
    }

    fn release(&self, terminal: &mut DisplayTerminal, at: (u16, f32)) -> PointerOutcome {
        self.sends(terminal, MouseAction::Release, at)
    }

    fn click(&self, terminal: &mut DisplayTerminal, at: (u16, f32)) -> PointerOutcome {
        self.press(terminal, at);
        self.release(terminal, at)
    }
}

fn selected(text: &str) -> PointerOutcome {
    PointerOutcome::Selected(SelectedText {
        text: Some(text.into()),
        bytes: text.len(),
    })
}

#[test]
fn a_drag_selects_the_cells_it_covers_and_leaves_no_selection_in_the_terminal() {
    let mut terminal = terminal(20, 3, b"hello world");
    let mouse = Mouse::of("a");
    assert_eq!(
        mouse.press(&mut terminal, (0, 0.1)),
        PointerOutcome::Taken
    );
    mouse.drag(&mut terminal, (0, 4.9));
    assert_eq!(mouse.release(&mut terminal, (0, 4.9)), selected("hello"));
    assert_eq!(terminal.selection_range().expect("selection"), None);
}

#[test]
fn a_release_on_another_cell_ends_the_drag_there() {
    let mut terminal = terminal(20, 3, b"hello world");
    let mouse = Mouse::of("a");
    mouse.press(&mut terminal, (0, 6.1));
    assert_eq!(mouse.release(&mut terminal, (0, 10.9)), selected("world"));
}

#[test]
fn two_and_three_quick_clicks_select_a_word_and_a_line() {
    let mut terminal = terminal(20, 3, b"alpha beta");
    let start = Instant::now();
    let click = |terminal: &mut DisplayTerminal, after: u64| {
        let mouse = Mouse {
            at: start + Duration::from_millis(after),
            ..Mouse::of("a")
        };
        mouse.click(terminal, (0, 7.2))
    };
    assert_eq!(click(&mut terminal, 0), PointerOutcome::Taken);
    assert_eq!(click(&mut terminal, 200), selected("beta"));
    assert_eq!(click(&mut terminal, 400), selected("alpha beta"));
    assert_eq!(click(&mut terminal, 600), selected("alpha beta"));
    assert_eq!(click(&mut terminal, 2_000), PointerOutcome::Taken);
}

#[test]
fn the_count_of_the_client_wins_over_the_time_between_presses() {
    let mut terminal = terminal(20, 3, b"alpha beta");
    let twice = Mouse {
        clicks: Some(2),
        ..Mouse::of("a")
    };
    assert_eq!(twice.click(&mut terminal, (0, 1.0)), selected("alpha"));
    let once = Mouse {
        clicks: Some(1),
        ..Mouse::of("a")
    };
    assert_eq!(once.click(&mut terminal, (0, 1.0)), PointerOutcome::Taken);
}

#[test]
fn alt_during_the_drag_selects_a_rectangle() {
    let mut terminal = terminal(10, 3, b"abcdef\r\nghijkl\r\nmnopqr");
    let mouse = Mouse::holding(Modifiers::ALT);
    mouse.press(&mut terminal, (0, 1.1));
    mouse.drag(&mut terminal, (2, 2.9));
    assert_eq!(
        mouse.release(&mut terminal, (2, 2.9)),
        selected("bc\nhi\nno")
    );
}

#[test]
fn a_wrapped_line_is_copied_as_one_line() {
    let mut terminal = terminal(5, 4, b"abcdefgh\r\nnext");
    let mouse = Mouse::of("a");
    mouse.press(&mut terminal, (0, 2.1));
    mouse.drag(&mut terminal, (1, 2.9));
    assert_eq!(mouse.release(&mut terminal, (1, 2.9)), selected("cdefgh"));
    let line = Mouse {
        clicks: Some(3),
        ..Mouse::of("a")
    };
    assert_eq!(line.click(&mut terminal, (1, 0.5)), selected("abcdefgh"));
}

#[test]
fn the_program_gets_the_mouse_it_asked_for_unless_shift_is_held() {
    let mut terminal = terminal(20, 3, b"\x1b[?1000h\x1b[?1006hhello world");
    let plain = Mouse::of("a");
    for outcome in [
        plain.press(&mut terminal, (0, 0.1)),
        plain.drag(&mut terminal, (0, 4.9)),
        plain.release(&mut terminal, (0, 4.9)),
    ] {
        assert_eq!(outcome, PointerOutcome::LeftToTheProgram);
    }
    let shifted = Mouse::holding(Modifiers::SHIFT);
    shifted.press(&mut terminal, (0, 0.1));
    plain.drag(&mut terminal, (0, 4.9));
    assert_eq!(plain.release(&mut terminal, (0, 4.9)), selected("hello"));
}

#[test]
fn two_clients_select_at_once_without_seeing_each_other() {
    let mut terminal = terminal(20, 3, b"alpha beta");
    let (one, two) = (Mouse::of("one"), Mouse::of("two"));
    one.press(&mut terminal, (0, 0.1));
    two.press(&mut terminal, (0, 6.1));
    one.drag(&mut terminal, (0, 4.9));
    two.drag(&mut terminal, (0, 9.9));
    assert_eq!(one.release(&mut terminal, (0, 4.9)), selected("alpha"));
    assert_eq!(two.release(&mut terminal, (0, 9.9)), selected("beta"));
}

#[test]
fn a_word_stays_selected_while_output_scrolls_it_away() {
    let mut terminal = terminal(20, 3, b"alpha beta\r\n");
    let mouse = Mouse {
        clicks: Some(2),
        ..Mouse::of("a")
    };
    mouse.press(&mut terminal, (0, 7.0));
    terminal.feed(b"1\r\n2\r\n3\r\n4\r\n").expect("output");
    assert_eq!(mouse.release(&mut terminal, (0, 7.0)), selected("beta"));
}

#[test]
fn a_gesture_does_not_outlive_the_screen_it_started_on() {
    for change in [
        b"\x1b[?1049hother screen".as_slice(),
        b"\x1bcafter a reset".as_slice(),
    ] {
        let mut terminal = terminal(20, 3, b"alpha beta");
        let mouse = Mouse::of("a");
        mouse.press(&mut terminal, (0, 0.1));
        mouse.drag(&mut terminal, (0, 4.9));
        terminal.feed(change).expect("output");
        let outcome = mouse.release(&mut terminal, (0, 4.9));
        assert!(
            !matches!(&outcome, PointerOutcome::Selected(told) if told.text.as_deref() == Some("alpha")),
            "{outcome:?}"
        );
    }
}

#[test]
fn a_click_on_a_link_gives_the_address_as_the_program_wrote_it() {
    let output = b"\x1b]8;;file:///tmp/a%20b\x1b\\name\x1b]8;;\x1b\\ see https://a.b/c.";
    let mut terminal = terminal(40, 3, output);
    let mouse = Mouse {
        clicks: Some(1),
        ..Mouse::of("a")
    };
    let clicked = |uri: &str| PointerOutcome::Clicked(uri.into());
    assert_eq!(
        mouse.click(&mut terminal, (0, 1.5)),
        clicked("file:///tmp/a%20b")
    );
    assert_eq!(
        mouse.click(&mut terminal, (0, 12.5)),
        clicked("https://a.b/c")
    );
    assert_eq!(mouse.click(&mut terminal, (0, 6.5)), PointerOutcome::Taken);
    mouse.press(&mut terminal, (0, 1.5));
    assert_eq!(
        mouse.release(&mut terminal, (2, 1.5)),
        selected("ame see https://a.b/c.")
    );
}

#[test]
fn a_selection_over_the_limit_gives_its_size_alone() {
    let size = WindowSize::new(1_000, 500, 10, 20).expect("valid terminal size");
    let mut terminal = DisplayTerminal::new(size, 100, TerminalAppearance::default())
        .expect("terminal must initialize");
    terminal.feed(&b"x".repeat(450_000)).expect("output");
    let mouse = Mouse::of("a");
    mouse.press(&mut terminal, (0, 0.1));
    assert_eq!(
        mouse.release(&mut terminal, (449, 999.9)),
        PointerOutcome::Selected(SelectedText {
            text: None,
            bytes: 450_000
        })
    );
}

#[test]
fn motion_without_the_left_button_ends_a_gesture_whose_release_was_lost() {
    let mut terminal = terminal(20, 3, b"hello world");
    let mouse = Mouse::of("a");
    mouse.press(&mut terminal, (0, 0.1));
    let hover = ClientPointer {
        client: "a",
        action: MouseAction::Motion,
        button: None,
        left_held: false,
        modifiers: Modifiers::empty(),
        x: 45.0,
        y: 5.0,
        cell_width: CELL.0,
        cell_height: CELL.1,
        click_count: None,
        at: mouse.at,
    };
    for event in [hover, ClientPointer { action: MouseAction::Release, button: Some(MouseButton::Left), ..hover }] {
        assert_eq!(
            terminal.client_pointer(&event).expect("event"),
            PointerOutcome::LeftToTheProgram
        );
    }
}

#[test]
fn the_oldest_client_is_forgotten_past_the_limit() {
    let mut hands = ClientHands::default();
    for index in 0..MAX_CLIENTS + 3 {
        let mut hand = hands.take(&index.to_string());
        hand.press = Some(Press {
            at: Instant::now(),
            x: 0.0,
            y: 0.0,
            count: 1,
        });
        hands.give_back(hand);
    }
    assert_eq!(hands.hands.len(), MAX_CLIENTS);
    assert!(hands.take("0").press.is_none());
    assert!(hands.take("18").press.is_some());
}
