use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const ACTION_FAILED: &str = "action_failed";

pub fn mark_action_failed(data: Option<serde_json::Value>) -> serde_json::Value {
    let mut fields = match data {
        Some(serde_json::Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    fields.insert(ACTION_FAILED.to_owned(), serde_json::Value::Bool(true));
    serde_json::Value::Object(fields)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientKey {
    pub key: String,
    pub mods: String,
    pub consumed_mods: String,
    pub text: String,
    pub unshifted_codepoint: u32,
    pub composing: bool,
    pub action: KeyAction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WrittenChord {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub command: bool,
    pub key: String,
}

impl WrittenChord {
    pub fn parse(written: &str) -> Option<Self> {
        let lower = written.to_ascii_lowercase();
        let mut rest = lower.as_str();
        let mut chord = Self::default();
        while rest.len() > 1
            && let Some((part, tail)) = rest.split_once(['-', '+'])
        {
            let held = match part {
                "ctrl" | "control" => &mut chord.control,
                "alt" | "option" => &mut chord.alt,
                "shift" => &mut chord.shift,
                "cmd" | "super" | "win" => &mut chord.command,
                "secondary" if cfg!(target_os = "macos") => &mut chord.command,
                "secondary" => &mut chord.control,
                _ => return None,
            };
            if std::mem::replace(held, true) {
                return None;
            }
            rest = tail;
        }
        let name = plain_key_name(rest);
        let mut chars = name.chars();
        chord.key = match (chars.next()?, chars.next()) {
            (c, None) if c.is_control() || c == ' ' => return None,
            (c, None) => match us_key_of_shifted_symbol(c) {
                Some(unshifted) => {
                    chord.shift = true;
                    unshifted.to_string()
                }
                None => lowercase(c).to_string(),
            },
            _ => name.to_string(),
        };
        Some(chord)
    }
}

pub fn plain_key_name(name: &str) -> &str {
    match name {
        "arrow_up" => "up",
        "arrow_down" => "down",
        "arrow_left" => "left",
        "arrow_right" => "right",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "minus" => "-",
        "equal" => "=",
        "bracket_left" => "[",
        "bracket_right" => "]",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backquote" => "`",
        _ => {
            let letter = name
                .strip_prefix("key_")
                .filter(|key| key.len() == 1 && key.as_bytes()[0].is_ascii_lowercase());
            let digit = name
                .strip_prefix("digit_")
                .filter(|key| key.len() == 1 && key.as_bytes()[0].is_ascii_digit());
            letter.or(digit).unwrap_or(name)
        }
    }
}

fn lowercase(c: char) -> char {
    let mut lower = c.to_lowercase();
    lower.next().filter(|_| lower.next().is_none()).unwrap_or(c)
}

pub fn us_key_of_shifted_symbol(symbol: char) -> Option<char> {
    let index = r#"~!@#$%^&*()_+{}|:"<>?"#.find(symbol)?;
    br#"`1234567890-=[]\;',./"#.get(index).copied().map(char::from)
}
