use paneflow_libghostty_sys as sys;

use super::*;
use crate::{Scroll, TerminalAppearance, WindowSize};

const RANDOM_SCREENS: u64 = 300;

#[derive(Clone, Debug)]
enum Step {
    Bytes(Vec<u8>),
    Resize(usize, usize),
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % sides
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.roll(from.len())]
    }
}

fn terminal(cols: usize, rows: usize) -> DisplayTerminal {
    let size = WindowSize::new(cols, rows, 8, 16).expect("valid terminal size");
    DisplayTerminal::new(size, 5_000, TerminalAppearance::default())
        .expect("terminal must initialize")
}

#[derive(Clone, Eq)]
struct CellState {
    text: Vec<u32>,
    wide: sys::GhosttyCellWide,
    style: ([u8; 12], u16),
    link: Vec<u8>,
    only_background: bool,
}

impl PartialEq for CellState {
    fn eq(&self, other: &Self) -> bool {
        let blank = |cell: &Self| cell.text.is_empty();
        let looks_blank = |cell: &Self| blank(cell) || cell.text == [u32::from(' ')];
        let same_content = if blank(self) || blank(other) {
            looks_blank(self) && looks_blank(other)
        } else {
            self.text == other.text && self.link == other.link
        };
        same_content && self.wide == other.wide && self.style == other.style
    }
}

impl std::fmt::Debug for CellState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text: String = self.text.iter().filter_map(|c| char::from_u32(*c)).collect();
        write!(formatter, "{text:?}w{}s{:?}l{}", self.wide, self.style, String::from_utf8_lossy(&self.link))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RowState {
    joins_the_next: bool,
    cells: Vec<CellState>,
}

impl RowState {
    fn without_stray_filler(mut self) -> Self {
        if self
            .cells
            .iter()
            .all(|cell| cell.text.is_empty() && !cell.only_background) {
            for cell in &mut self.cells {
                cell.style = Default::default();
            }
        }
        if let Some(last) = self.cells.last_mut()
            && last.wide == sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_SPACER_HEAD
        {
            last.style = Default::default();
            if !self.joins_the_next {
                last.wide = sys::GhosttyCellWide_GHOSTTY_CELL_WIDE_NARROW;
            }
        }
        self
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ScreenState {
    rows: Vec<RowState>,
    cursor: (u16, u16, bool),
    pen: ([u8; 12], u16),
    modes: Vec<(&'static str, bool)>,
    colors: [Option<Rgb>; 3],
    alternate: bool,
    program_state: String,
}

fn style_bytes(style: &sys::GhosttyStyle) -> ([u8; 12], u16) {
    let color = |color: &sys::GhosttyStyleColor| match color.tag {
        0 => [0; 4],
        1 => [1, unsafe { color.value.palette }, 0, 0],
        _ => {
            let rgb = unsafe { color.value.rgb };
            [2, rgb.r, rgb.g, rgb.b]
        }
    };
    let mut bytes = [0; 12];
    for (slot, value) in bytes
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([&style.fg_color, &style.bg_color, &style.underline_color])
    {
        *slot = color(value);
    }
    (bytes, style.flags)
}

fn cell_state(reference: &sys::GhosttyGridRef) -> CellState {
    unsafe {
        let mut cell = 0;
        check("cell", sys::ghostty_grid_ref_cell(reference, &mut cell)).expect("cell");
        let mut text = vec![0u32; 32];
        let mut written = 0;
        check(
            "graphemes",
            sys::ghostty_grid_ref_graphemes(reference, text.as_mut_ptr(), text.len(), &mut written),
        )
        .expect("graphemes");
        text.truncate(written);
        let mut link = vec![0u8; 512];
        let mut written = 0;
        check(
            "link",
            sys::ghostty_grid_ref_hyperlink_uri(reference, link.as_mut_ptr(), link.len(), &mut written),
        )
        .expect("link");
        link.truncate(written);
        let mut style: sys::GhosttyStyle = std::mem::zeroed();
        check("style", sys::ghostty_grid_ref_style(reference, &mut style)).expect("style");
        let mut style = style_bytes(&style);
        let mut tag = 0;
        check(
            "tag",
            sys::ghostty_cell_get(cell, sys::GhosttyCellData_GHOSTTY_CELL_DATA_CONTENT_TAG, (&raw mut tag).cast()),
        )
        .expect("content tag");
        if tag == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE {
            let mut index = 0u8;
            let _ = sys::ghostty_cell_get(cell, sys::GhosttyCellData_GHOSTTY_CELL_DATA_COLOR_PALETTE, (&raw mut index).cast());
            style.0[4..8].copy_from_slice(&[1, index, 0, 0]);
        } else if tag == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_RGB {
            let mut rgb = sys::GhosttyColorRgb { r: 0, g: 0, b: 0 };
            let _ = sys::ghostty_cell_get(cell, sys::GhosttyCellData_GHOSTTY_CELL_DATA_COLOR_RGB, (&raw mut rgb).cast());
            style.0[4..8].copy_from_slice(&[2, rgb.r, rgb.g, rgb.b]);
        }
        let wide = raw_cell_wide(cell).expect("width");
        CellState {
            text,
            wide,
            style,
            link,
            only_background: tag == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE
                || tag == sys::GhosttyCellContentTag_GHOSTTY_CELL_CONTENT_BG_COLOR_RGB,
        }
    }
}

fn state(terminal: &mut DisplayTerminal) -> ScreenState {
    let geometry = terminal.grid_geometry().expect("geometry");
    let rows = (0..geometry.total_rows)
        .map(|y| {
            let at = |x| {
                terminal
                    .cell_ref(Cell { row: y, column: x })
                    .expect("cell reference")
            };
            RowState {
                joins_the_next: y + 1 < geometry.total_rows
                    && matches!(terminal.joint(y).expect("joint"), Joint::Joined | Joint::WideAlone),
                cells: (0..geometry.cols).map(|x| cell_state(&at(x))).collect(),
            }
            .without_stray_filler()
        })
        .collect();
    let raw = terminal.terminal.raw();
    let mut pending = false;
    let mut pen: sys::GhosttyStyle = unsafe { std::mem::zeroed() };
    unsafe {
        check("pending", sys::ghostty_terminal_get(raw, sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP, (&raw mut pending).cast())).expect("pending wrap");
        check("pen", sys::ghostty_terminal_get(raw, sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_CURSOR_SGR_STYLE, (&raw mut pen).cast())).expect("pen");
    }
    ScreenState {
        rows,
        cursor: (
            terminal_get::<TerminalCursorX>(raw).expect("cursor column"),
            terminal_get::<TerminalCursorY>(raw).expect("cursor row"),
            pending,
        ),
        pen: style_bytes(&pen),
        modes: terminal
            .terminal_modes()
            .expect("modes")
            .into_iter()
            .map(|mode| (mode.name, mode.set))
            .collect(),
        colors: [
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND,
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND,
            sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLOR_CURSOR,
        ]
        .map(|color| terminal.color(color).expect("color")),
        alternate: terminal.shows_alternate_screen().expect("screen"),
        program_state: readable(
            terminal
                .with_state(FormatterOptions::replay(), Vec::new(), MAX_SCREEN_OUTPUT_BYTES)
                .expect("program state"),
        ),
    }
}

fn difference(before: &ScreenState, after: &ScreenState) -> Option<String> {
    if before == after {
        return None;
    }
    for (y, (left, right)) in before.rows.iter().zip(&after.rows).enumerate() {
        if left.joins_the_next != right.joins_the_next {
            return Some(format!("row {y} joins the next: {} then {}", left.joins_the_next, right.joins_the_next));
        }
        for (x, (left, right)) in left.cells.iter().zip(&right.cells).enumerate() {
            if left != right {
                return Some(format!("cell {x},{y} was {left:?} then {right:?}"));
            }
        }
    }
    if before.rows.len() != after.rows.len() {
        return Some(format!("{} rows then {}", before.rows.len(), after.rows.len()));
    }
    Some(format!(
        "cursor {:?} then {:?}, pen {:?} then {:?}, colors {:?} then {:?}, modes {:?}, state\n{:?}\n{:?}",
        before.cursor,
        after.cursor,
        before.pen,
        after.pen,
        before.colors,
        after.colors,
        before.modes.iter().zip(&after.modes).filter(|(a, b)| a != b).collect::<Vec<_>>(),
        before.program_state.rsplit("\x1b]4;255;").next(),
        after.program_state.rsplit("\x1b]4;255;").next(),
    ))
}

fn random_step(dice: &mut Dice) -> Step {
    let number = dice.roll(12) + 1;
    let bytes = match dice.roll(34) {
        0..=7 => {
            let words = [
                "plain ", "word", "日本語", "é", "e\u{301}", "👩\u{200d}🚀", "x", "  gap  ", "🇫🇷", "a long run of text that wraps around",
            ];
            (0..=dice.roll(4)).map(|_| dice.pick(&words)).collect::<String>()
        }
        8..=10 => "\r\n".repeat(dice.roll(3) + 1),
        11 => "\t".repeat(number),
        12..=14 => format!(
            "\x1b[{}m",
            dice.pick(&["0", "1", "2;3", "4", "4:3", "5", "7", "8", "9", "53", "31", "42", "38;5;200", "48;5;17", "38;2;1;2;3", "48;2;9;8;7", "58;2;4;5;6;4", "21"])
        ),
        15 => format!(
            "\x1b]8;{};https://example.com/{}?a=1&b='\"<>\x1b\\",
            dice.pick(&["", "id=one"]),
            dice.pick(&["a", "b", "é"])
        ),
        16 => "\x1b]8;;\x1b\\".to_owned(),
        17 | 18 => format!("\x1b[{};{}H", dice.roll(8) + 1, dice.roll(30) + 1),
        19 => format!("\x1b[{}J", dice.pick(&[0, 1, 2])),
        20 => format!("\x1b[{}K", dice.pick(&[0, 1, 2])),
        21 => format!("\x1b[{number}X"),
        22 => format!("\x1b[{number}{}", dice.pick(&["L", "M", "@", "P", "S", "T"])),
        23 => dice.pick(&["\x1b[2;5r", "\x1b[r", "\x1b[?69h\x1b[3;9s", "\x1b[?69l"]).to_owned(),
        24 => format!("\x1b[?{}h", dice.pick(&["1", "5", "6", "25", "45", "66", "67", "1000", "1002", "1006", "1004", "2004", "2031"])),
        25 => format!("\x1b[?{}l", dice.pick(&["1", "5", "6", "7", "25", "45", "66", "1007", "1036", "2004"])),
        26 => dice.pick(&["\x1b[4h", "\x1b[4l", "\x1b[20h", "\x1b[20l", "\x1b[?7h"]).to_owned(),
        27 => dice.pick(&["\x1b[3g", "\x1bH", "\x1b[5G\x1bH", "\x1b[g"]).to_owned(),
        28 => dice.pick(&["\x1b(0qqx\x1b(B", "\x1b)0", "\x0e", "\x0f", "\x1b(A"]).to_owned(),
        29 => dice.pick(&["\x1b[?1049h", "\x1b[?1049l", "\x1b[?47h", "\x1b[?47l", "\x1b[?1047h", "\x1b[?1047l"]).to_owned(),
        30 => dice.pick(&["\x1b]4;3;rgb:12/34/56\x1b\\", "\x1b]10;rgb:aa/bb/cc\x1b\\", "\x1b]11;rgb:01/02/03\x1b\\", "\x1b]12;rgb:99/02/03\x1b\\", "\x1b]7;file://host/tmp/a%20b\x1b\\", "\x1b]110\x1b\\"]).to_owned(),
        31 => dice.pick(&["\x1b[3 q", "\x1b[6 q", "\x1b[0 q", "\x1b[>4;2m", "\x1b[=5;1u", "\x1b[>1u"]).to_owned(),
        32 => dice.pick(&["\x1bM", "\x1bD", "\x1bE", "\x08", "\x1b7", "\x1b8"]).to_owned(),
        _ => return Step::Resize(dice.roll(30) + 6, dice.roll(8) + 3),
    };
    Step::Bytes(bytes.into_bytes())
}

fn replay_difference(cols: usize, rows: usize, steps: &[Step]) -> Option<String> {
    let mut source = terminal(cols, rows);
    let (mut cols, mut rows) = (cols, rows);
    for step in steps {
        match step {
            Step::Bytes(bytes) => source.feed(bytes).expect("output must parse"),
            Step::Resize(new_cols, new_rows) => {
                (cols, rows) = (*new_cols, *new_rows);
                source
                    .resize(WindowSize::new(cols, rows, 8, 16).expect("size"))
                    .expect("resize");
            }
        }
    }
    source.scroll(Scroll::Bottom).expect("scroll");
    let output = source
        .format_screen(FormatterOptions::replay(), None)
        .expect("the screen must format");
    let mut fresh = terminal(cols, rows);
    fresh.feed(output.as_bytes()).expect("replay must parse");
    difference(&state(&mut source), &state(&mut fresh))
}

fn shortest(cols: usize, rows: usize, mut steps: Vec<Step>) -> Vec<Step> {
    let mut size = steps.len() / 2;
    while size > 0 {
        let mut start = 0;
        while start < steps.len() {
            let mut fewer = steps.clone();
            fewer.drain(start..(start + size).min(steps.len()));
            if replay_difference(cols, rows, &fewer).is_some() {
                steps = fewer;
            } else {
                start += size;
            }
        }
        size /= 2;
    }
    steps
}

#[test]
fn the_vt_form_gives_the_same_random_screens_in_a_fresh_terminal() {
    let mut failures = Vec::new();
    for seed in 1..=RANDOM_SCREENS {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (cols, rows) = (dice.roll(30) + 6, dice.roll(8) + 3);
        let steps: Vec<Step> = (0..dice.roll(60) + 5).map(|_| random_step(&mut dice)).collect();
        if replay_difference(cols, rows, &steps).is_some() {
            let steps = shortest(cols, rows, steps);
            let difference = replay_difference(cols, rows, &steps);
            let readable: Vec<String> = steps
                .iter()
                .map(|step| match step {
                    Step::Bytes(bytes) => format!("{:?}", String::from_utf8_lossy(bytes)),
                    resize => format!("{resize:?}"),
                })
                .collect();
            failures.push(format!("seed {seed} {cols}x{rows} {}: {}", readable.join(" "), difference.unwrap_or_default()));
        }
    }
    assert!(failures.is_empty(), "{} screens differ:\n{}", failures.len(), failures.join("\n"));
}

const DECORATED: &str = "\x1b[1;31mred\x1b[0m 日本 \x1b]8;;https://example.com/a?b=1&c=2\x1b\\link\x1b]8;;\x1b\\ and more words";

fn decorated() -> DisplayTerminal {
    let mut terminal = terminal(12, 3);
    terminal.feed(DECORATED.as_bytes()).expect("output must parse");
    terminal
}

fn formatted(terminal: &mut DisplayTerminal, emit: FormatterFormat, area: Option<FormatArea>) -> String {
    let options = FormatterOptions {
        emit,
        unwrap: true,
        trim: true,
        extra: TerminalExtra::default(),
    };
    terminal
        .format_screen(options, area.as_ref())
        .expect("the screen must format")
}

fn area(space: GridSpace, from: (u32, u32), to: (u32, u32)) -> FormatArea {
    let at = |(x, y)| Some(AreaPosition::Cell { space, x, y });
    FormatArea {
        from: at(from),
        to: at(to),
        rectangle: false,
    }
}

#[test]
fn one_screen_is_given_whole_as_text_html_and_vt() {
    let mut terminal = decorated();
    assert_eq!(
        formatted(&mut terminal, FormatterFormat::Plain, None),
        "red 日本 link and more words"
    );
    let html = formatted(&mut terminal, FormatterFormat::Html, None);
    assert!(html.contains("font-weight: bold;"), "{html}");
    assert!(html.contains("red</span> &#26085;&#26412; "), "{html}");
    assert!(
        html.contains("href=\"https://example.com/a?b=1&amp;c=2\">link</a> and more words"),
        "{html}"
    );
    let vt = formatted(&mut terminal, FormatterFormat::Vt, None);
    let mut fresh = self::terminal(12, 3);
    fresh.feed(vt.as_bytes()).expect("replay must parse");
    assert_eq!(state(&mut terminal).rows, state(&mut fresh).rows);
}

#[test]
fn an_area_gives_the_same_cells_in_every_format() {
    let mut terminal = decorated();
    let words = area(GridSpace::Active, (4, 0), (0, 1));
    assert_eq!(formatted(&mut terminal, FormatterFormat::Plain, Some(words)), "日本 link");
    let html = formatted(&mut terminal, FormatterFormat::Html, Some(words));
    assert!(html.contains("&#26085;&#26412; <a "), "{html}");
    assert!(html.contains("link</a></div>"), "{html}");
    assert!(!html.contains("red"), "{html}");
    let vt = formatted(&mut terminal, FormatterFormat::Vt, Some(words));
    let mut fresh = self::terminal(12, 3);
    fresh.feed(vt.as_bytes()).expect("replay must parse");
    let (whole, part) = (state(&mut terminal), state(&mut fresh));
    assert_eq!(part.rows[0].cells[..8], whole.rows[0].cells[4..12]);
    assert_eq!(part.rows[0].cells[8], whole.rows[1].cells[0]);
    let backwards = FormatArea {
        from: words.to,
        to: words.from,
        rectangle: false,
    };
    assert_eq!(formatted(&mut terminal, FormatterFormat::Plain, Some(backwards)), "日本 link");
}

#[test]
fn an_area_reaches_the_history_the_cursor_and_a_rectangle() {
    let mut terminal = terminal(6, 2);
    terminal
        .feed(b"abcdef\r\nghijkl\r\nmnopqr\r\nstu")
        .expect("output must parse");
    let text = |terminal: &mut DisplayTerminal, area| formatted(terminal, FormatterFormat::Plain, Some(area));
    assert_eq!(text(&mut terminal, area(GridSpace::History, (0, 1), (5, 1))), "ghijkl");
    assert_eq!(text(&mut terminal, area(GridSpace::Screen, (0, 2), (5, 2))), "mnopqr");
    assert_eq!(text(&mut terminal, area(GridSpace::Active, (0, 0), (5, 0))), "mnopqr");
    assert_eq!(text(&mut terminal, FormatArea::default()), "abcdef\nghijkl\nmnopqr\nstu");
    let to_cursor = FormatArea {
        from: Some(AreaPosition::Cell { space: GridSpace::Active, x: 4, y: 0 }),
        to: Some(AreaPosition::Cursor),
        rectangle: false,
    };
    assert_eq!(text(&mut terminal, to_cursor), "qr\nstu");
    let column = FormatArea {
        rectangle: true,
        ..area(GridSpace::Screen, (1, 0), (2, 3))
    };
    assert_eq!(text(&mut terminal, column), "bc\nhi\nno\ntu");
}

#[test]
fn a_position_outside_the_terminal_is_refused() {
    let mut terminal = terminal(6, 2);
    terminal.feed(b"a\r\nb\r\nc").expect("output must parse");
    let mut refused = |area: FormatArea| {
        let refusal = match terminal.format_screen(FormatterOptions::replay(), Some(&area)) {
            Err(ScreenFormatError::Area(error)) => Some(error),
            _ => None,
        };
        refusal.expect("the area is refused")
    };
    assert_eq!(
        refused(area(GridSpace::Active, (6, 0), (0, 0))),
        AreaError::Column { x: 6, columns: 6 }
    );
    assert_eq!(
        refused(area(GridSpace::Active, (0, 0), (0, 2))),
        AreaError::Row { y: 2, last: 1 }
    );
    assert_eq!(
        refused(area(GridSpace::Screen, (0, 0), (0, 3))),
        AreaError::Row { y: 3, last: 2 }
    );
    assert_eq!(
        refused(area(GridSpace::History, (0, 1), (0, 0))),
        AreaError::History { y: 1, rows: 1 }
    );
}

#[test]
fn wrapped_lines_are_joined_and_blanks_trimmed_only_when_asked() {
    let mut terminal = terminal(6, 3);
    terminal.feed(b"abcdefgh  \r\nend").expect("output must parse");
    let mut text = |unwrap, trim| {
        terminal
            .format_screen(
                FormatterOptions {
                    emit: FormatterFormat::Plain,
                    unwrap,
                    trim,
                    extra: TerminalExtra::default(),
                },
                None,
            )
            .expect("the screen must format")
    };
    assert_eq!(text(true, true), "abcdefgh\nend");
    assert_eq!(text(false, true), "abcdef\ngh\nend");
    assert_eq!(text(false, false), "abcdef\ngh  \nend");
}

#[test]
fn html_escapes_the_text_and_keeps_only_web_and_mail_links() {
    let mut terminal = terminal(80, 12);
    let link = |address: &str, text: &str| format!("\x1b]8;;{address}\x1b\\{text}\x1b]8;;\x1b\\\r\n");
    let hostile = [
        "<script>alert(1)</script> & \"quoted\" 'single'\r\n".to_owned(),
        link("javascript:alert(1)", "script"),
        link("JaVaScRiPt:alert(1)", "mixed"),
        link(" javascript:alert(1)", "spaced"),
        link("data:text/html,<script>1</script>", "data"),
        link("file:///etc/passwd", "file"),
        link("//evil.example/x", "relative"),
        link("https://example.com/\"onmouseover=\"alert(1)", "quote"),
        link("https://example.com/><img src=x>", "tag"),
        link("HTTPS://example.com/é", "accent"),
        link("mailto:a@example.com", "mail"),
    ]
    .concat();
    terminal.feed(hostile.as_bytes()).expect("output must parse");
    let html = formatted(&mut terminal, FormatterFormat::Html, None);
    let links: Vec<&str> = html
        .split("href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap_or_default())
        .collect();
    assert_eq!(
        links,
        [
            "https://example.com/&quot;onmouseover=&quot;alert(1)",
            "https://example.com/&gt;&lt;img src=x&gt;",
            "HTTPS://example.com/%C3%A9",
            "mailto:a@example.com",
        ],
        "{html}"
    );
    for tag in html.split('<').skip(1) {
        let name = tag.trim_start_matches('/').split([' ', '>']).next();
        assert!(matches!(name, Some("div" | "span" | "a")), "{tag} in {html}");
    }
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; "), "{html}");
    for kept in ["script", "mixed", "spaced", "data", "file", "relative"] {
        assert!(html.contains(&format!("\n{kept}\n")), "{kept} in {html}");
    }
}

#[test]
fn html_carries_its_own_colors_and_closes_every_tag_in_order() {
    let mut terminal = terminal(40, 3);
    terminal
        .feed(b"\x1b]4;1;rgb:12/34/56\x1b\\\x1b[31mred \x1b]8;;https://a.example\x1b\\both\x1b[0m link\x1b]8;;\x1b\\ end")
        .expect("output must parse");
    let html = formatted(&mut terminal, FormatterFormat::Html, None);
    assert!(html.contains("rgb(18, 52, 86)"), "{html}");
    assert!(!html.contains("var("), "{html}");
    let mut open = Vec::new();
    for tag in html.split('<').skip(1) {
        let tag = tag.split('>').next().expect("a tag ends");
        match tag.strip_prefix('/') {
            Some(closed) => assert_eq!(open.pop(), Some(closed), "{html}"),
            None => open.push(tag.split(' ').next().expect("a tag has a name")),
        }
    }
    assert!(open.is_empty(), "{html}");
}

#[test]
fn the_modes_say_what_is_set_and_what_is_usual() {
    let mut terminal = terminal(20, 3);
    let mode = |terminal: &DisplayTerminal, name| {
        terminal
            .terminal_modes()
            .expect("modes")
            .into_iter()
            .find(|mode| mode.name == name)
            .expect("a known mode")
    };
    let unusual: Vec<_> = terminal
        .terminal_modes()
        .expect("modes")
        .into_iter()
        .filter(|mode| mode.set != mode.default)
        .collect();
    assert_eq!(unusual, []);
    terminal.feed(b"\x1b[4h\x1b[?2004h\x1b[?7l").expect("output must parse");
    let insert = mode(&terminal, "insert");
    assert!(insert.set && insert.ansi && insert.number == 4);
    assert!(mode(&terminal, "bracketed_paste").set);
    let wraparound = mode(&terminal, "wraparound");
    assert!(!wraparound.set && wraparound.default && !wraparound.ansi);
}

#[test]
fn an_output_above_the_limit_is_refused_with_its_size() {
    let mut terminal = terminal(20, 3);
    terminal.feed(b"0123456789").expect("output must parse");
    let options = FormatterOptions {
        emit: FormatterFormat::Plain,
        unwrap: true,
        trim: true,
        extra: TerminalExtra::default(),
    };
    let refused = terminal.format_screen_within(options, None, "", 9);
    assert!(
        matches!(refused, Err(ScreenFormatError::TooLarge { bytes: 10, limit: 9 })),
        "{refused:?}"
    );
    assert_eq!(terminal.format_screen_within(options, None, "", 10).expect("it fits"), "0123456789");
}

#[test]
fn a_replay_above_the_limit_keeps_the_screen_and_the_latest_lines() {
    let mut source = terminal(20, 3);
    for line in 0..400 {
        let line = format!("\x1b[1;32mline {line}\x1b[0m\r\n");
        source.feed(line.as_bytes()).expect("output must parse");
    }
    source.feed(b"\x1b[44mthe end").expect("output must parse");
    let whole = source.latest_replay_within(MAX_SCREEN_OUTPUT_BYTES).expect("it fits");
    assert!(whole.contains("line 1\x1b") && !whole.contains("\x1b]4;"), "{whole:?}");
    let limit = whole.len() / 3;
    let latest = source.latest_replay_within(limit).expect("a part fits");
    assert!((limit * 7 / 8..=limit).contains(&latest.len()), "{} of {limit}", latest.len());
    let mut fresh = terminal(20, 3);
    fresh.feed(latest.as_bytes()).expect("replay must parse");
    let shown = |terminal: &mut DisplayTerminal| terminal.snapshot().expect("a snapshot").cells;
    assert_eq!(shown(&mut fresh), shown(&mut source));
    let lines = formatted(&mut fresh, FormatterFormat::Plain, None);
    assert!(lines.contains("line 399") && !lines.contains("line 1\n"), "{lines}");
    source.feed(b"\x1b]4;3;rgb:12/34/56\x1b\\").expect("output must parse");
    let changed = source.latest_replay_within(limit).expect("a part fits");
    assert_eq!(changed.matches("\x1b]4;").count(), 1);
    assert!(changed.starts_with("\x1b]4;3;rgb:12/34/56\x1b\\"), "{changed:?}");
    let refused = source.latest_replay_within(4);
    assert!(matches!(refused, Err(ScreenFormatError::TooLarge { .. })), "{refused:?}");
}

#[test]
fn a_very_colored_history_keeps_its_older_lines_without_their_colors() {
    let mut source = terminal(80, 5);
    for line in 0..1_500_usize {
        let mut painted = String::new();
        for (column, letter) in format!("line {line} {}", "x".repeat(60)).chars().enumerate() {
            let (red, green) = (line % 256, column);
            painted += &format!("\x1b[38;2;{red};{green};200;48;2;{green};{red};100m{letter}");
        }
        source.feed(format!("{painted}\x1b[0m\r\n").as_bytes()).expect("output must parse");
    }
    source.feed(b"\x1b[44mthe end").expect("output must parse");
    let limit = 128 * 1024;
    let latest = source.latest_replay_within(limit).expect("a part fits");
    assert!((limit * 7 / 8..=limit).contains(&latest.len()), "{} of {limit}", latest.len());
    let mut fresh = terminal(80, 5);
    fresh.feed(latest.as_bytes()).expect("replay must parse");
    let shown = |terminal: &mut DisplayTerminal| terminal.snapshot().expect("a snapshot").cells;
    assert_eq!(shown(&mut fresh), shown(&mut source));
    let [kept, whole] = [&mut fresh, &mut source].map(|terminal| formatted(terminal, FormatterFormat::Plain, None));
    assert!(kept.len() >= limit / 4, "{} of {limit}", kept.len());
    assert!(whole.ends_with(&kept), "{}", &kept[..200]);
}

#[test]
fn one_endless_line_keeps_its_end_when_its_colors_do_not_fit() {
    let mut source = terminal(80, 5);
    source.feed(&b"\xc3\xa9".repeat(40_000)).expect("output must parse");
    for _ in 0..2_000 {
        source.feed(b"\x1b[31ma\x1b[32mb").expect("output must parse");
    }
    let limit = 20 * 1024;
    let latest = source.latest_replay_within(limit).expect("a part fits");
    assert!((limit * 7 / 8..=limit).contains(&latest.len()), "{} of {limit}", latest.len());
    assert!(latest.contains(&"\u{e9}".repeat(1_000)));
}

#[test]
fn no_byte_of_a_title_a_link_or_a_folder_makes_a_terminal_unreadable() {
    let mut linked = terminal(20, 3);
    linked.feed(b"\x1b]8;;https://e.com/\x9b\x1b\\in\x1b]8;;\x1b\\ out").expect("output must parse");
    let replayed = linked.format_screen(FormatterOptions::replay(), None).expect("a hostile link must not block a read");
    assert!(replayed.contains("https://e.com/%9B"), "{replayed:?}");
    let page = formatted(&mut linked, FormatterFormat::Html, None);
    assert!(page.contains("in") && page.contains("out"), "{page}");
    for seed in 1..=RANDOM_SCREENS {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut source = terminal(20, 4);
        let mut fed = Vec::new();
        for _ in 0..dice.roll(8) + 1 {
            fed.extend_from_slice(dice.pick(&["\x1b]0;", "\x1b]2;", "\x1b]7;file://h/", "\x1b]7;", "\x1b]8;;https://e.com/", "\x1b]8;id="]).as_bytes());
            fed.extend((0..dice.roll(24)).map(|_| dice.roll(256) as u8));
            fed.extend_from_slice(dice.pick(&["\x1b\\", "\x07"]).as_bytes());
            fed.extend_from_slice(b"shown ");
        }
        source.feed(&fed).expect("output must parse");
        source.feed(b"\x1b\\\x1b[0m\r\nmarker").expect("output must parse");
        for emit in [FormatterFormat::Plain, FormatterFormat::Html, FormatterFormat::Vt] {
            let read = source.format_screen(FormatterOptions { emit, ..FormatterOptions::replay() }, None);
            let read = read.unwrap_or_else(|error| unreadable(seed, emit, &error));
            assert!(read.contains("marker"), "seed {seed} {emit:?} {read:?}");
        }
        let replay = source.format_screen(FormatterOptions::replay(), None).expect("read above");
        let mut fresh = terminal(20, 4);
        fresh.feed(replay.as_bytes()).expect("replay must parse");
        assert_eq!(formatted(&mut fresh, FormatterFormat::Plain, None), formatted(&mut source, FormatterFormat::Plain, None), "seed {seed}");
    }
}

fn unreadable(seed: u64, emit: FormatterFormat, error: &ScreenFormatError) -> String {
    format!("seed {seed} {emit:?} is unreadable: {error}")
}
