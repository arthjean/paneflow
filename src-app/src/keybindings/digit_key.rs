use gpui::{App, Keystroke, Modifiers};

use super::apply::SHIFTED_SYMBOLS;

#[cfg(test)]
impl gpui::Global for super::keyboards::Keyboard {}

fn sent_by_us_key(us_key: &str, cx: &App) -> Keystroke {
    #[cfg(test)]
    if let Some(keyboard) = cx.try_global::<super::keyboards::Keyboard>() {
        return keyboard.sent_by_us_key(us_key);
    }
    let us = Keystroke {
        modifiers: Modifiers::none(),
        key: us_key.to_string(),
        key_char: None,
    };
    let sent = cx.keyboard_mapper().map_key_equivalent(us, true);
    sent.inner().clone()
}

fn sent_without_shift(digit: &str, cx: &App) -> Option<Keystroke> {
    let (_, us_shifted) = SHIFTED_SYMBOLS
        .into_iter()
        .find(|(us_key, _)| *us_key == digit && is_digit(us_key))?;
    let sent = sent_by_us_key(digit, cx);
    (sent.key != digit && sent_by_us_key(us_shifted, cx).key == digit).then_some(sent)
}

pub fn needs_shift(digit: &str, cx: &App) -> bool {
    sent_without_shift(digit, cx).is_some()
}

fn is_digit(key: &str) -> bool {
    key.len() == 1 && key.as_bytes()[0].is_ascii_digit()
}

fn is_a_shortcut_without_shift(modifiers: Modifiers) -> bool {
    !modifiers.shift && (modifiers.control || modifiers.alt || modifiers.platform)
}

pub fn digit_of_the_key(typed: &Keystroke, cx: &App) -> Option<Keystroke> {
    if typed.modifiers.modified() {
        as_digit_shortcut(typed, cx)
    } else {
        digit_sent_with_shift(typed, cx)
    }
}

fn digit_on_the_key_of(typed: &Keystroke, cx: &App) -> Option<Keystroke> {
    if !is_a_shortcut_without_shift(typed.modifiers) {
        return None;
    }
    digit_sent_with_shift(typed, cx)
}

fn digit_sent_with_shift(typed: &Keystroke, cx: &App) -> Option<Keystroke> {
    if a_numpad_operator_is_down() {
        return None;
    }
    SHIFTED_SYMBOLS
        .into_iter()
        .map(|(us_key, _)| us_key)
        .find(|us_key| sent_without_shift(us_key, cx).is_some_and(|sent| sent.key == typed.key))
        .map(|digit| Keystroke {
            modifiers: typed.modifiers,
            key: digit.to_string(),
            key_char: None,
        })
}

pub fn as_digit_shortcut(typed: &Keystroke, cx: &App) -> Option<Keystroke> {
    digit_on_the_key_of(typed, cx).filter(|digit| !types_text(digit, cx))
}

pub fn digit_shortcut_lost_to_text(typed: &Keystroke, cx: &App) -> Option<Keystroke> {
    digit_on_the_key_of(typed, cx).filter(|digit| types_text(digit, cx))
}

pub enum DigitKey {
    TypesText,
    Sends(Keystroke),
}

pub fn digit_key_without_shift(shortcut: &Keystroke, cx: &App) -> Option<DigitKey> {
    if !is_a_shortcut_without_shift(shortcut.modifiers) {
        return None;
    }
    let sent = sent_without_shift(&shortcut.key, cx)?;
    Some(if types_text(shortcut, cx) {
        DigitKey::TypesText
    } else {
        DigitKey::Sends(Keystroke {
            modifiers: shortcut.modifiers,
            ..sent
        })
    })
}

pub fn us_symbol_of_a_shifted_digit(shortcut: &Keystroke, cx: &App) -> Option<Keystroke> {
    let without_shift = Modifiers {
        shift: false,
        ..shortcut.modifiers
    };
    if !shortcut.modifiers.shift || !is_a_shortcut_without_shift(without_shift) {
        return None;
    }
    sent_without_shift(&shortcut.key, cx)?;
    SHIFTED_SYMBOLS
        .into_iter()
        .find(|(digit, _)| *digit == shortcut.key)
        .map(|(_, symbol)| Keystroke {
            modifiers: without_shift,
            key: symbol.to_string(),
            key_char: None,
        })
}

pub fn types_a_character(raw: &str, cx: &App) -> bool {
    super::apply::written_keystroke(raw).is_some_and(|keystroke| {
        types_text(&keystroke, cx) || digit_shortcut_lost_to_text(&keystroke, cx).is_some()
    })
}

pub fn types_text(digit: &Keystroke, cx: &App) -> bool {
    let modifiers = digit.modifiers;
    if !(modifiers.control && modifiers.alt && is_digit(&digit.key)) {
        return false;
    }
    #[cfg(test)]
    if let Some(keyboard) = cx.try_global::<super::keyboards::Keyboard>() {
        return keyboard.types_text_with_ctrl_alt(&digit.key, modifiers.shift);
    }
    let _ = cx;
    ctrl_alt_types_text(&digit.key, modifiers.shift)
}

#[cfg(windows)]
fn ctrl_alt_types_text(digit: &str, shift: bool) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MAPVK_VK_TO_VSC, MapVirtualKeyW, ToUnicode, VK_CONTROL, VK_MENU, VK_SHIFT,
    };

    const LEAVE_THE_KEYBOARD_STATE_ALONE: u32 = 0x5;
    const DOWN: u8 = 0x80;

    let [digit] = digit.as_bytes() else {
        return false;
    };
    let virtual_key = u32::from(*digit);
    let mut keys = [0u8; 256];
    keys[usize::from(VK_CONTROL)] = DOWN;
    keys[usize::from(VK_MENU)] = DOWN;
    keys[usize::from(VK_SHIFT)] = if shift { DOWN } else { 0 };
    let mut text = [0u16; 8];
    let length = unsafe {
        ToUnicode(
            virtual_key,
            MapVirtualKeyW(virtual_key, MAPVK_VK_TO_VSC),
            keys.as_ptr(),
            text.as_mut_ptr(),
            text.len() as i32,
            LEAVE_THE_KEYBOARD_STATE_ALONE,
        )
    };
    length < 0 || (length > 0 && text[0] >= u16::from(b' '))
}

#[cfg(not(windows))]
fn ctrl_alt_types_text(_digit: &str, _shift: bool) -> bool {
    false
}

#[cfg(windows)]
fn a_numpad_operator_is_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_DIVIDE, VK_MULTIPLY};

    (VK_MULTIPLY..=VK_DIVIDE).any(|key| unsafe { GetKeyState(i32::from(key)) } < 0)
}

#[cfg(not(windows))]
fn a_numpad_operator_is_down() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::keyboards::{AZERTY, KEYBOARDS};

    #[gpui::test]
    fn a_shortcut_reads_as_the_digit_of_its_key_unless_it_types_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let ctrl_alt = Modifiers {
            alt: true,
            ..Modifiers::control()
        };
        for keyboard in KEYBOARDS {
            cx.set_global(keyboard);
            for printed in 0..10 {
                for modifiers in [
                    Modifiers::control(),
                    Modifiers::alt(),
                    Modifiers::command(),
                    ctrl_alt,
                ] {
                    let typed = keyboard.press(printed, modifiers);
                    let digit = Some(Keystroke {
                        modifiers,
                        key: printed.to_string(),
                        key_char: None,
                    });
                    let (read, lost) = cx.read(|cx| {
                        (
                            as_digit_shortcut(&typed.keystroke, cx),
                            digit_shortcut_lost_to_text(&typed.keystroke, cx),
                        )
                    });
                    let expected = if typed.prefer_character_input {
                        (None, digit)
                    } else {
                        (digit, None)
                    };
                    assert_eq!((read, lost), expected, "{} {typed:?}", keyboard.name);
                }
                let text = keyboard.press(printed, Modifiers::none()).keystroke;
                assert_eq!(cx.read(|cx| as_digit_shortcut(&text, cx)), None);
            }
        }
        cx.set_global(AZERTY[0]);
        for key in ["1", "a", ")", "=", "$", "enter", "subtract"] {
            let typed = Keystroke {
                modifiers: Modifiers::control(),
                key: key.into(),
                key_char: None,
            };
            assert_eq!(cx.read(|cx| as_digit_shortcut(&typed, cx)), None, "{key}");
        }
    }

    #[gpui::test]
    fn a_layout_that_types_digits_without_shift_reads_every_symbol_as_itself(
        cx: &mut gpui::TestAppContext,
    ) {
        for (key, us_shifted) in SHIFTED_SYMBOLS {
            for key in [key, us_shifted] {
                let typed = Keystroke {
                    modifiers: Modifiers::control(),
                    key: key.into(),
                    key_char: None,
                };
                assert_eq!(cx.read(|cx| as_digit_shortcut(&typed, cx)), None, "{key}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_french_layout_sends_what_the_azerty_keyboard_of_the_tests_sends() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            ActivateKeyboardLayout, GetKeyboardLayout, GetKeyboardLayoutList,
        };

        const FRENCH: usize = 0x040C_040C;

        let mut installed = [std::ptr::null_mut(); 64];
        let count = unsafe { GetKeyboardLayoutList(64, installed.as_mut_ptr()) } as usize;
        let before = unsafe { GetKeyboardLayout(0) };
        let french = installed[..count]
            .iter()
            .find(|layout| layout.addr() == FRENCH);
        let Some(french) = french else {
            eprintln!("SKIPPED: the French layout is not installed in this session");
            return;
        };
        unsafe { ActivateKeyboardLayout(*french, 0) };
        assert_eq!(unsafe { GetKeyboardLayout(0) }, *french);

        let mapper = gpui_platform::current_platform(true)
            .keyboard_layout()
            .mapper();
        let sent = |us_key: &str| {
            let us = Keystroke {
                modifiers: Modifiers::none(),
                key: us_key.into(),
                key_char: None,
            };
            mapper.map_key_equivalent(us, true).inner().key.clone()
        };
        let read: Vec<_> = SHIFTED_SYMBOLS
            .into_iter()
            .filter(|(us_key, _)| is_digit(us_key))
            .map(|(digit, us_shifted)| {
                (
                    [sent(digit), sent(us_shifted)],
                    [false, true].map(|shift| ctrl_alt_types_text(digit, shift)),
                )
            })
            .collect();

        unsafe { ActivateKeyboardLayout(before, 0) };
        let expected: Vec<_> = SHIFTED_SYMBOLS
            .into_iter()
            .filter(|(us_key, _)| is_digit(us_key))
            .map(|(digit, us_shifted)| {
                (
                    [digit, us_shifted].map(|key| AZERTY[0].sent_by_us_key(key).key),
                    [false, true].map(|shift| AZERTY[0].types_text_with_ctrl_alt(digit, shift)),
                )
            })
            .collect();
        assert_eq!(read, expected);
    }
}
