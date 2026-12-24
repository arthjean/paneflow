pub use paneflow_terminal_ghostty::{Key, Modifiers, MouseButton};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Key(Key, Modifiers),
    Paste(String),
    Pointer(Pointer),
    Focus(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer {
    pub action: PointerAction,
    pub column: u16,
    pub row: u16,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Press(MouseButton),
    Release(MouseButton),
    Drag(MouseButton),
    Move,
    Wheel { columns: i16, lines: i16 },
}

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
}

enum Step {
    Take(usize, Option<Input>),
    More,
}

impl Decoder {
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Vec<Input> {
        self.pending.extend_from_slice(bytes);
        let pending = std::mem::take(&mut self.pending);
        let mut rest = pending.as_slice();
        let mut inputs = Vec::new();
        while !rest.is_empty() {
            match step(rest) {
                Step::Take(count, input) => {
                    inputs.extend(input);
                    rest = &rest[count..];
                }
                Step::More => {
                    if rest.len() <= MAX_PENDING_BYTES {
                        self.pending = rest.to_vec();
                    }
                    break;
                }
            }
        }
        inputs
    }
}

fn key(count: usize, key: Key, modifiers: Modifiers) -> Step {
    Step::Take(count, Some(Input::Key(key, modifiers)))
}

fn step(bytes: &[u8]) -> Step {
    match bytes {
        [0x1b] => key(1, Key::Escape, Modifiers::empty()),
        [0x1b, b'[', ..] if bytes.len() > 2 => control_sequence(bytes),
        [0x1b, b'O', letter, ..] => match cursor_key(*letter) {
            Some(known) => key(3, known, Modifiers::empty()),
            None => Step::Take(3, None),
        },
        [0x1b, b']' | b'P' | b'_' | b'^' | b'X', _, ..] => string_reply(bytes),
        [0x1b, 0x1b, ..] => key(1, Key::Escape, Modifiers::empty()),
        [0x1b, rest @ ..] => match step(rest) {
            Step::Take(count, Some(Input::Key(known, held))) => {
                key(count + 1, known, held | Modifiers::ALT)
            }
            Step::Take(count, input) => Step::Take(count + 1, input),
            Step::More => Step::More,
        },
        [byte @ (0..=0x1f | 0x7f), ..] => {
            let (known, modifiers) = control_byte(*byte);
            key(1, known, modifiers)
        }
        _ => character(bytes),
    }
}

fn control_byte(byte: u8) -> (Key, Modifiers) {
    match byte {
        b'\r' => (Key::Enter, Modifiers::empty()),
        b'\t' => (Key::Tab, Modifiers::empty()),
        0x7f => (Key::Backspace, Modifiers::empty()),
        0 => (Key::Character(' '), Modifiers::CONTROL),
        letter @ 1..=26 => (
            Key::Character(char::from(b'a' + letter - 1)),
            Modifiers::CONTROL,
        ),
        other => (Key::Character(char::from(other + 0x40)), Modifiers::CONTROL),
    }
}

fn character(bytes: &[u8]) -> Step {
    let most = &bytes[..bytes.len().min(4)];
    let valid = match std::str::from_utf8(most) {
        Ok(text) => text,
        Err(error) if error.valid_up_to() > 0 => {
            std::str::from_utf8(&most[..error.valid_up_to()]).unwrap_or_default()
        }
        Err(error) if error.error_len().is_none() => return Step::More,
        Err(_) => return Step::Take(1, None),
    };
    match valid.chars().next() {
        Some(typed) => key(typed.len_utf8(), Key::Character(typed), Modifiers::empty()),
        None => Step::Take(1, None),
    }
}

fn string_reply(bytes: &[u8]) -> Step {
    let ends = |at: usize| match bytes[at..] {
        [0x07, ..] => Some(at + 1),
        [0x1b, b'\\', ..] => Some(at + 2),
        _ => None,
    };
    match (2..bytes.len()).find_map(ends) {
        Some(end) => Step::Take(end, None),
        None => Step::More,
    }
}

fn control_sequence(bytes: &[u8]) -> Step {
    if bytes.starts_with(PASTE_START) {
        let body = &bytes[PASTE_START.len()..];
        let end = body
            .windows(PASTE_END.len())
            .position(|window| window == PASTE_END);
        return match end {
            Some(end) => Step::Take(
                PASTE_START.len() + end + PASTE_END.len(),
                Some(Input::Paste(
                    String::from_utf8_lossy(&body[..end]).into_owned(),
                )),
            ),
            None => Step::More,
        };
    }
    let Some(end) = bytes[2..]
        .iter()
        .position(|byte| !(0x20..=0x3f).contains(byte))
    else {
        return Step::More;
    };
    let (body, last) = (&bytes[2..2 + end], bytes[2 + end]);
    if !(0x40..=0x7e).contains(&last) {
        return Step::Take(2 + end, None);
    }
    let body = std::str::from_utf8(body).unwrap_or_default();
    Step::Take(3 + end, reported(body, last))
}

fn reported(body: &str, last: u8) -> Option<Input> {
    if let Some(mouse) = body.strip_prefix('<') {
        return pointer(mouse, last == b'M');
    }
    if body.is_empty() && matches!(last, b'I' | b'O') {
        return Some(Input::Focus(last == b'I'));
    }
    if !body
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b';' | b':'))
    {
        return None;
    }
    let mut fields = body.split(';');
    let first = fields.next().unwrap_or_default();
    let mut held = fields.next().unwrap_or_default().split(':');
    let modifiers = kitty_modifiers(held.next().unwrap_or_default());
    if held.next() == Some("3") {
        return None;
    }
    let code: u32 = first.split(':').next()?.parse().unwrap_or(1);
    let (known, modifiers) = match last {
        b'Z' => (Key::Tab, modifiers | Modifiers::SHIFT),
        b'u' => (unicode_key(code)?, modifiers),
        b'~' => (numbered_key(code)?, modifiers),
        letter => (cursor_key(letter)?, modifiers),
    };
    Some(Input::Key(known, modifiers))
}

fn kitty_modifiers(field: &str) -> Modifiers {
    let bits = field.parse::<u32>().unwrap_or(1).saturating_sub(1);
    [
        Modifiers::SHIFT,
        Modifiers::ALT,
        Modifiers::CONTROL,
        Modifiers::SUPER,
    ]
    .into_iter()
    .enumerate()
    .filter(|(bit, _)| bits & (1 << bit) != 0)
    .fold(Modifiers::empty(), |held, (_, modifier)| held | modifier)
}

fn unicode_key(code: u32) -> Option<Key> {
    Some(match code {
        9 => Key::Tab,
        13 => Key::Enter,
        27 => Key::Escape,
        127 => Key::Backspace,
        57_376..=57_388 => Key::Function(u8::try_from(code - 57_376 + 13).ok()?),
        57_344..=63_743 => return None,
        _ => Key::Character(char::from_u32(code)?),
    })
}

fn numbered_key(code: u32) -> Option<Key> {
    Some(match code {
        1 | 7 => Key::Home,
        2 => Key::Insert,
        3 => Key::Delete,
        4 | 8 => Key::End,
        5 => Key::PageUp,
        6 => Key::PageDown,
        11..=15 => Key::Function(u8::try_from(code - 10).ok()?),
        17..=21 => Key::Function(u8::try_from(code - 11).ok()?),
        23 | 24 => Key::Function(u8::try_from(code - 12).ok()?),
        _ => return None,
    })
}

fn cursor_key(letter: u8) -> Option<Key> {
    Some(match letter {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'F' => Key::End,
        b'H' => Key::Home,
        b'P' => Key::Function(1),
        b'Q' => Key::Function(2),
        b'R' => Key::Function(3),
        b'S' => Key::Function(4),
        _ => return None,
    })
}

fn pointer(body: &str, pressed: bool) -> Option<Input> {
    let mut fields = body.split(';').map(str::parse::<u16>);
    let code = fields.next()?.ok()?;
    let column = fields.next()?.ok()?.checked_sub(1)?;
    let row = fields.next()?.ok()?.checked_sub(1)?;
    let modifiers = [
        (4, Modifiers::SHIFT),
        (8, Modifiers::ALT),
        (16, Modifiers::CONTROL),
    ]
    .into_iter()
    .filter(|(bit, _)| code & bit != 0)
    .fold(Modifiers::empty(), |held, (_, modifier)| held | modifier);
    let moves = code & 32 != 0;
    let wheel = |columns, lines| pressed.then_some(PointerAction::Wheel { columns, lines });
    let button = match code & !(4 | 8 | 16 | 32) {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        128 => Some(MouseButton::Eight),
        129 => Some(MouseButton::Nine),
        _ => None,
    };
    let action = match (code & !(4 | 8 | 16 | 32), button) {
        (3, _) if moves => PointerAction::Move,
        (64, _) => wheel(0, -1)?,
        (65, _) => wheel(0, 1)?,
        (66, _) => wheel(-1, 0)?,
        (67, _) => wheel(1, 0)?,
        (_, Some(button)) if moves => PointerAction::Drag(button),
        (_, Some(button)) if pressed => PointerAction::Press(button),
        (_, Some(button)) => PointerAction::Release(button),
        _ => return None,
    };
    Some(Input::Pointer(Pointer {
        action,
        column,
        row,
        modifiers,
    }))
}
