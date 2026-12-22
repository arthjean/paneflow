#[cfg(any(feature = "wayland", feature = "x11"))]
use collections::HashMap;
#[cfg(any(feature = "wayland", feature = "x11"))]
use gpui::{KeybindingKeystroke, Keystroke, Modifiers, PlatformKeyboardMapper};
use gpui::{PlatformKeyboardLayout, SharedString};
#[cfg(any(feature = "wayland", feature = "x11"))]
use xkbcommon::xkb::{self, State};

#[cfg(any(feature = "wayland", feature = "x11"))]
use super::keystroke_from_xkb;

#[derive(Clone)]
pub(crate) struct LinuxKeyboardLayout {
    name: SharedString,
}

impl PlatformKeyboardLayout for LinuxKeyboardLayout {
    fn id(&self) -> &str {
        &self.name
    }

    fn name(&self) -> &str {
        &self.name
    }
}

impl LinuxKeyboardLayout {
    pub(crate) fn new(name: SharedString) -> Self {
        Self { name }
    }
}

/// The XKB keycodes of the digit row, with what a US layout types there without and with Shift.
#[cfg(any(feature = "wayland", feature = "x11"))]
const US_DIGIT_ROW: [(u32, &str, &str); 10] = [
    (10, "1", "!"),
    (11, "2", "@"),
    (12, "3", "#"),
    (13, "4", "$"),
    (14, "5", "%"),
    (15, "6", "^"),
    (16, "7", "&"),
    (17, "8", "*"),
    (18, "9", "("),
    (19, "0", ")"),
];

/// Maps the US digit row to what the same keys send on the current layout, so that the app can
/// tell which key bears a digit on a layout that types digits with Shift.
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) struct LinuxKeyboardMapper {
    digit_row: HashMap<&'static str, Keystroke>,
}

#[cfg(any(feature = "wayland", feature = "x11"))]
impl LinuxKeyboardMapper {
    pub(crate) fn new(state: &State) -> Self {
        let keymap = state.get_keymap();
        let layout = state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        let shift = 1u32
            .checked_shl(keymap.mod_get_index(xkb::MOD_NAME_SHIFT))
            .unwrap_or(0);
        let mut unshifted = State::new(&keymap);
        unshifted.update_mask(0, 0, 0, 0, 0, layout);
        let mut shifted = State::new(&keymap);
        shifted.update_mask(shift, 0, 0, 0, 0, layout);

        let mut digit_row = HashMap::default();
        for (keycode, us_key, us_shifted_key) in US_DIGIT_ROW {
            let key = keystroke_from_xkb(&unshifted, Modifiers::none(), keycode.into());
            let shifted_key = keystroke_from_xkb(&shifted, Modifiers::shift(), keycode.into());
            digit_row.insert(us_key, key);
            digit_row.insert(us_shifted_key, shifted_key);
        }
        Self { digit_row }
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
impl PlatformKeyboardMapper for LinuxKeyboardMapper {
    fn map_key_equivalent(
        &self,
        mut keystroke: Keystroke,
        use_key_equivalents: bool,
    ) -> KeybindingKeystroke {
        if use_key_equivalents && let Some(sent) = self.digit_row.get(keystroke.key.as_str()) {
            keystroke.key = sent.key.clone();
            keystroke.key_char = sent.key_char.clone();
        }
        KeybindingKeystroke::from_keystroke(keystroke)
    }

    fn get_key_equivalents(&self) -> Option<&HashMap<char, char>> {
        None
    }
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod tests {
    use super::*;
    use crate::linux::new_xkb_context;

    const TWO_LAYOUTS: &str = r#"
xkb_keymap {
    xkb_keycodes "test" {
        minimum = 8;
        maximum = 255;
        <LFSH> = 50;
        <AE01> = 10; <AE02> = 11; <AE03> = 12; <AE04> = 13; <AE05> = 14;
        <AE06> = 15; <AE07> = 16; <AE08> = 17; <AE09> = 18; <AE10> = 19;
    };
    xkb_types "test" {
        virtual_modifiers Alt;
        type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
        type "TWO_LEVEL" {
            modifiers = Shift;
            map[Shift] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Shift";
        };
    };
    xkb_compatibility "test" {
        interpret Any + AnyOf(all) { action = SetMods(modifiers = modMapMods, clearLocks); };
    };
    xkb_symbols "test" {
        name[group1] = "English (US)";
        name[group2] = "French";
        key <LFSH> { [ Shift_L ] };
        key <AE01> { [ 1, exclam ], [ ampersand, 1 ] };
        key <AE02> { [ 2, at ], [ eacute, 2 ] };
        key <AE03> { [ 3, numbersign ], [ quotedbl, 3 ] };
        key <AE04> { [ 4, dollar ], [ apostrophe, 4 ] };
        key <AE05> { [ 5, percent ], [ parenleft, 5 ] };
        key <AE06> { [ 6, asciicircum ], [ minus, 6 ] };
        key <AE07> { [ 7, ampersand ], [ egrave, 7 ] };
        key <AE08> { [ 8, asterisk ], [ underscore, 8 ] };
        key <AE09> { [ 9, parenleft ], [ ccedilla, 9 ] };
        key <AE10> { [ 0, parenright ], [ agrave, 0 ] };
        modifier_map Shift { <LFSH> };
    };
};
"#;

    fn mapped(layout: u32, keys: &str) -> Vec<String> {
        let context = new_xkb_context().expect("an XKB context");
        let keymap = xkb::Keymap::new_from_string(
            &context,
            TWO_LAYOUTS.to_string(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("the keymap compiles");
        let mut state = State::new(&keymap);
        state.update_mask(0, 0, 0, 0, 0, layout);
        let mapper = LinuxKeyboardMapper::new(&state);
        keys.chars()
            .map(|key| {
                let keystroke = Keystroke {
                    modifiers: Modifiers::control(),
                    key: key.to_string(),
                    key_char: None,
                };
                let kept = mapper.map_key_equivalent(keystroke.clone(), false);
                assert_eq!(kept.inner(), &keystroke);
                let mapped = mapper.map_key_equivalent(keystroke, true);
                assert_eq!(mapped.inner().modifiers, Modifiers::control());
                if mapped.inner().key == "eacute" {
                    assert_eq!(mapped.inner().key_char.as_deref(), Some("é"));
                }
                mapped.inner().key.clone()
            })
            .collect()
    }

    #[test]
    fn the_digit_row_maps_to_what_its_keys_send_on_the_active_layout() {
        assert_eq!(
            mapped(1, "1234567890"),
            [
                "&", "eacute", "\"", "'", "(", "-", "egrave", "_", "ccedilla", "agrave"
            ]
        );
        assert_eq!(
            mapped(1, "!@#$%^&*()"),
            ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"]
        );
    }

    #[test]
    fn a_layout_that_types_digits_without_shift_maps_them_to_themselves() {
        for row in ["1234567890", "!@#$%^&*()"] {
            assert_eq!(mapped(0, row).concat(), row);
        }
    }

    #[test]
    fn a_key_outside_the_digit_row_is_left_alone() {
        assert_eq!(mapped(1, "a-=/").concat(), "a-=/");
    }
}
