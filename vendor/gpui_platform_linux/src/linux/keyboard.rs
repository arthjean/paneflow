use std::rc::Rc;

use gpui::{DummyKeyboardMapper, PlatformKeyboardLayout, PlatformKeyboardMapper, SharedString};
#[cfg(any(feature = "wayland", feature = "x11"))]
use gpui::{KeybindingKeystroke, Keystroke, Modifiers};
#[cfg(any(feature = "wayland", feature = "x11"))]
use gpui_util::collections::FxHashMap;
#[cfg(any(feature = "wayland", feature = "x11"))]
use xkbcommon::xkb::{self, State};

#[cfg(any(feature = "wayland", feature = "x11"))]
use super::keystroke_from_xkb;

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) enum ImeInput {
    InsertText(String),
    CommitOnPointerPress(String),
    SetMarkedText(String, Option<std::ops::Range<usize>>),
    UnmarkText,
    DeleteText,
    /// Empties the marked text, and leaves a field without any alone.
    ClearMarkedText,
}

#[cfg(any(feature = "wayland", feature = "x11"))]
impl ImeInput {
    /// An empty preedit can arrive while nothing is being composed. XIM sends
    /// one after a pointer press has ended the composition, and a Wayland
    /// compositor may send one with every `done`. The field may have a
    /// selection by then, which an empty `SetMarkedText` would delete.
    pub(crate) fn from_preedit(text: String, selection: Option<std::ops::Range<usize>>) -> Self {
        if text.is_empty() {
            Self::ClearMarkedText
        } else {
            Self::SetMarkedText(text, selection)
        }
    }

    pub(crate) fn dispatch(self, handler: &mut gpui::PlatformInputHandler) {
        match self {
            Self::InsertText(text) => handler.replace_text_in_range(None, &text),
            Self::CommitOnPointerPress(text) => handler.commit_text_on_pointer_press(&text),
            Self::SetMarkedText(text, selection) => {
                handler.replace_and_mark_text_in_range(None, &text, selection);
            }
            Self::UnmarkText => handler.unmark_text(),
            Self::DeleteText => {
                if let Some(marked) = handler.marked_text_range() {
                    handler.replace_text_in_range(Some(marked), "");
                }
            }
            Self::ClearMarkedText => {
                if handler.marked_text_range().is_some() {
                    handler.replace_and_mark_text_in_range(None, "", None);
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct LinuxKeyboardLayout {
    name: SharedString,
    mapper: Option<Rc<dyn PlatformKeyboardMapper>>,
}

impl PlatformKeyboardLayout for LinuxKeyboardLayout {
    fn id(&self) -> &str {
        &self.name
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        self.mapper
            .clone()
            .unwrap_or_else(|| Rc::new(DummyKeyboardMapper))
    }
}

impl LinuxKeyboardLayout {
    pub(crate) fn new(name: SharedString) -> Self {
        Self { name, mapper: None }
    }

    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) fn with_mapper(mut self, mapper: LinuxKeyboardMapper) -> Self {
        self.mapper = Some(Rc::new(mapper));
        self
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
    digit_row: FxHashMap<&'static str, Keystroke>,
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

        let mut digit_row = FxHashMap::default();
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

    fn get_key_equivalents(&self) -> Option<&FxHashMap<char, char>> {
        None
    }
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod tests {
    use super::ImeInput;
    use gpui::{
        App, Bounds, Empty, InputHandler, Pixels, PlatformInputHandler, Point, TestAppContext,
        UTF16Selection, Window,
    };
    use std::{cell::RefCell, ops::Range, rc::Rc};

    /// An ASCII field, so that bytes and UTF-16 units agree.
    #[derive(Clone, Debug, PartialEq)]
    struct Field {
        text: String,
        selected: Range<usize>,
        marked: Option<Range<usize>>,
    }

    #[derive(Debug, PartialEq)]
    enum Edit {
        Replace,
        ReplaceAndMark,
    }

    #[derive(Clone)]
    struct Handler {
        field: Rc<RefCell<Field>>,
        edits: Rc<RefCell<Vec<Edit>>>,
    }

    impl Handler {
        fn replace(&self, range: Option<Range<usize>>, text: &str, mark: bool) {
            let mut field = self.field.borrow_mut();
            let range = range
                .or(field.marked.take())
                .unwrap_or(field.selected.clone());
            field.text.replace_range(range.clone(), text);
            let end = range.start + text.len();
            field.selected = end..end;
            field.marked = (mark && !text.is_empty()).then_some(range.start..end);
        }
    }

    impl InputHandler for Handler {
        fn selected_text_range(
            &mut self,
            _: bool,
            _: &mut Window,
            _: &mut App,
        ) -> Option<UTF16Selection> {
            Some(UTF16Selection {
                range: self.field.borrow().selected.clone(),
                reversed: false,
            })
        }

        fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
            self.field.borrow().marked.clone()
        }

        fn text_for_range(
            &mut self,
            range: Range<usize>,
            _: &mut Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<String> {
            self.field.borrow().text.get(range).map(Into::into)
        }

        fn replace_text_in_range(
            &mut self,
            range: Option<Range<usize>>,
            text: &str,
            _: &mut Window,
            _: &mut App,
        ) {
            self.edits.borrow_mut().push(Edit::Replace);
            self.replace(range, text, false);
        }

        fn replace_and_mark_text_in_range(
            &mut self,
            range: Option<Range<usize>>,
            text: &str,
            _: Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) {
            self.edits.borrow_mut().push(Edit::ReplaceAndMark);
            self.replace(range, text, true);
        }

        fn unmark_text(&mut self, _: &mut Window, _: &mut App) {
            self.field.borrow_mut().marked = None;
        }

        fn bounds_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<Bounds<Pixels>> {
            None
        }

        fn character_index_for_point(
            &mut self,
            _: Point<Pixels>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<usize> {
            None
        }
    }

    fn handler(cx: &mut TestAppContext, field: Field) -> (PlatformInputHandler, Handler) {
        let handler = Handler {
            field: Rc::new(RefCell::new(field)),
            edits: Rc::default(),
        };
        let window = cx.add_window(|_, _| Empty);
        let cx = window
            .update(cx, |_, window, cx| window.to_async(cx))
            .unwrap();
        (
            PlatformInputHandler::new(cx, Box::new(handler.clone())),
            handler,
        )
    }

    fn composing() -> Field {
        Field {
            text: "kanaABCDE".into(),
            selected: 4..4,
            marked: Some(0..4),
        }
    }

    #[gpui::test]
    fn clearing_the_preedit_after_a_press_keeps_the_selection(cx: &mut TestAppContext) {
        let (mut platform, handler) = handler(cx, composing());
        // A shift-click while composing: the press unmarks, the click selects,
        // and then the input method's answer to the reset arrives.
        ImeInput::UnmarkText.dispatch(&mut platform);
        handler.field.borrow_mut().selected = 4..9;
        ImeInput::from_preedit(String::new(), None).dispatch(&mut platform);
        let expected = Field {
            text: "kanaABCDE".into(),
            selected: 4..9,
            marked: None,
        };
        assert_eq!(*handler.field.borrow(), expected);
        assert_eq!(*handler.edits.borrow(), []);
    }

    /// Treeland sends `preedit_string("", 0, 0)` with every `done`, and fcitx5
    /// causes one each time the cursor rectangle changes.
    #[gpui::test]
    fn an_empty_preedit_without_a_composition_keeps_the_selection(cx: &mut TestAppContext) {
        let field = Field {
            text: "ABCDE".into(),
            selected: 1..4,
            marked: None,
        };
        let (mut platform, handler) = handler(cx, field.clone());
        ImeInput::from_preedit(String::new(), Some(0..0)).dispatch(&mut platform);
        assert_eq!(*handler.field.borrow(), field);
        assert_eq!(*handler.edits.borrow(), []);
    }

    /// Fields may report `replace_text_in_range` as an edit of the document,
    /// which cancelling a composition is not.
    #[gpui::test]
    fn clearing_the_preedit_removes_the_marked_text(cx: &mut TestAppContext) {
        let (mut platform, handler) = handler(cx, composing());
        ImeInput::from_preedit("kan".into(), None).dispatch(&mut platform);
        assert_eq!(handler.field.borrow().marked, Some(0..3));
        ImeInput::from_preedit(String::new(), None).dispatch(&mut platform);
        let expected = Field {
            text: "ABCDE".into(),
            selected: 0..0,
            marked: None,
        };
        assert_eq!(*handler.field.borrow(), expected);
        assert_eq!(
            *handler.edits.borrow(),
            [Edit::ReplaceAndMark, Edit::ReplaceAndMark]
        );
    }

    #[cfg(feature = "x11")]
    mod xim {
        use super::{Field, Handler, ImeInput, composing, handler};
        use crate::linux::x11::XimComposition;
        use gpui::{PlatformInputHandler, TestAppContext};

        /// The server time wraps around right after the click.
        const PRESSED_AT: u32 = u32::MAX;

        /// Composes "kana" before "ABCDE", then shift-clicks the end.
        fn shift_click_while_composing(
            cx: &mut TestAppContext,
        ) -> (PlatformInputHandler, Handler, XimComposition) {
            let field = Field {
                text: "ABCDE".into(),
                selected: 0..0,
                marked: None,
            };
            let (mut platform, handler) = handler(cx, field);
            let mut composition = XimComposition::default();
            composition.preedit("kana".into()).dispatch(&mut platform);
            assert_eq!(*handler.field.borrow(), composing());
            composition.keep_on_press(PRESSED_AT);
            composition.reset();
            ImeInput::UnmarkText.dispatch(&mut platform);
            handler.field.borrow_mut().selected = 4..9;
            (platform, handler, composition)
        }

        fn commit(
            composition: &mut XimComposition,
            text: &str,
            platform: &mut PlatformInputHandler,
        ) {
            if let Some(input) = composition.commit(text.into()) {
                input.dispatch(platform);
            }
        }

        /// IBus answers the reset with an empty preedit and a commit.
        #[gpui::test]
        fn committing_the_preedit_after_a_press_keeps_the_selection(cx: &mut TestAppContext) {
            let (mut platform, handler, mut composition) = shift_click_while_composing(cx);
            // The Shift of the click can still be on its way back, and a key that
            // the engine makes up has no time.
            composition.key_returned(PRESSED_AT - 1);
            composition.key_returned(x11rb::CURRENT_TIME);
            composition.preedit(String::new()).dispatch(&mut platform);
            commit(&mut composition, "kana", &mut platform);
            let expected = Field {
                text: "kanaABCDE".into(),
                selected: 4..9,
                marked: None,
            };
            assert_eq!(*handler.field.borrow(), expected);

            // Only the answer to the reset is dropped.
            commit(&mut composition, "kana", &mut platform);
            assert_eq!(handler.field.borrow().text, "kanakana");
        }

        /// fcitx5 doesn't commit after a reset, so the next commit is new text.
        #[gpui::test]
        fn text_committed_after_a_press_is_inserted(cx: &mut TestAppContext) {
            type Step = fn(&mut XimComposition, &mut PlatformInputHandler);
            let other_text: Step = |composition, platform| commit(composition, "x", platform);
            let after_key: Step = |composition, platform| {
                composition.key_returned(PRESSED_AT.wrapping_add(2));
                commit(composition, "kana", platform);
            };
            let after_preedit: Step = |composition, platform| {
                composition.preedit("ka".into()).dispatch(platform);
                commit(composition, "kana", platform);
            };
            for (step, expected) in [
                (other_text, "kanax"),
                (after_key, "kanakana"),
                (after_preedit, "kanakana"),
            ] {
                let (mut platform, handler, mut composition) = shift_click_while_composing(cx);
                composition.preedit(String::new()).dispatch(&mut platform);
                step(&mut composition, &mut platform);
                assert_eq!(handler.field.borrow().text, expected);
            }
        }
    }
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod digit_row_tests {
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
