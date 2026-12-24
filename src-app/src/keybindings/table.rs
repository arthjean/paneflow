use gpui::{App, KeyBindingContextPredicate, KeyContext, KeyDownEvent, Keystroke};
use paneflow_api::methods::config::{BindingTarget, ClientBinding, ClientKeymap, KeymapMode};
use paneflow_host::client_key::Chord;

use super::ShortcutEntry;
use super::digit_key::{self, DigitKey};

const A_DEFAULT_ON_THE_SYMBOL_BEATS_THE_DIGIT: bool = true;

#[derive(Clone, Debug)]
pub struct TypedShortcut {
    as_typed: Keystroke,
    as_digit: Option<Keystroke>,
}

impl TypedShortcut {
    pub fn within_a_sequence(event: &KeyDownEvent, cx: &App) -> PressedKey {
        let typed = &event.keystroke;
        let mut in_character = typed.key_char.iter().flat_map(|text| text.chars());
        let character = match (in_character.next(), in_character.next()) {
            (Some(c), None) if !c.is_alphabetic() => Chord::parse(c.encode_utf8(&mut [0; 4])),
            _ => None,
        };
        let as_digit = digit_key::digit_of_the_key(typed, cx);
        let as_typed = named_by_its_character(typed);
        let mut chords = Vec::new();
        let found = [
            chord_of(&as_typed),
            character,
            as_digit.as_ref().and_then(chord_of),
        ];
        for chord in found.into_iter().flatten() {
            if !chords.contains(&chord) {
                chords.push(chord);
            }
        }
        PressedKey {
            chords,
            shown: super::format_keystroke(&as_typed.unparse(super::host_os())),
        }
    }

    pub fn read(typed: &Keystroke, cx: &App) -> Self {
        Self {
            as_typed: named_by_its_character(typed),
            as_digit: digit_key::as_digit_shortcut(typed, cx),
        }
    }

    pub fn pressed(event: &KeyDownEvent, cx: &App) -> Self {
        let typed = Self::read(&event.keystroke, cx);
        Self {
            as_digit: typed.as_digit.filter(|_| !event.prefer_character_input),
            ..typed
        }
    }
}

fn named_by_its_character(typed: &Keystroke) -> Keystroke {
    let mut chars = typed.key_char.iter().flat_map(|text| text.chars());
    match (chord_of(typed), chars.next(), chars.next()) {
        (None, Some(character), None) if !character.is_ascii() => Keystroke {
            key: character.to_string(),
            ..typed.clone()
        },
        _ => typed.clone(),
    }
}

fn chord_of(keystroke: &Keystroke) -> Option<Chord> {
    Chord::parse(&keystroke.unparse(super::host_os()))
}

#[derive(Clone, Debug)]
pub struct PressedKey {
    chords: Vec<Chord>,
    pub shown: String,
}

pub struct MatchedShortcut<'a> {
    pub row: &'a ClientBinding,
    pub server_matches_it_too: bool,
}

impl MatchedShortcut<'_> {
    pub fn starts_a_sequence(&self) -> bool {
        self.row.binding.keys.len() > 1
    }
}

pub enum FoundKeys<'a> {
    Runs(&'a ClientBinding),
    Waits,
    Blocked,
}

pub struct ShortcutTable {
    keymap: ClientKeymap,
    chords: Vec<Vec<Chord>>,
    labels: Vec<String>,
    labels_follow_the_keyboard: bool,
    entries: Vec<ShortcutEntry>,
}

impl ShortcutTable {
    pub const EMPTY: Self = Self {
        keymap: ClientKeymap {
            revision: 0,
            bindings: Vec::new(),
            modes: Vec::new(),
            diagnostics: Vec::new(),
            actions: Vec::new(),
            config: None,
        },
        chords: Vec::new(),
        labels: Vec::new(),
        labels_follow_the_keyboard: false,
        entries: Vec::new(),
    };

    pub fn new(keymap: ClientKeymap) -> Self {
        let entries = if keymap.bindings.is_empty() && keymap.revision == 0 {
            Vec::new()
        } else {
            super::effective_shortcuts(&keymap)
        };
        let chords = keymap
            .bindings
            .iter()
            .map(|row| {
                let chords = keys_of(row).iter().map(|key| Chord::parse(key));
                chords.collect::<Option<Vec<_>>>().unwrap_or_default()
            })
            .collect();
        let labels = keymap
            .bindings
            .iter()
            .map(|row| super::format_keys(&row.binding.key))
            .collect();
        Self {
            keymap,
            chords,
            labels,
            labels_follow_the_keyboard: false,
            entries,
        }
    }

    pub fn entries(&self) -> &[ShortcutEntry] {
        &self.entries
    }

    pub fn relabel(&mut self, cx: &App) {
        let mut entries = std::mem::take(&mut self.entries);
        for entry in &mut entries {
            if let Some(raw) = &entry.raw_key {
                entry.key = self.shown(raw, cx);
            }
            entry.extra_keys = entry
                .extra_raw_keys
                .iter()
                .map(|raw| self.shown(raw, cx))
                .collect();
            entry.typed_as = entry
                .raw_key
                .iter()
                .chain(&entry.extra_raw_keys)
                .enumerate()
                .flat_map(|(position, raw)| {
                    let presses = self.presses_that_answer(raw, cx);
                    presses.into_iter().map(move |press| (position, press))
                })
                .collect();
        }
        self.entries = entries;
        self.labels_follow_the_keyboard = true;
        self.labels = self
            .keymap
            .bindings
            .iter()
            .map(|row| self.shown(&row.binding.key, cx))
            .collect();
    }

    pub fn labels_follow_the_keyboard(&self) -> bool {
        self.labels_follow_the_keyboard
    }

    pub fn shown(&self, raw: &str, cx: &App) -> String {
        super::display::join_keys(raw, |key| self.shown_key(key, cx))
    }

    fn shown_key(&self, raw: &str, cx: &App) -> String {
        let Some(written) = super::apply::written_keystroke(raw) else {
            return super::format_keystroke(raw);
        };
        if let Some(symbol) = digit_key::us_symbol_of_a_shifted_digit(&written, cx) {
            return super::format_keystroke(&symbol.unparse(super::host_os()));
        }
        let answers_without_shift = match digit_key::digit_key_without_shift(&written, cx) {
            None => true,
            Some(DigitKey::TypesText) => false,
            Some(DigitKey::Sends(symbol)) => !self.symbol_beats_the_digit(&symbol),
        };
        if answers_without_shift || digit_key::types_text(&with_shift(&written), cx) {
            super::format_keystroke(raw)
        } else {
            super::display::format_with_shift(raw)
        }
    }

    fn presses_that_answer(&self, raw: &str, cx: &App) -> Vec<Keystroke> {
        if super::display::needs_more_than_one_key(raw) {
            return Vec::new();
        }
        let Some(written) = super::apply::written_keystroke(raw) else {
            return Vec::new();
        };
        if let Some(symbol) = digit_key::us_symbol_of_a_shifted_digit(&written, cx) {
            let mut presses = digits_that_send(&symbol, cx);
            presses.insert(0, symbol);
            return presses;
        }
        let mut presses = super::display::as_written(raw);
        match digit_key::digit_key_without_shift(&written, cx) {
            None => presses.extend(digits_that_send(&written, cx)),
            Some(digit) => {
                let shifted = with_shift(&written);
                if !digit_key::types_text(&shifted, cx) {
                    presses.push(shifted);
                }
                if let DigitKey::Sends(symbol) = digit
                    && !self.symbol_beats_the_digit(&symbol)
                {
                    presses.push(named_by_its_character(&symbol));
                }
            }
        }
        let respelled: Vec<_> = presses
            .iter()
            .filter_map(|press| other_spelling(press, cx))
            .collect();
        presses.extend(respelled);
        presses
    }

    fn symbol_beats_the_digit(&self, typed: &Keystroke) -> bool {
        chord_of(&named_by_its_character(typed)).is_some_and(|chord| {
            self.keymap
                .bindings
                .iter()
                .zip(&self.chords)
                .any(|(row, keys)| {
                    row.binding.mode.is_none()
                        && keys.first() == Some(&chord)
                        && beats_the_digit(row)
                })
        })
    }

    pub fn label(&self, action: &str) -> Option<&str> {
        label_in(&self.entries, action)
    }

    pub fn binding(&self, chord: Chord, contexts: &[KeyContext]) -> Option<&ClientBinding> {
        self.keymap
            .bindings
            .iter()
            .zip(&self.chords)
            .rev()
            .find(|(row, keys)| {
                row.binding.mode.is_none()
                    && keys.first() == Some(&chord)
                    && applies_in(row, contexts)
            })
            .map(|(row, _)| row)
    }

    pub fn mode(&self, name: &str) -> Option<&KeymapMode> {
        self.keymap.modes.iter().find(|mode| mode.name == name)
    }

    pub fn pressed(
        &self,
        mode: Option<&str>,
        pressed: &[PressedKey],
        contexts: &[KeyContext],
    ) -> Option<FoundKeys<'_>> {
        let bound = || {
            self.keymap
                .bindings
                .iter()
                .zip(&self.chords)
                .rev()
                .filter(|(row, _)| row.binding.mode.as_deref() == mode && applies_in(row, contexts))
        };
        let (last, before) = pressed.split_last()?;
        let begins = |keys: &[Chord]| {
            keys.len() > before.len()
                && before
                    .iter()
                    .zip(keys)
                    .all(|(pressed, key)| pressed.chords.contains(key))
        };
        for chord in &last.chords {
            let found = bound()
                .find(|(_, keys)| begins(keys.as_slice()) && keys.get(before.len()) == Some(chord));
            if let Some((row, keys)) = found {
                return Some(if keys.len() == pressed.len() {
                    FoundKeys::Runs(row)
                } else {
                    FoundKeys::Waits
                });
            }
        }
        let blocked = mode.and_then(|name| self.mode(name)).into_iter();
        for keys in blocked.flat_map(|mode| &mode.blocked) {
            let keys: Vec<_> = keys.iter().filter_map(|key| Chord::parse(key)).collect();
            if begins(&keys) && last.chords.contains(&keys[before.len()]) {
                return Some(if keys.len() == pressed.len() {
                    FoundKeys::Blocked
                } else {
                    FoundKeys::Waits
                });
            }
        }
        None
    }

    pub fn typed(
        &self,
        typed: &TypedShortcut,
        contexts: &[KeyContext],
    ) -> Option<MatchedShortcut<'_>> {
        let chord = chord_of(&typed.as_typed);
        let as_typed = chord.and_then(|chord| self.binding(chord, contexts));
        let as_digit = typed
            .as_digit
            .as_ref()
            .and_then(chord_of)
            .and_then(|chord| self.binding(chord, contexts));
        match (as_typed, as_digit) {
            (Some(row), None) => Some(row),
            (Some(row), Some(_)) if beats_the_digit(row) => Some(row),
            (_, Some(row)) => {
                return Some(MatchedShortcut {
                    row,
                    server_matches_it_too: false,
                });
            }
            (None, None) => None,
        }
        .map(|row| MatchedShortcut {
            row,
            server_matches_it_too: chord.is_some_and(Chord::has_a_wire_name)
                && matches!(row.context.as_deref(), None | Some("Terminal")),
        })
    }

    pub fn name_to_save(&self, typed: &TypedShortcut) -> String {
        typed
            .as_digit
            .as_ref()
            .filter(|_| !self.symbol_beats_the_digit(&typed.as_typed))
            .unwrap_or(&typed.as_typed)
            .unparse(super::host_os())
    }

    pub fn init_lua_source(&self, key: &str) -> Option<&str> {
        let bindings = self.keymap.bindings.iter().map(|row| &row.binding);
        bindings
            .filter(|binding| !matches!(binding.source.as_str(), "" | "default" | "paneflow.json"))
            .find(|binding| super::keystrokes_conflict(&binding.key, key))
            .map(|binding| binding.source.as_str())
    }

    pub fn lua_label(&self, action: &str) -> Option<String> {
        self.keymap
            .bindings
            .iter()
            .zip(&self.labels)
            .filter(|(row, _)| {
                row.binding.target == BindingTarget::Lua && row.binding.action == action
            })
            .min_by_key(|(row, _)| row.binding.mode.is_some())
            .map(|(_, label)| label.clone())
    }
}

pub fn keys_of(row: &ClientBinding) -> &[String] {
    if row.binding.keys.is_empty() {
        std::slice::from_ref(&row.binding.key)
    } else {
        &row.binding.keys
    }
}

fn applies_in(row: &ClientBinding, contexts: &[KeyContext]) -> bool {
    row.context.as_deref().is_none_or(|context| {
        KeyBindingContextPredicate::parse(context).is_ok_and(|predicate| predicate.eval(contexts))
    })
}

fn with_shift(written: &Keystroke) -> Keystroke {
    let mut shifted = written.clone();
    shifted.modifiers.shift = true;
    shifted
}

fn other_spelling(press: &Keystroke, cx: &App) -> Option<Keystroke> {
    super::apply::other_us_spelling(press).filter(|other| {
        !digit_key::needs_shift(&press.key, cx) && !digit_key::needs_shift(&other.key, cx)
    })
}

fn digits_that_send(symbol: &Keystroke, cx: &App) -> Vec<Keystroke> {
    let Some(chord) = chord_of(symbol) else {
        return Vec::new();
    };
    let mut modifiers = symbol.modifiers;
    modifiers.shift = false;
    (0..10)
        .map(|digit| Keystroke {
            modifiers,
            key: digit.to_string(),
            key_char: None,
        })
        .filter(|digit| {
            matches!(
                digit_key::digit_key_without_shift(digit, cx),
                Some(DigitKey::Sends(sent))
                    if chord_of(&named_by_its_character(&sent)) == Some(chord)
            )
        })
        .collect()
}

fn beats_the_digit(row: &ClientBinding) -> bool {
    A_DEFAULT_ON_THE_SYMBOL_BEATS_THE_DIGIT || row.binding.source != "default"
}

impl Default for ShortcutTable {
    fn default() -> Self {
        Self::EMPTY
    }
}

pub fn label_in<'a>(entries: &'a [ShortcutEntry], action: &str) -> Option<&'a str> {
    entries
        .iter()
        .find(|entry| entry.action_name == action && entry.key != "Unassigned")
        .map(|entry| entry.key.as_str())
}

#[cfg(test)]
mod tests {
    use super::super::keyboards::{
        AZERTY, KEYBOARDS, Keyboard, MACOS_CZECH, MACOS_FRENCH_PC, MACOS_SLOVAK,
    };
    use super::super::{ChordFit, format_keystroke, parse_keystroke};
    use super::*;
    use gpui::{Modifiers, TestAppContext};
    use paneflow_api::default_bindings::{DEFAULTS, DefaultBinding, PLATFORM_DEFAULTS};
    use paneflow_api::methods::config::KeyBindingRow;

    fn table(set_by_the_user: &[(&str, &str)]) -> ShortcutTable {
        let row = |key: &str, action: &str, source: &str, context: Option<&str>| {
            let written = paneflow_api::client_key::WrittenKeys::parse(key);
            ClientBinding {
                binding: KeyBindingRow {
                    key: key.into(),
                    keys: written.keys,
                    mode: written.mode,
                    action: action.into(),
                    source: source.into(),
                    target: BindingTarget::Builtin,
                    args: None,
                    function: None,
                    of_the_client: false,
                },
                context: context.map(str::to_owned),
                repeats: true,
            }
        };
        ShortcutTable::new(ClientKeymap {
            revision: 1,
            modes: vec![
                KeymapMode {
                    name: "resize".into(),
                    exclusive: true,
                    blocked: Vec::new(),
                },
                KeymapMode {
                    name: "jump".into(),
                    exclusive: false,
                    blocked: vec![vec!["ctrl-c".into()]],
                },
            ],
            bindings: DEFAULTS
                .iter()
                .chain(PLATFORM_DEFAULTS)
                .map(|d| row(d.key, d.action_name, "default", d.context))
                .chain(
                    set_by_the_user
                        .iter()
                        .map(|(key, action)| row(key, action, "init.lua:1", None)),
                )
                .collect(),
            ..Default::default()
        })
    }

    fn action(table: &ShortcutTable, typed: &KeyDownEvent, cx: &TestAppContext) -> Option<String> {
        let typed = cx.read(|cx| TypedShortcut::pressed(typed, cx));
        table
            .typed(&typed, &[KeyContext::parse("Terminal").unwrap()])
            .map(|matched| matched.row.binding.action.clone())
    }

    fn defaults_on_a_digit() -> Vec<(&'static DefaultBinding, usize, Modifiers)> {
        DEFAULTS
            .iter()
            .chain(PLATFORM_DEFAULTS)
            .filter_map(|default| {
                let shortcut = parse_keystroke(default.key).unwrap();
                let digit = shortcut.key.parse().ok()?;
                Some((default, digit, shortcut.modifiers))
            })
            .collect()
    }

    fn needing_shift(keyboard: &Keyboard) -> &'static [&'static str] {
        let ctrl_alt = !cfg!(target_os = "macos");
        match keyboard.name {
            "Windows, French" if ctrl_alt => &[
                "secondary-6",
                "secondary-alt-2",
                "secondary-alt-3",
                "secondary-alt-4",
            ],
            "Windows, Belgian" if ctrl_alt => &[
                "secondary-alt-1",
                "secondary-alt-2",
                "secondary-alt-3",
                "secondary-alt-4",
            ],
            "Windows, Belgian" | "macOS, French" => &[],
            _ => &["secondary-6"],
        }
    }

    #[test]
    fn the_places_of_a_context_are_those_where_the_window_applies_it() {
        use paneflow_api::default_bindings::{DEFAULTS, PLATFORM_DEFAULTS};
        use paneflow_api::places::{PLACES, Places};

        for default in DEFAULTS.iter().chain(PLATFORM_DEFAULTS) {
            let Some(context) = default.context else {
                continue;
            };
            let predicate = KeyBindingContextPredicate::parse(context).unwrap();
            for place in PLACES {
                let stack: Vec<_> = place
                    .contexts()
                    .iter()
                    .map(|context| KeyContext::parse(context).unwrap())
                    .collect();
                assert_eq!(
                    Places::of_context(Some(context)).has(place),
                    predicate.eval(&stack),
                    "{context} in {place:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn azerty_answers_the_defaults_written_with_a_digit_and_shows_the_ones_that_need_shift(
        cx: &mut TestAppContext,
    ) {
        let mut table = table(&[]);
        let defaults = defaults_on_a_digit();
        assert_eq!(defaults.len(), 14);
        for keyboard in AZERTY {
            cx.set_global(keyboard);
            cx.read(|cx| table.relabel(cx));
            let mut need_shift = Vec::new();
            for (default, digit, modifiers) in &defaults {
                let name = format!("{} on {}", default.key, keyboard.name);
                let direct = action(&table, &keyboard.press(*digit, *modifiers), cx);
                let shown = table.label(default.action_name).unwrap();
                if direct.as_deref() == Some(default.action_name) {
                    assert_eq!(shown, format_keystroke(default.key), "{name}");
                    continue;
                }
                need_shift.push(default.key);
                let shifted = super::super::display::format_with_shift(default.key);
                assert_eq!(shown, shifted, "{name}");
                assert_eq!(
                    action(&table, &keyboard.press_with_shift(*digit, *modifiers), cx).as_deref(),
                    Some(default.action_name),
                    "{name}, with Shift"
                );
            }
            assert_eq!(need_shift, needing_shift(&keyboard), "{}", keyboard.name);
        }
    }

    #[gpui::test]
    fn no_keyboard_loses_a_default_written_with_a_symbol(cx: &mut TestAppContext) {
        let table = table(&[]);
        for keyboard in KEYBOARDS {
            cx.set_global(keyboard);
            let mut answered = Vec::new();
            for default in DEFAULTS.iter().chain(PLATFORM_DEFAULTS) {
                let keystroke = parse_keystroke(default.key).unwrap();
                if keystroke.key.len() > 1 || keystroke.key.as_bytes()[0].is_ascii_alphanumeric() {
                    continue;
                }
                let typed = KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                };
                assert_eq!(
                    action(&table, &typed, cx).as_deref(),
                    Some(default.action_name),
                    "{} on {}",
                    default.key,
                    keyboard.name
                );
                answered.push(default.key);
            }
            for key in ["--", "-=", "-/", "-,", "-[", "-]"] {
                assert!(answered.contains(&format!("secondary{key}").as_str()));
            }
        }
    }

    #[gpui::test]
    fn a_macos_numpad_operator_keeps_its_shortcut_on_a_layout_with_shifted_digits(
        cx: &mut TestAppContext,
    ) {
        let table = table(&[]);
        for (keyboard, digit, numpad_key, expected) in [
            (MACOS_FRENCH_PC, 6, "-", "font_size_decrease"),
            (MACOS_CZECH, 1, "+", "split_equalize"),
            (MACOS_SLOVAK, 1, "+", "split_equalize"),
        ] {
            cx.set_global(keyboard);
            let numpad = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: cx.read(Modifiers::secondary_key),
                    key: numpad_key.into(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            };
            assert_eq!(
                keyboard.press(digit, numpad.keystroke.modifiers).keystroke,
                numpad.keystroke,
                "macOS reports both keys alike"
            );
            assert_eq!(action(&table, &numpad, cx).as_deref(), Some(expected));
        }
    }

    #[gpui::test]
    fn a_symbol_the_user_binds_wins_over_the_digit_of_its_key(cx: &mut TestAppContext) {
        let mut table = table(&[("ctrl-É", "new_tab"), ("ctrl-&", "close_tab")]);
        for keyboard in &AZERTY[..3] {
            cx.set_global(*keyboard);
            cx.read(|cx| table.relabel(cx));
            for (digit, chord, bound) in [(2, "ctrl-é", "new_tab"), (1, "ctrl-&", "close_tab")] {
                let typed = keyboard.press(digit, Modifiers::control());
                assert_eq!(action(&table, &typed, cx).as_deref(), Some(bound));
                let saved = cx.read(|cx| table.name_to_save(&TypedShortcut::pressed(&typed, cx)));
                assert_eq!(saved, chord, "{}", keyboard.name);
                if cfg!(not(target_os = "macos")) {
                    assert_eq!(
                        table.label(&format!("select_workspace_{digit}")),
                        Some(format!("Ctrl+Shift+{digit}").as_str()),
                        "{}",
                        keyboard.name
                    );
                }
            }
            let recorded = keyboard.press(4, Modifiers::control());
            assert_eq!(
                cx.read(|cx| table.name_to_save(&TypedShortcut::pressed(&recorded, cx))),
                "ctrl-4"
            );
        }
    }

    #[gpui::test]
    fn settings_find_a_shortcut_by_the_keys_that_really_run_it(cx: &mut TestAppContext) {
        let mut table = table(&[
            ("ctrl-shift-6", "new_tab"),
            ("ctrl-shift-7", "close_tab"),
            ("ctrl-é", "toggle_zoom"),
        ]);
        let secondary = cx.read(Modifiers::secondary_key);
        let ctrl_alt = Modifiers {
            alt: true,
            ..Modifiers::control()
        };
        for keyboard in KEYBOARDS {
            cx.set_global(keyboard);
            cx.read(|cx| table.relabel(cx));
            for digit in 0..10 {
                for modifiers in [Modifiers::control(), secondary, ctrl_alt] {
                    for shift in [false, true] {
                        let pressed = if shift {
                            keyboard.press_with_shift(digit, modifiers)
                        } else {
                            keyboard.press(digit, modifiers)
                        };
                        let named = Keystroke {
                            modifiers: Modifiers { shift, ..modifiers },
                            key: digit.to_string(),
                            key_char: None,
                        }
                        .unparse(super::super::host_os());
                        let query = super::super::ChordPattern::parse(&named).unwrap();
                        let found: Vec<_> = table
                            .entries()
                            .iter()
                            .filter(|entry| {
                                entry.typed_as.iter().any(|(_, press)| {
                                    query.fit(press) == Some(super::super::ChordFit::Exact)
                                })
                            })
                            .map(|entry| entry.action_name)
                            .collect();
                        let name = format!("{named} on {}", keyboard.name);
                        let text = cx.read(|cx| digit_key::types_a_character(&named, cx));
                        assert_eq!(text, pressed.prefer_character_input, "{name}");
                        if text {
                            continue;
                        }
                        match action(&table, &pressed, cx) {
                            Some(run) => {
                                assert!(
                                    found.iter().any(|name| *name == run.as_str()),
                                    "{name}: {found:?}"
                                )
                            }
                            None => assert!(found.is_empty(), "{name}: {found:?}"),
                        }
                    }
                }
            }
        }
        cx.set_global(AZERTY[0]);
        cx.read(|cx| table.relabel(cx));
        if cfg!(not(target_os = "macos")) {
            assert_eq!(table.label("select_workspace_6"), Some("Ctrl+Shift+6"));
            assert_eq!(table.label("new_tab"), Some("Ctrl+^"));
            assert_eq!(table.label("close_tab"), Some("Ctrl+&"));
        }
    }

    #[gpui::test]
    fn settings_find_a_shortcut_by_either_spelling_of_its_symbol(cx: &mut TestAppContext) {
        let mut table = table(&[("ctrl-shift-7", "close_tab"), ("ctrl-*", "new_tab")]);
        let exact = |table: &ShortcutTable, query: &str| {
            let query = super::super::ChordPattern::parse(query).unwrap();
            table
                .entries()
                .iter()
                .filter(|entry| {
                    let mut presses = entry.typed_as.iter();
                    presses.any(|(_, press)| query.fit(press) == Some(ChordFit::Exact))
                })
                .map(|entry| entry.action_name)
                .collect::<Vec<_>>()
        };
        for keyboard in [None, Some(AZERTY[0])] {
            if let Some(keyboard) = keyboard {
                cx.set_global(keyboard);
            }
            cx.read(|cx| table.relabel(cx));
            for (query, action) in [
                ("secondary++", "split_equalize"),
                ("secondary-+", "split_equalize"),
                ("secondary+shift+=", "split_equalize"),
                ("secondary+shift++", "split_equalize"),
                ("secondary+-", "font_size_decrease"),
                ("secondary+=", "font_size_increase"),
                ("ctrl+&", "close_tab"),
                ("ctrl+*", "new_tab"),
            ] {
                assert_eq!(exact(&table, query), [action], "{query} on {keyboard:?}");
            }
            for (query, on_qwerty, on_azerty) in [
                ("secondary+shift+7", "close_tab", "select_workspace_7"),
                ("secondary+shift+8", "new_tab", "select_workspace_8"),
            ] {
                let query = query.replace(
                    "secondary",
                    if keyboard.is_none() {
                        "ctrl"
                    } else {
                        "secondary"
                    },
                );
                let action = if keyboard.is_none() {
                    on_qwerty
                } else {
                    on_azerty
                };
                assert_eq!(exact(&table, &query), [action], "{query} on {keyboard:?}");
            }
        }
    }

    #[gpui::test]
    fn an_unbound_azerty_digit_key_matches_nothing(cx: &mut TestAppContext) {
        let table = table(&[]);
        for keyboard in AZERTY {
            cx.set_global(keyboard);
            for digit in 5..9 {
                let mut modifiers = cx.read(Modifiers::secondary_key);
                modifiers.alt = true;
                let typed = keyboard.press(digit, modifiers);
                assert_eq!(action(&table, &typed, cx), None, "{typed:?}");
            }
        }
    }
}
