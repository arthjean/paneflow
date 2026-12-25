use paneflow_terminal_ghostty::{Key, KeyAction, KeyInput, Modifiers};

fn modifier(name: &str) -> Option<Modifiers> {
    match name {
        "ctrl" | "control" => Some(Modifiers::CONTROL),
        "alt" | "option" | "meta" => Some(Modifiers::ALT),
        "shift" => Some(Modifiers::SHIFT),
        "cmd" | "super" | "win" | "platform" => Some(Modifiers::SUPER),
        "secondary" if cfg!(target_os = "macos") => Some(Modifiers::SUPER),
        "secondary" => Some(Modifiers::CONTROL),
        "fn" => Some(Modifiers::empty()),
        _ => None,
    }
}

fn named_key(name: &str) -> Option<Key> {
    let key = match name {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "escape" | "esc" => Key::Escape,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "space" => Key::Character(' '),
        _ => {
            if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
                && (1..=25).contains(&number)
            {
                return Some(Key::Function(number));
            }
            let mut chars = name.chars();
            let (Some(only), None) = (chars.next(), chars.next()) else {
                return None;
            };
            Key::Character(only)
        }
    };
    Some(key)
}

pub fn parse(source: &str) -> Result<KeyInput, String> {
    let invalid = || format!("invalid keystroke: {source}");
    let (prefix, name) = if source == "-" {
        ("", "-")
    } else if let Some(prefix) = source.strip_suffix("--") {
        (prefix, "-")
    } else {
        source.rsplit_once('-').unwrap_or(("", source))
    };
    let mut modifiers = Modifiers::empty();
    for part in prefix.split('-').filter(|part| !part.is_empty()) {
        modifiers = modifiers | modifier(&part.to_ascii_lowercase()).ok_or_else(invalid)?;
    }
    let key = if name.chars().count() == 1 {
        named_key(name)
    } else {
        named_key(&name.to_ascii_lowercase())
    }
    .ok_or_else(invalid)?;
    let typed = !modifiers.contains(Modifiers::CONTROL) && !modifiers.contains(Modifiers::SUPER);
    let (text, unshifted, consumed) = match key {
        Key::Character(character) if typed => {
            let shifted = modifiers.contains(Modifiers::SHIFT);
            let text = if shifted {
                character.to_uppercase().collect()
            } else {
                character.to_string()
            };
            let consumed = if shifted {
                Modifiers::SHIFT
            } else {
                Modifiers::empty()
            };
            (text, Some(character.to_ascii_lowercase()), consumed)
        }
        Key::Character(character) => (
            String::new(),
            Some(character.to_ascii_lowercase()),
            Modifiers::empty(),
        ),
        _ => (String::new(), None, Modifiers::empty()),
    };
    Ok(KeyInput {
        key,
        action: KeyAction::Press,
        modifiers,
        consumed_modifiers: consumed,
        text,
        unshifted_codepoint: unshifted,
        composing: false,
    })
}

pub(crate) fn parse_either(source: &str) -> Result<KeyInput, String> {
    parse(source).or_else(|refusal| {
        let (modifiers, name) = match source.strip_suffix("++") {
            Some(modifiers) => (modifiers, "+"),
            None => source.rsplit_once('+').ok_or_else(|| refusal.clone())?,
        };
        if name.is_empty() || modifiers.split('+').any(str::is_empty) {
            return Err(refusal);
        }
        parse(&format!("{}-{name}", modifiers.replace('+', "-"))).map_err(|_| refusal)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_names_its_modifiers_and_key() {
        let input = parse("ctrl-c").unwrap();
        assert_eq!(input.key, Key::Character('c'));
        assert!(input.modifiers.contains(Modifiers::CONTROL));
        assert!(input.text.is_empty());
        assert_eq!(parse("shift-tab").unwrap().key, Key::Tab);
        assert_eq!(parse("f5").unwrap().key, Key::Function(5));
        assert_eq!(parse("ctrl--").unwrap().key, Key::Character('-'));
        assert_eq!(parse("A").unwrap().text, "A");
        assert!(parse("hyper-x").is_err());
        assert!(parse("ctrl-nothing").is_err());
    }

    #[test]
    fn a_chord_can_be_joined_with_plus_signs() {
        for (joined, dashed) in [
            ("ctrl+shift+up", "ctrl-shift-up"),
            ("ctrl++", "ctrl-+"),
            ("ctrl+-", "ctrl--"),
            ("ctrl-c", "ctrl-c"),
            ("+", "+"),
            ("enter", "enter"),
        ] {
            assert_eq!(parse_either(joined), parse(dashed), "{joined}");
            assert!(parse(dashed).is_ok(), "{dashed}");
        }
        for refused in ["", "ctrl+", "+c", "++", "ctrl++c", "hyper+c"] {
            assert!(parse_either(refused).is_err(), "{refused:?}");
        }
    }
}
