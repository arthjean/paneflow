use paneflow_api::client_key::{ClientKey, KeyAction as Action};
use paneflow_terminal_ghostty::{Key, KeyAction, KeyInput, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord(Key, Modifiers);

impl Chord {
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.to_ascii_lowercase();
        let mut rest = lower.as_str();
        let mut mods = Modifiers::empty();
        while rest.len() > 1
            && let Some((part, tail)) = rest.split_once(['-', '+'])
        {
            let flag = match part {
                "ctrl" | "control" => Modifiers::CONTROL,
                "alt" | "option" => Modifiers::ALT,
                "shift" => Modifiers::SHIFT,
                "cmd" | "super" | "win" => Modifiers::SUPER,
                "secondary" if cfg!(target_os = "macos") => Modifiers::SUPER,
                "secondary" => Modifiers::CONTROL,
                _ => return None,
            };
            if mods.contains(flag) {
                return None;
            }
            mods = mods | flag;
            rest = tail;
        }
        let key = match rest {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "unidentified" => return None,
            _ if rest.len() == 1 && rest.as_bytes()[0].is_ascii_graphic() => {
                let c = rest.chars().next()?;
                if let Some(unshifted) = us_key_of_shifted_symbol(c) {
                    mods = mods | Modifiers::SHIFT;
                    Key::Character(unshifted)
                } else {
                    Key::Character(c)
                }
            }
            _ => match only_char(rest).filter(|c| !c.is_ascii() && !c.is_control()) {
                Some(c) => Key::Character(lowercase(c)),
                None => parse_code(rest).ok()?,
            },
        };
        Some(Self(key, mods))
    }

    pub fn has_a_wire_name(self) -> bool {
        code(self.0, false).is_ok()
    }

    pub fn from_input(input: &KeyInput) -> Option<Self> {
        if input.composing || input.action == KeyAction::Release {
            return None;
        }
        let mods = input.modifiers.without(
            Modifiers::CAPS_LOCK
                | Modifiers::NUM_LOCK
                | Modifiers::SHIFT_SIDE
                | Modifiers::CONTROL_SIDE
                | Modifiers::ALT_SIDE
                | Modifiers::SUPER_SIDE,
        );
        Some(Self(input.key, mods))
    }
}

fn only_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn lowercase(c: char) -> char {
    let mut lower = c.to_lowercase();
    lower.next().filter(|_| lower.next().is_none()).unwrap_or(c)
}

pub fn us_key_of_shifted_symbol(symbol: char) -> Option<char> {
    let index = r#"~!@#$%^&*()_+{}|:"<>?"#.find(symbol)?;
    br#"`1234567890-=[]\;',./"#.get(index).copied().map(char::from)
}

const MODIFIERS: &[(&str, Modifiers)] = &[
    ("shift", Modifiers::SHIFT),
    ("ctrl", Modifiers::CONTROL),
    ("alt", Modifiers::ALT),
    ("super", Modifiers::SUPER),
    ("caps_lock", Modifiers::CAPS_LOCK),
    ("num_lock", Modifiers::NUM_LOCK),
    ("shift_side", Modifiers::SHIFT_SIDE),
    ("ctrl_side", Modifiers::CONTROL_SIDE),
    ("alt_side", Modifiers::ALT_SIDE),
    ("super_side", Modifiers::SUPER_SIDE),
];

const KEYS: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("tab", Key::Tab),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
    ("escape", Key::Escape),
    ("arrow_up", Key::Up),
    ("arrow_down", Key::Down),
    ("arrow_left", Key::Left),
    ("arrow_right", Key::Right),
    ("home", Key::Home),
    ("end", Key::End),
    ("page_up", Key::PageUp),
    ("page_down", Key::PageDown),
    ("insert", Key::Insert),
    ("space", Key::Character(' ')),
    ("minus", Key::Character('-')),
    ("equal", Key::Character('=')),
    ("bracket_left", Key::Character('[')),
    ("bracket_right", Key::Character(']')),
    ("backslash", Key::Character('\\')),
    ("semicolon", Key::Character(';')),
    ("quote", Key::Character('\'')),
    ("comma", Key::Character(',')),
    ("period", Key::Character('.')),
    ("slash", Key::Character('/')),
    ("backquote", Key::Character('`')),
    ("unidentified", Key::Unidentified),
];

fn code(key: Key, allow_unidentified: bool) -> Result<String, String> {
    match key {
        Key::Character(c) if c.is_ascii_alphabetic() => {
            Ok(format!("key_{}", c.to_ascii_lowercase()))
        }
        Key::Character(c @ '0'..='9') => Ok(format!("digit_{c}")),
        Key::Function(n @ 1..=25) => Ok(format!("f{n}")),
        Key::Function(n) => Err(format!("unsupported function key f{n}")),
        _ => KEYS
            .iter()
            .find(|(_, k)| *k == key)
            .map(|(name, _)| *name)
            .or_else(|| allow_unidentified.then_some("unidentified"))
            .map(str::to_owned)
            .ok_or_else(|| format!("unsupported key {key:?}")),
    }
}

fn parse_code(name: &str) -> Result<Key, String> {
    match name.as_bytes() {
        [b'k', b'e', b'y', b'_', c @ b'a'..=b'z']
        | [b'd', b'i', b'g', b'i', b't', b'_', c @ b'0'..=b'9'] => {
            Ok(Key::Character(char::from(*c)))
        }
        [b'f', b'1'..=b'9', ..]
            if name.len() <= 3
                && let Ok(n @ 1..=25) = name[1..].parse() =>
        {
            Ok(Key::Function(n))
        }
        _ => KEYS
            .iter()
            .find(|(code, _)| *code == name)
            .map(|(_, key)| *key)
            .ok_or_else(|| format!("unsupported key {name}")),
    }
}

fn names(mods: Modifiers) -> String {
    MODIFIERS
        .iter()
        .filter_map(|(name, flag)| mods.contains(*flag).then_some(*name))
        .collect::<Vec<_>>()
        .join("+")
}

pub fn parse_modifiers(value: &str) -> Result<Modifiers, String> {
    let mut mods = Modifiers::empty();
    if !value.is_empty() {
        let mut flags = MODIFIERS.iter();
        for part in value.split('+') {
            let (_, flag) = flags
                .find(|(name, _)| *name == part)
                .ok_or_else(|| format!("invalid modifiers {value}"))?;
            mods = mods | *flag;
        }
    }
    Ok(mods)
}

pub fn to_wire(input: &KeyInput) -> Result<ClientKey, String> {
    Ok(ClientKey {
        key: code(input.key, input.composing || !input.text.is_empty())?,
        mods: names(input.modifiers),
        consumed_mods: names(input.consumed_modifiers),
        text: input.text.clone(),
        unshifted_codepoint: input.unshifted_codepoint.map_or(0, u32::from),
        composing: input.composing,
        action: match input.action {
            KeyAction::Press => Action::Press,
            KeyAction::Release => Action::Release,
            KeyAction::Repeat => Action::Repeat,
        },
    })
}

pub fn from_wire(event: ClientKey) -> Result<KeyInput, String> {
    Ok(KeyInput {
        key: parse_code(&event.key)?,
        modifiers: parse_modifiers(&event.mods)?,
        consumed_modifiers: parse_modifiers(&event.consumed_mods)?,
        text: event.text,
        unshifted_codepoint: match event.unshifted_codepoint {
            0 => None,
            n => Some(char::from_u32(n).ok_or("invalid unshifted_codepoint")?),
        },
        composing: event.composing,
        action: match event.action {
            Action::Press => KeyAction::Press,
            Action::Release => KeyAction::Release,
            Action::Repeat => KeyAction::Repeat,
        },
    })
}
