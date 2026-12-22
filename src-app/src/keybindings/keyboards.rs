use gpui::{KeyDownEvent, Keystroke, Modifiers};

const US_SHIFTED_DIGIT_ROW: &str = ")!@#$%^&*(";
const AZERTY_ROW: [&str; 10] = ["à", "&", "é", "\"", "'", "(", "-", "è", "_", "ç"];
const BELGIAN_ROW: [&str; 10] = ["à", "&", "é", "\"", "'", "(", "§", "è", "!", "ç"];

#[derive(Clone, Copy, Debug)]
pub struct Keyboard {
    pub name: &'static str,
    unshifted: [&'static str; 10],
    linux_names: Option<[&'static str; 10]>,
    ctrl_alt_text: &'static str,
    ctrl_alt_shift_text: &'static str,
}

const fn keyboard(
    name: &'static str,
    unshifted: [&'static str; 10],
    ctrl_alt_text: &'static str,
) -> Keyboard {
    Keyboard {
        name,
        unshifted,
        linux_names: None,
        ctrl_alt_text,
        ctrl_alt_shift_text: "",
    }
}

pub const AZERTY: [Keyboard; 5] = [
    keyboard("Windows, French", AZERTY_ROW, "234567890"),
    keyboard("Windows, Belgian", BELGIAN_ROW, "12345690"),
    Keyboard {
        linux_names: Some([
            "agrave", "&", "eacute", "\"", "'", "(", "-", "egrave", "_", "ccedilla",
        ]),
        ..keyboard("Linux, French", AZERTY_ROW, "")
    },
    keyboard("macOS, French", BELGIAN_ROW, ""),
    keyboard("macOS, French - PC", AZERTY_ROW, ""),
];

pub const MACOS_FRENCH_PC: Keyboard = AZERTY[4];
pub const MACOS_CZECH: Keyboard = keyboard(
    "macOS, Czech",
    ["é", "+", "ě", "š", "č", "ř", "ž", "ý", "á", "í"],
    "",
);
pub const MACOS_SLOVAK: Keyboard = keyboard(
    "macOS, Slovak",
    ["é", "+", "ľ", "š", "č", "ť", "ž", "ý", "á", "í"],
    "",
);

pub const KEYBOARDS: [Keyboard; 15] = [
    AZERTY[0],
    AZERTY[1],
    AZERTY[2],
    AZERTY[3],
    AZERTY[4],
    MACOS_CZECH,
    MACOS_SLOVAK,
    keyboard(
        "Windows, Lithuanian Standard",
        [")", "!", "-", "/", ";", ":", ",", ".", "=", "("],
        "1234567890",
    ),
    keyboard(
        "Windows, Russian (Typewriter)",
        ["%", "№", "-", "/", "\"", ":", ",", ".", "_", "?"],
        "8",
    ),
    keyboard(
        "Windows, Mongolian Cyrillic",
        ["?", "№", "-", "\"", "₮", ":", ".", "_", ",", "%"],
        "",
    ),
    Keyboard {
        ctrl_alt_shift_text: "12345890",
        ..keyboard(
            "Windows, French (BÉPO)",
            ["*", "\"", "«", "»", "(", ")", "@", "+", "-", "/"],
            "1234567890",
        )
    },
    Keyboard {
        ctrl_alt_shift_text: "123456890",
        ..keyboard(
            "Windows, French (Standard, AZERTY)",
            ["»", "à", "é", "è", "ê", "(", ")", "‘", "’", "«"],
            "1234567890",
        )
    },
    keyboard(
        "Windows, Czech",
        ["é", "+", "ě", "š", "č", "ř", "ž", "ý", "á", "í"],
        "1234567890",
    ),
    keyboard(
        "Windows, Slovak",
        ["é", "+", "ľ", "š", "č", "ť", "ž", "ý", "á", "í"],
        "1234567890",
    ),
    keyboard(
        "Windows, Georgian",
        ["/", "!", "?", "№", "§", "%", ":", ".", ";", ","],
        "",
    ),
];

impl Keyboard {
    pub fn sent_by_us_key(&self, us_key: &str) -> Keystroke {
        if let Ok(digit) = us_key.parse::<usize>() {
            return self.press(digit, Modifiers::none()).keystroke;
        }
        Keystroke {
            modifiers: Modifiers::none(),
            key: US_SHIFTED_DIGIT_ROW
                .find(us_key)
                .map_or_else(|| us_key.to_string(), |digit| digit.to_string()),
            key_char: None,
        }
    }

    pub fn types_text_with_ctrl_alt(&self, digit: &str, shift: bool) -> bool {
        if shift {
            self.ctrl_alt_shift_text.contains(digit)
        } else {
            self.ctrl_alt_text.contains(digit)
        }
    }

    pub fn press(&self, digit: usize, modifiers: Modifiers) -> KeyDownEvent {
        let printed = self.unshifted[digit];
        let has_a_control_code = modifiers.control && printed == "_";
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: self
                    .linux_names
                    .map_or(printed, |names| names[digit])
                    .to_string(),
                key_char: (self.linux_names.is_some() && !has_a_control_code)
                    .then(|| printed.to_string()),
            },
            is_held: false,
            prefer_character_input: modifiers.control
                && modifiers.alt
                && self.types_text_with_ctrl_alt(&digit.to_string(), modifiers.shift),
        }
    }

    pub fn press_with_shift(&self, digit: usize, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: digit.to_string(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: modifiers.control
                && modifiers.alt
                && self.types_text_with_ctrl_alt(&digit.to_string(), true),
        }
    }
}
