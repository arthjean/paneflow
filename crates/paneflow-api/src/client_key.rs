use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const ACTION_FAILED: &str = "action_failed";
pub const MOVED_TO: &str = "moved_to";

pub fn mark_action_failed(data: Option<serde_json::Value>) -> serde_json::Value {
    let mut fields = match data {
        Some(serde_json::Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    fields.insert(ACTION_FAILED.to_owned(), serde_json::Value::Bool(true));
    serde_json::Value::Object(fields)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

impl WrittenChord {
    pub fn spelled(&self) -> String {
        [
            (self.control, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
            (self.command, "cmd-"),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .chain([self.key.as_str()])
        .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WrittenKeys {
    pub mode: Option<String>,
    pub keys: Vec<String>,
}

impl WrittenKeys {
    pub fn parse(written: &str) -> Self {
        let written = written.trim();
        let (mode, rest) = match written.split_once('/') {
            Some((mode, rest)) if !rest.is_empty() && is_a_mode_name(mode) => (Some(mode), rest),
            _ => (None, written),
        };
        let mut keys = Vec::new();
        let mut key = String::new();
        for c in rest.chars() {
            if c == '>' && WrittenChord::parse(&key).is_some() {
                keys.push(standard_spelling(&std::mem::take(&mut key)));
            } else {
                key.push(c);
            }
        }
        keys.push(standard_spelling(&key));
        Self {
            mode: mode.map(str::to_owned),
            keys,
        }
    }

    pub fn is_a_sequence(&self) -> bool {
        self.keys.len() > 1
    }
}

impl std::fmt::Display for WrittenKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(mode) = &self.mode {
            write!(formatter, "{mode}/")?;
        }
        formatter.write_str(&self.keys.join(">"))
    }
}

pub fn standard_spelling(key: &str) -> String {
    WrittenChord::parse(key).map_or_else(|| key.to_owned(), |chord| chord.spelled())
}

pub fn is_a_mode_name(name: &str) -> bool {
    !name.is_empty()
        && name != "root"
        && !name.ends_with('-')
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn read(written: &str) -> (Option<String>, Vec<String>) {
        let keys = WrittenKeys::parse(written);
        (keys.mode, keys.keys)
    }

    #[test]
    fn a_sequence_splits_between_keys_and_a_mode_comes_before_a_slash() {
        let plain = |keys: &[&str]| (None, keys.iter().map(|key| (*key).to_owned()).collect());
        assert_eq!(read("Ctrl+B>c"), plain(&["ctrl-b", "c"]));
        assert_eq!(read("ctrl-x>ctrl-k>s"), plain(&["ctrl-x", "ctrl-k", "s"]));
        assert_eq!(read("ctrl+>"), plain(&["ctrl-shift-."]));
        assert_eq!(read(">>a"), plain(&["shift-.", "a"]));
        assert_eq!(read("ctrl-->x"), plain(&["ctrl--", "x"]));
        for slash in ["ctrl-/", "ctrl+/", "/"] {
            assert_eq!(read(slash).0, None, "{slash}");
            assert_eq!(read(slash).1.len(), 1, "{slash}");
        }
        assert_eq!(read("ctrl-/>x"), plain(&["ctrl-/", "x"]));
        let resize = |keys: &[&str]| (Some("resize".to_owned()), plain(keys).1);
        assert_eq!(read("resize/left"), resize(&["left"]));
        assert_eq!(read("resize//"), resize(&["/"]));
        assert_eq!(read("resize/g>shift+g"), resize(&["g", "shift-g"]));
        assert_eq!(read("root/x").0, None);
        assert_eq!(WrittenKeys::parse("resize/G>g").to_string(), "resize/g>g");
    }
}
