use paneflow_terminal_ghostty::{
    Cell, DisplayTerminal, FocusEvent, KeyAction, KeyInput, TerminalAppearance, WindowSize,
};
use ratatui_core::style::{Color, Style};
use ratatui_core::text::Line;

use super::*;

const TEXTS: [&str; 30] = [
    "plain",
    "हिन्दी में लिखा",
    "क्षत्रिय ज्ञान",
    "العربية لا إله",
    "ｶﾞｷﾞｸﾞ ﾊﾟﾋﾟ",
    "ﾞﾟ",
    "日本語",
    "👩‍💻 👨‍👩‍👧",
    "🇫🇷🇩🇪🇫",
    "e\u{301}a\u{308}",
    "❤\u{fe0f} ☎\u{fe0f} #\u{fe0f}\u{20e3}",
    "한국어 \u{1100}\u{1161}\u{11a8}",
    "ไทย กำลัง",
    "မြန်မာ",
    "তুমি বাংলা",
    "│ box ─",
    "a\u{200d}b",
    "\u{200b}zero",
    "தமிழ் க்ஷ",
    "👍🏽 ok",
    " ",
    "·",
    "ﷺ",
    "x\u{0600}y",
    "①②",
    "\u{ad}soft",
    "\u{2060}\u{103b}",
    "\u{202d}\u{302e}",
    "a\u{2060}\u{103b}b",
    "\u{200b}\u{301}x",
];

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(sides).unwrap()).unwrap()
    }
}

struct Texts(Vec<(u16, u16, &'static str, u8)>);

impl Texts {
    fn thrown(dice: &mut Dice, size: ScreenSize) -> Self {
        let count = 4 + dice.roll(10);
        Self(
            (0..count)
                .map(|_| {
                    (
                        u16::try_from(dice.roll(usize::from(size.cols))).unwrap(),
                        u16::try_from(dice.roll(usize::from(size.rows))).unwrap(),
                        TEXTS[dice.roll(TEXTS.len())],
                        u8::try_from(dice.roll(4)).unwrap(),
                    )
                })
                .collect(),
        )
    }
}

impl Drawing for Texts {
    fn title(&self) -> String {
        "texts".into()
    }

    fn draw(&mut self, page: &mut Page<'_>) {
        for (column, row, text, shade) in &self.0 {
            let area = Rect::new(*column, *row, page.area().width - column, 1);
            page.render(
                Line::styled(*text, Style::new().bg(Color::Indexed(*shade))),
                area,
            );
        }
    }

    fn event(&mut self, _: Event) -> Flow {
        Flow::Ignore
    }
}

fn size(cols: u16, rows: u16) -> ScreenSize {
    ScreenSize {
        cols,
        rows,
        cell: paneflow_host::CellSize {
            width: 8,
            height: 16,
        },
    }
}

fn engine(size: ScreenSize) -> DisplayTerminal {
    DisplayTerminal::new(
        WindowSize::new(usize::from(size.cols), usize::from(size.rows), 8, 16).unwrap(),
        0,
        TerminalAppearance::default(),
    )
    .unwrap()
}

fn cells(terminal: &mut DisplayTerminal) -> Vec<Cell> {
    terminal.snapshot().unwrap().cells.to_vec()
}

fn row_text(cells: &[Cell], size: ScreenSize, row: usize) -> String {
    let cols = usize::from(size.cols);
    cells[row * cols..(row + 1) * cols]
        .iter()
        .flat_map(|cell| {
            std::iter::once(cell.character).chain(cell.zerowidth.iter().flatten().copied())
        })
        .collect()
}

#[test]
fn a_partial_redraw_leaves_the_screen_a_whole_one_gives() {
    let size = size(24, 6);
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    for round in 0..300 {
        let mut kept = Canvas::new(size);
        let mut screen = engine(size);
        for step in 0..6 {
            let mut texts = Texts::thrown(&mut dice, size);
            screen.feed(&kept.frame(&mut texts)).unwrap();
            let mut whole = engine(size);
            whole.feed(&Canvas::new(size).frame(&mut texts)).unwrap();
            let (partial, whole) = (cells(&mut screen), cells(&mut whole));
            for row in 0..usize::from(size.rows) {
                let of = usize::from(size.cols) * row..usize::from(size.cols) * (row + 1);
                assert!(
                    partial[of.clone()] == whole[of],
                    "round {round} step {step} row {row}: {:?} instead of {:?} from {:?}",
                    row_text(&partial, size, row),
                    row_text(&whole, size, row),
                    texts.0
                );
            }
        }
    }
}

#[test]
fn a_text_the_engine_draws_wider_or_narrower_keeps_what_follows_in_place() {
    let size = size(30, 1);
    for text in TEXTS {
        if text.contains('│') {
            continue;
        }
        let mut canvas = Canvas::new(size);
        let mut screen = engine(size);
        let mut texts = Texts(vec![(0, 0, text, 1), (20, 0, "│end", 0)]);
        screen.feed(&canvas.frame(&mut texts)).unwrap();
        let shown = cells(&mut screen);
        let row = row_text(&shown, size, 0);
        let bar = shown
            .iter()
            .position(|cell| cell.character == '│')
            .unwrap_or_else(|| panic!("{text:?} lost the bar: {row:?}"));
        assert_eq!(bar, 20, "{text:?}: {row:?}");
        assert!(row.contains("│end"), "{text:?}: {row:?}");
    }
}

#[test]
fn keys_and_mouse_come_back_from_the_bytes_the_engine_writes_for_them() {
    let mut terminal = engine(size(80, 24));
    terminal.feed(ENTER).unwrap();
    let mut decoder = Decoder::default();
    let keys = [
        (Key::Character('a'), Modifiers::empty(), "a"),
        (Key::Character('é'), Modifiers::empty(), "é"),
        (Key::Character('c'), Modifiers::CONTROL, ""),
        (Key::Character('x'), Modifiers::ALT, ""),
        (Key::Enter, Modifiers::empty(), ""),
        (Key::Enter, Modifiers::SHIFT, ""),
        (Key::Tab, Modifiers::empty(), ""),
        (Key::Tab, Modifiers::SHIFT, ""),
        (Key::Escape, Modifiers::empty(), ""),
        (Key::Backspace, Modifiers::empty(), ""),
        (Key::Delete, Modifiers::empty(), ""),
        (Key::Insert, Modifiers::empty(), ""),
        (Key::Up, Modifiers::empty(), ""),
        (Key::Down, Modifiers::CONTROL | Modifiers::SHIFT, ""),
        (Key::Left, Modifiers::ALT, ""),
        (Key::Right, Modifiers::empty(), ""),
        (Key::Home, Modifiers::empty(), ""),
        (Key::End, Modifiers::CONTROL, ""),
        (Key::PageUp, Modifiers::empty(), ""),
        (Key::PageDown, Modifiers::empty(), ""),
        (Key::Function(1), Modifiers::empty(), ""),
        (Key::Function(3), Modifiers::empty(), ""),
        (Key::Function(4), Modifiers::SHIFT, ""),
        (Key::Function(5), Modifiers::empty(), ""),
        (Key::Function(12), Modifiers::empty(), ""),
        (Key::Function(13), Modifiers::empty(), ""),
    ];
    for (key, modifiers, text) in keys {
        let bytes = terminal
            .encode_key(&KeyInput {
                key,
                action: KeyAction::Press,
                modifiers,
                consumed_modifiers: Modifiers::empty(),
                text: text.into(),
                composing: false,
                unshifted_codepoint: match key {
                    Key::Character(typed) => Some(typed),
                    _ => None,
                },
            })
            .unwrap();
        assert_eq!(
            decoder.feed(&bytes),
            [Input::Key(key, modifiers)],
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    let focus = terminal.encode_focus(FocusEvent::Gained).unwrap();
    assert_eq!(decoder.feed(&focus), [Input::Focus(true)]);
}

#[test]
fn split_and_foreign_sequences_are_put_together_or_left_out() {
    let mut decoder = Decoder::default();
    assert!(decoder.feed(b"\x1b[200~two\nli").is_empty());
    assert_eq!(
        decoder.feed("nes\x1b[201~é".as_bytes()),
        [
            Input::Paste("two\nlines".into()),
            Input::Key(Key::Character('é'), Modifiers::empty())
        ]
    );
    assert!(
        decoder
            .feed(b"\x1b]11;rgb:00/00/00\x1b\\\x1b[?62;4c\x1b[?2026;2$y")
            .is_empty()
    );
    assert!(decoder.feed(b"\x1bP1+r\x1b\\").is_empty());
    let at = |action| {
        [Input::Pointer(Pointer {
            action,
            column: 4,
            row: 9,
            modifiers: Modifiers::empty(),
        })]
    };
    let left = MouseButton::Left;
    assert_eq!(
        decoder.feed(b"\x1b[<0;5;10M"),
        at(PointerAction::Press(left))
    );
    assert_eq!(
        decoder.feed(b"\x1b[<32;5;10M"),
        at(PointerAction::Drag(left))
    );
    assert_eq!(
        decoder.feed(b"\x1b[<0;5;10m"),
        at(PointerAction::Release(left))
    );
    let down = PointerAction::Wheel {
        columns: 0,
        lines: 1,
    };
    assert_eq!(decoder.feed(b"\x1b[<65;5;10M"), at(down));
}
