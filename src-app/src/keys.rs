use gpui::Keystroke;

pub(crate) fn is_shift_enter(keystroke: &Keystroke, option_as_meta: bool) -> bool {
    let alt = keystroke.modifiers.alt && option_as_meta;
    keystroke.key == "enter" && keystroke.modifiers.shift && !keystroke.modifiers.control && !alt
}

pub fn default_option_as_meta() -> bool {
    !cfg!(target_os = "macos")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_enter_respects_option_as_meta() {
        let parse = |text| Keystroke::parse(text).expect("valid keystroke");
        assert!(is_shift_enter(&parse("shift-enter"), true));
        assert!(is_shift_enter(&parse("alt-shift-enter"), false));
        assert!(!is_shift_enter(&parse("alt-shift-enter"), true));
        assert!(!is_shift_enter(&parse("ctrl-shift-enter"), false));
        assert!(!is_shift_enter(&parse("enter"), false));
    }
}
