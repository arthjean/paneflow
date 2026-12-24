#[cfg(test)]
use super::defaults::PLATFORM_DEFAULTS;
#[cfg(test)]
use super::registry::{action_from_name, context_for_action};
#[cfg(test)]
use gpui::{Action, KeyBinding, KeyBindingContextPredicate};
use gpui::{App, Keystroke, Modifiers, OperatingSystem};
use paneflow_api::client_key::plain_key_name;
use paneflow_host::client_key::Chord;

pub(super) fn normalize_keystroke(keystrokes: &str) -> String {
    let dashed = with_dashes(keystrokes).to_ascii_lowercase();
    let (modifiers, key) = super::display::split_keystroke(&dashed);
    if key.is_empty() {
        return dashed;
    }
    modifiers
        .split('-')
        .filter(|part| !part.is_empty())
        .map(|part| match part {
            "control" => "ctrl",
            "option" => "alt",
            part => part,
        })
        .chain([plain_key_name(key)])
        .collect::<Vec<_>>()
        .join("-")
}

fn with_dashes(keystrokes: &str) -> String {
    match keystrokes.strip_suffix('+') {
        Some(modifiers) if modifiers.is_empty() || modifiers.ends_with(['+', '-']) => {
            modifiers.replace('+', "-") + "+"
        }
        _ => keystrokes.replace('+', "-"),
    }
}

pub fn host_os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    }
}

pub fn parse_keystroke(source: &str) -> Result<Keystroke, String> {
    parse_keystroke_on(source, host_os())
}

fn parse_keystroke_on(source: &str, os: OperatingSystem) -> Result<Keystroke, String> {
    match Keystroke::parse_with_os(source, os) {
        Ok(keystroke) if !keystroke.key.is_empty() => Ok(as_delivered_on(keystroke, os)),
        _ => Err(format!("invalid keystroke: {source}")),
    }
}

pub(super) const SHIFTED_SYMBOLS: [(&str, &str); 21] = [
    ("`", "~"),
    ("1", "!"),
    ("2", "@"),
    ("3", "#"),
    ("4", "$"),
    ("5", "%"),
    ("6", "^"),
    ("7", "&"),
    ("8", "*"),
    ("9", "("),
    ("0", ")"),
    ("-", "_"),
    ("=", "+"),
    ("[", "{"),
    ("]", "}"),
    ("\\", "|"),
    (";", ":"),
    ("'", "\""),
    (",", "<"),
    (".", ">"),
    ("/", "?"),
];

pub(super) fn other_us_spelling(keystroke: &Keystroke) -> Option<Keystroke> {
    SHIFTED_SYMBOLS
        .into_iter()
        .find_map(|(us_key, symbol)| {
            if keystroke.key == symbol {
                Some((us_key, true))
            } else {
                (keystroke.modifiers.shift && keystroke.key == us_key).then_some((symbol, false))
            }
        })
        .map(|(key, shift)| Keystroke {
            modifiers: Modifiers {
                shift,
                ..keystroke.modifiers
            },
            key: key.to_string(),
            key_char: None,
        })
}

fn as_delivered_on(mut keystroke: Keystroke, os: OperatingSystem) -> Keystroke {
    if os != OperatingSystem::Mac || !keystroke.modifiers.shift {
        return keystroke;
    }
    if let Some((_, shifted)) = SHIFTED_SYMBOLS
        .iter()
        .find(|(unshifted, _)| *unshifted == keystroke.key)
    {
        keystroke.modifiers.shift = false;
        keystroke.key = (*shifted).to_string();
        keystroke.key_char = None;
    }
    keystroke
}

#[cfg(test)]
fn chords_as_delivered(normalized: &str) -> Option<String> {
    normalized
        .split_whitespace()
        .map(|chord| {
            parse_keystroke(chord)
                .ok()
                .map(|keystroke| keystroke.unparse(host_os()))
        })
        .collect::<Option<Vec<_>>>()
        .map(|chords| chords.join(" "))
}

pub(super) fn written_keystroke(keystrokes: &str) -> Option<Keystroke> {
    Keystroke::parse_with_os(&normalize_keystroke(keystrokes), host_os())
        .ok()
        .filter(|keystroke| !keystroke.key.is_empty())
}

pub(super) fn canonical_keystroke(keystrokes: &str) -> Option<Keystroke> {
    parse_keystroke(&normalize_keystroke(keystrokes)).ok()
}

pub fn keystrokes_conflict(a: &str, b: &str) -> bool {
    use super::display::needs_more_than_one_key;
    if needs_more_than_one_key(a) || needs_more_than_one_key(b) {
        let written = paneflow_api::client_key::WrittenKeys::parse;
        return written(a) == written(b);
    }
    match (canonical_keystroke(a), canonical_keystroke(b)) {
        (Some(ka), Some(kb)) if ka == kb => true,
        (Some(_), Some(_)) => Chord::parse(a).is_some_and(|chord| Chord::parse(b) == Some(chord)),
        _ => a == b,
    }
}

#[cfg(test)]
fn make_binding(
    keystrokes: &str,
    action: Box<dyn Action>,
    context: Option<&str>,
    cx: &App,
) -> Option<KeyBinding> {
    let Some(delivered) = chords_as_delivered(&normalize_keystroke(keystrokes)) else {
        log::warn!("shortcuts: invalid keystroke '{keystrokes}'");
        return None;
    };
    let predicate = match context {
        Some(ctx) => match KeyBindingContextPredicate::parse(ctx) {
            Ok(p) => Some(p.into()),
            Err(e) => {
                log::warn!("shortcuts: invalid context predicate '{ctx}': {e}");
                return None;
            }
        },
        None => None,
    };
    match KeyBinding::load(&delivered, action, predicate, false, None, cx) {
        Ok(binding) => Some(binding),
        Err(e) => {
            log::warn!("shortcuts: invalid keystroke '{keystrokes}': {e}");
            None
        }
    }
}

pub fn register_editing_keys(cx: &mut App) {
    crate::widgets::text_input::register_keybindings(cx);
    crate::widgets::text_area::register_keybindings(cx);
    crate::app::diff_dock::code::view::register_keybindings(cx);
}

pub fn keyboard_layout_changed(last_layout_id: &mut String, cx: &App) -> bool {
    let layout_id = cx.keyboard_layout().id();
    if layout_id == last_layout_id {
        return false;
    }
    *last_layout_id = layout_id.to_string();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SplitHorizontally;

    #[test]
    fn normalize_keystroke_converts_plus_to_dash() {
        assert_eq!(normalize_keystroke("ctrl+shift+d"), "ctrl-shift-d");
        assert_eq!(normalize_keystroke("alt+left"), "alt-left");
    }

    #[test]
    fn a_plus_after_a_separator_is_the_key_for_the_app_and_the_server() {
        for (written, read, shown) in [
            (
                "ctrl+shift+a",
                "ctrl-shift-a",
                ["Ctrl+Shift+A", "\u{2303}\u{21e7}A"],
            ),
            (
                "ctrl-shift-a",
                "ctrl-shift-a",
                ["Ctrl+Shift+A", "\u{2303}\u{21e7}A"],
            ),
            ("ctrl-+", "ctrl-+", ["Ctrl++", "\u{2303}+"]),
            ("ctrl++", "ctrl-+", ["Ctrl++", "\u{2303}+"]),
            ("ctrl--", "ctrl--", ["Ctrl+-", "\u{2303}-"]),
            ("ctrl+-", "ctrl--", ["Ctrl+-", "\u{2303}-"]),
            (
                "ctrl+alt++",
                "ctrl-alt-+",
                ["Ctrl+Alt++", "\u{2303}\u{2325}+"],
            ),
        ] {
            let app = written_keystroke(written).expect(written);
            assert_eq!(app.unparse(host_os()), read, "{written}");
            let on_the_server = Chord::parse(written);
            assert!(on_the_server.is_some(), "{written}");
            for keystroke in [Some(app), canonical_keystroke(written)] {
                assert_eq!(
                    keystroke.and_then(|keystroke| Chord::parse(&keystroke.unparse(host_os()))),
                    on_the_server,
                    "{written}"
                );
            }
            let shown = shown[usize::from(cfg!(target_os = "macos"))];
            assert_eq!(super::super::format_keystroke(written), shown, "{written}");
        }
        for (written, read) in [
            ("Ctrl-Alt-D", "ctrl-alt-d"),
            ("Control+Option+key_d", "ctrl-alt-d"),
            ("ctrl-page_up", "ctrl-pageup"),
            ("ctrl-minus", "ctrl--"),
            ("ctrl-digit_1", "ctrl-1"),
        ] {
            let app = written_keystroke(written).expect(written);
            assert_eq!(app.unparse(host_os()), read, "{written}");
            assert_eq!(Chord::parse(written), Chord::parse(read), "{written}");
        }
        for unfinished in ["ctrl+", "ctrl-"] {
            assert_eq!(written_keystroke(unfinished), None, "{unfinished}");
            assert_eq!(Chord::parse(unfinished), None, "{unfinished}");
        }
    }

    #[test]
    fn on_macos_a_shifted_symbol_binds_the_character_shift_produces() {
        let equalize =
            parse_keystroke_on("secondary-shift-=", OperatingSystem::Mac).expect("parses");
        assert_eq!(equalize.key, "+");
        assert!(equalize.modifiers.platform);
        assert!(!equalize.modifiers.shift);
        assert_eq!(
            parse_keystroke_on("cmd-+", OperatingSystem::Mac).expect("parses"),
            equalize
        );
        let slash = parse_keystroke_on("ctrl-shift-/", OperatingSystem::Mac).expect("parses");
        assert_eq!((slash.key.as_str(), slash.modifiers.shift), ("?", false));
    }

    #[test]
    fn a_shifted_letter_or_another_platform_keeps_shift() {
        let letter = parse_keystroke_on("cmd-shift-d", OperatingSystem::Mac).expect("parses");
        assert_eq!((letter.key.as_str(), letter.modifiers.shift), ("d", true));
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            let equalize = parse_keystroke_on("secondary-shift-=", os).expect("parses");
            assert_eq!(
                (equalize.key.as_str(), equalize.modifiers.shift),
                ("=", true)
            );
        }
    }

    #[test]
    fn normalize_keystroke_already_dashed_unchanged() {
        assert_eq!(normalize_keystroke("ctrl-shift-d"), "ctrl-shift-d");
    }

    #[test]
    fn keystrokes_conflict_ignores_separator_and_order() {
        assert!(keystrokes_conflict("ctrl+shift+f", "ctrl-shift-f"));
        assert!(keystrokes_conflict("shift-ctrl-f", "ctrl-shift-f"));
        assert!(!keystrokes_conflict("ctrl-shift-f", "ctrl-shift-g"));
        assert!(keystrokes_conflict("ctrl-&", "ctrl-shift-7"));
        assert!(!keystrokes_conflict("ctrl-&", "ctrl-7"));
        assert!(keystrokes_conflict("ctrl-+", "ctrl-shift-="));
        assert!(keystrokes_conflict("ctrl-+", "ctrl++"));
        assert!(keystrokes_conflict("ctrl--", "ctrl+-"));
        assert!(!keystrokes_conflict("ctrl-+", "ctrl--"));
        assert!(!keystrokes_conflict("ctrl-+", "ctrl-="));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn keystrokes_conflict_resolves_secondary_on_linux() {
        assert!(keystrokes_conflict("secondary-shift-d", "ctrl-shift-d"));
        assert!(!keystrokes_conflict("secondary-shift-d", "alt-shift-d"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keystrokes_conflict_resolves_secondary_on_macos() {
        assert!(keystrokes_conflict("secondary-shift-d", "cmd-shift-d"));
        assert!(!keystrokes_conflict("secondary-shift-d", "ctrl-shift-d"));
    }

    #[gpui::test]
    fn host_os_agrees_with_the_gpui_platform(cx: &mut gpui::TestAppContext) {
        assert_eq!(cx.update(|cx| cx.platform_info().os), host_os());
    }

    #[gpui::test]
    fn keyboard_layout_changed_fires_once_per_new_layout(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut last_layout_id = String::from("layout-before-the-switch");
            assert!(keyboard_layout_changed(&mut last_layout_id, cx));
            assert_eq!(last_layout_id, cx.keyboard_layout().id());
            assert!(!keyboard_layout_changed(&mut last_layout_id, cx));
        });
    }

    #[test]
    fn parse_keystroke_resolves_secondary_for_the_host() {
        let expected = if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        };
        assert_eq!(
            parse_keystroke("secondary-c"),
            Ok(Keystroke::parse_with_os(expected, host_os()).expect("a valid chord"))
        );
    }

    #[test]
    fn parse_keystroke_rejects_a_chord_without_a_key() {
        for source in ["ctrl-", "", "secondary-"] {
            assert_eq!(
                parse_keystroke(source),
                Err(format!("invalid keystroke: {source}"))
            );
        }
    }

    #[gpui::test]
    fn secondary_binding_parses_successfully(cx: &mut gpui::TestAppContext) {
        let binding = cx
            .update(|cx| make_binding("secondary-shift-d", Box::new(SplitHorizontally), None, cx));
        assert!(
            binding.is_some(),
            "secondary-shift-d must parse into a valid KeyBinding"
        );
    }

    #[gpui::test]
    fn cmd_override_parses_on_any_platform(cx: &mut gpui::TestAppContext) {
        let binding =
            cx.update(|cx| make_binding("cmd-shift-d", Box::new(SplitHorizontally), None, cx));
        assert!(
            binding.is_some(),
            "cmd-shift-d override must parse on any platform"
        );
    }

    #[gpui::test]
    fn editing_keys_leave_app_shortcuts_unbound(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            register_editing_keys(cx);
            for name in [
                "new_tab",
                "terminal_copy",
                "open_settings",
                "next_tab",
                "diff_new_file_tab",
            ] {
                let action = action_from_name(name).unwrap();
                assert!(
                    cx.key_bindings()
                        .borrow()
                        .bindings_for_action(action.as_ref())
                        .next()
                        .is_none(),
                    "{name}"
                );
            }
        });
    }

    #[gpui::test]
    fn widget_keymaps_register_and_bind_secondary_commands_per_platform(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::diff_dock::code::view::{
            CeCopy, CeCut, CePaste, CeRedo, CeSave, CeSelectAll, CeUndo,
        };

        let native = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let expected: [(&dyn Action, String); 7] = [
            (&CeSelectAll, format!("{native}-a")),
            (&CeUndo, format!("{native}-z")),
            (&CeRedo, format!("{native}-shift-z")),
            (&CeCopy, format!("{native}-c")),
            (&CeCut, format!("{native}-x")),
            (&CePaste, format!("{native}-v")),
            (&CeSave, format!("{native}-s")),
        ];

        cx.update(|cx| {
            register_editing_keys(cx);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            for (action, chord) in &expected {
                let want = parse_keystroke(chord).expect("a valid chord");
                let bound: Vec<Keystroke> = keymap
                    .bindings_for_action(*action)
                    .filter_map(|binding| binding.keystrokes().first())
                    .map(|keystroke| keystroke.inner().clone())
                    .collect();
                assert!(
                    bound.contains(&want),
                    "{} must be bound to {chord}, got {bound:?}",
                    action.name()
                );
            }

            if !cfg!(target_os = "macos") {
                let super_c = parse_keystroke("cmd-c").expect("a valid chord");
                let bound = cx.all_bindings_for_input(std::slice::from_ref(&super_c));
                assert!(
                    bound.is_empty(),
                    "Super+C must stay unbound off macOS, got {:?}",
                    bound
                        .iter()
                        .map(|binding| binding.action().name())
                        .collect::<Vec<_>>()
                );
            }
        });
    }

    #[gpui::test]
    fn tab_cycling_defaults_are_bindable_and_do_not_collide(cx: &mut gpui::TestAppContext) {
        use super::super::defaults::DEFAULTS;

        for (key, action_name) in [("secondary-]", "next_tab"), ("secondary-[", "previous_tab")] {
            let action = action_from_name(action_name).expect("registered action");
            assert!(
                cx.update(|cx| make_binding(key, action, None, cx))
                    .is_some(),
                "{key} must parse into a valid KeyBinding"
            );
            let claimants: Vec<&str> = DEFAULTS
                .iter()
                .filter(|d| keystrokes_conflict(d.key, key))
                .map(|d| d.action_name)
                .collect();
            assert_eq!(
                claimants,
                vec![action_name],
                "{key} must be claimed by exactly one default"
            );
        }
    }

    #[gpui::test]
    fn diff_dock_tab_chords_are_bindable_and_do_not_collide(cx: &mut gpui::TestAppContext) {
        use super::super::defaults::DEFAULTS;

        for (key, action_name) in [
            ("secondary-g", "diff_new_file_tab"),
            ("secondary-j", "diff_new_terminal_tab"),
        ] {
            let context = context_for_action(action_name);
            let action = action_from_name(action_name).expect("registered action");
            assert!(
                cx.update(|cx| make_binding(key, action, context, cx))
                    .is_some(),
                "{key} must parse into a valid KeyBinding with context {context:?}"
            );

            let claimants: Vec<&str> = DEFAULTS
                .iter()
                .chain(PLATFORM_DEFAULTS.iter())
                .filter(|d| keystrokes_conflict(d.key, key))
                .map(|d| d.action_name)
                .collect();
            assert_eq!(
                claimants,
                vec![action_name],
                "{key} must be claimed by exactly one default on this platform"
            );

            let context = context.expect("the dock chords must be context-scoped");
            for excluded in [
                "Terminal",
                "TextInput",
                crate::app::diff_dock::code::view::CODE_KEY_CONTEXT,
            ] {
                assert!(
                    context.contains(&format!("!{excluded}")),
                    "{key} must be scoped away from {excluded}, got `{context}`"
                );
            }
        }
    }

    #[test]
    fn terminal_search_chord_is_claimed_only_by_toggle_search() {
        use super::super::defaults::DEFAULTS;

        let claimants: Vec<&str> = DEFAULTS
            .iter()
            .chain(PLATFORM_DEFAULTS.iter())
            .filter(|d| keystrokes_conflict(d.key, "ctrl-shift-f"))
            .map(|d| d.action_name)
            .collect();
        assert_eq!(claimants, vec!["toggle_search"]);
    }

    #[test]
    fn global_defaults_never_share_a_chord_with_another_default() {
        use super::super::defaults::DEFAULTS;

        let all: Vec<_> = DEFAULTS.iter().chain(PLATFORM_DEFAULTS.iter()).collect();
        let shadowing: Vec<String> = all
            .iter()
            .filter(|d| d.context.is_none())
            .flat_map(|global| {
                all.iter()
                    .filter(move |other| {
                        other.action_name != global.action_name
                            && keystrokes_conflict(other.key, global.key)
                    })
                    .map(move |other| {
                        format!(
                            "{} ({}) shadows {} ({}) on {}",
                            global.action_name,
                            global.key,
                            other.action_name,
                            other.key,
                            std::env::consts::OS
                        )
                    })
            })
            .collect();
        assert!(shadowing.is_empty(), "{}", shadowing.join("\n"));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn us010_cmd_c_parses_as_binding(cx: &mut gpui::TestAppContext) {
        use crate::TerminalCopy;
        let binding =
            cx.update(|cx| make_binding("cmd-c", Box::new(TerminalCopy), Some("Terminal"), cx));
        assert!(binding.is_some(), "cmd-c must parse as a valid KeyBinding");
    }
}
