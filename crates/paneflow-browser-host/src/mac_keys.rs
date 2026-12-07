use paneflow_browser_proto::surface::KeyKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeKey {
    pub native_key_code: i32,
    pub character: u16,
    pub unmodified_character: u16,
}

const MODIFIER_KEYS: [i32; 5] = [0x10, 0x11, 0x12, 0x14, 0x5B];

const CONTROL_CHARACTER_KEYS: [i32; 4] = [0x08, 0x09, 0x0D, 0x1B];

const FUNCTION_KEY_CODES: [i32; 20] = [
    0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A,
    0x40, 0x4F, 0x50, 0x5A,
];

const LETTER_KEY_CODES: [i32; 26] = [
    0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, 0x2D, 0x1F, 0x23,
    0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06,
];

const DIGIT_KEY_CODES: [i32; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];

fn key_code_and_character(windows_key_code: i32) -> Option<(i32, u16)> {
    if let Ok(letter) = usize::try_from(windows_key_code - 0x41)
        && letter < LETTER_KEY_CODES.len()
    {
        return Some((LETTER_KEY_CODES[letter], u16::from(b'a') + letter as u16));
    }
    if let Ok(digit) = usize::try_from(windows_key_code - 0x30)
        && digit < DIGIT_KEY_CODES.len()
    {
        return Some((DIGIT_KEY_CODES[digit], u16::from(b'0') + digit as u16));
    }
    if let Ok(function) = usize::try_from(windows_key_code - 0x70)
        && function < 24
    {
        let code = FUNCTION_KEY_CODES.get(function).copied().unwrap_or(0);
        return Some((code, 0xF704 + function as u16));
    }
    let (code, character) = match windows_key_code {
        0x08 => (0x33, 0x7F),
        0x09 => (0x30, 0x09),
        0x0D => (0x24, 0x0D),
        0x1B => (0x35, 0x1B),
        0x20 => (0x31, 0x20),
        0x21 => (0x74, 0xF72C),
        0x22 => (0x79, 0xF72D),
        0x23 => (0x77, 0xF72B),
        0x24 => (0x73, 0xF729),
        0x25 => (0x7B, 0xF702),
        0x26 => (0x7E, 0xF700),
        0x27 => (0x7C, 0xF703),
        0x28 => (0x7D, 0xF701),
        0x2D => (0x72, 0xF727),
        0x2E => (0x75, 0xF728),
        0xBA => (0x29, u16::from(b';')),
        0xBB => (0x18, u16::from(b'=')),
        0xBC => (0x2B, u16::from(b',')),
        0xBD => (0x1B, u16::from(b'-')),
        0xBE => (0x2F, u16::from(b'.')),
        0xBF => (0x2C, u16::from(b'/')),
        0xC0 => (0x32, u16::from(b'`')),
        0xDB => (0x21, u16::from(b'[')),
        0xDC => (0x2A, u16::from(b'\\')),
        0xDD => (0x1E, u16::from(b']')),
        0xDE => (0x27, u16::from(b'\'')),
        0x10 => (0x38, 0),
        0x11 => (0x3B, 0),
        0x12 => (0x3A, 0),
        0x14 => (0x39, 0),
        0x5B => (0x37, 0),
        _ => return None,
    };
    Some((code, character))
}

pub fn native_key(
    kind: KeyKind,
    windows_key_code: i32,
    native_key_code: i32,
    character: u16,
    unmodified_character: u16,
) -> NativeKey {
    let unchanged = NativeKey {
        native_key_code,
        character,
        unmodified_character,
    };
    if native_key_code != 0 {
        return unchanged;
    }
    let translates = match kind {
        KeyKind::RawDown | KeyKind::Up => true,
        KeyKind::Char => CONTROL_CHARACTER_KEYS.contains(&windows_key_code),
    };
    let Some((code, key_character)) = translates
        .then(|| key_code_and_character(windows_key_code))
        .flatten()
    else {
        return unchanged;
    };
    let silent = character == 0 && unmodified_character == 0;
    if silent && !MODIFIER_KEYS.contains(&windows_key_code) {
        return NativeKey {
            native_key_code: code,
            character: key_character,
            unmodified_character: key_character,
        };
    }
    NativeKey {
        native_key_code: code,
        ..unchanged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_as_the_window_sends_it_carries_the_escape_key_code() {
        for kind in [KeyKind::RawDown, KeyKind::Char] {
            assert_eq!(
                native_key(kind, 0x1B, 0, 27, 27),
                NativeKey {
                    native_key_code: 0x35,
                    character: 27,
                    unmodified_character: 27
                }
            );
        }
    }

    #[test]
    fn an_arrow_without_a_character_gets_its_function_key_character_so_it_is_not_a_modifier_change()
    {
        for kind in [KeyKind::RawDown, KeyKind::Up] {
            assert_eq!(
                native_key(kind, 0x28, 0, 0, 0),
                NativeKey {
                    native_key_code: 0x7D,
                    character: 0xF701,
                    unmodified_character: 0xF701
                }
            );
        }
    }

    #[test]
    fn a_letter_release_carries_its_key_code_and_its_lowercase_character() {
        assert_eq!(
            native_key(KeyKind::Up, 0x41, 0, 0, 0),
            NativeKey {
                native_key_code: 0x00,
                character: u16::from(b'a'),
                unmodified_character: u16::from(b'a')
            }
        );
        assert_eq!(native_key(KeyKind::Up, 0x5A, 0, 0, 0).native_key_code, 0x06);
        assert_eq!(
            native_key(KeyKind::RawDown, 0x37, 0, 0, 0).native_key_code,
            0x1A
        );
    }

    #[test]
    fn a_modifier_key_keeps_no_character_so_it_stays_a_modifier_change() {
        let shift = native_key(KeyKind::RawDown, 0x10, 0, 0, 0);
        assert_eq!(shift.native_key_code, 0x38);
        assert_eq!((shift.character, shift.unmodified_character), (0, 0));
    }

    #[test]
    fn typed_text_and_a_native_code_already_set_are_left_alone() {
        let typed = native_key(KeyKind::Char, 0x61, 0, 0x61, 0x61);
        assert_eq!(typed.native_key_code, 0);
        let preset = native_key(KeyKind::RawDown, 0x1B, 0x35, 27, 27);
        assert_eq!(preset.native_key_code, 0x35);
    }

    #[test]
    fn function_keys_map_to_their_mac_key_codes_and_characters() {
        let f1 = native_key(KeyKind::RawDown, 0x70, 0, 0, 0);
        assert_eq!((f1.native_key_code, f1.character), (0x7A, 0xF704));
        let f12 = native_key(KeyKind::RawDown, 0x7B, 0, 0, 0);
        assert_eq!((f12.native_key_code, f12.character), (0x6F, 0xF70F));
    }
}
