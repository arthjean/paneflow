use std::collections::{HashMap, HashSet};

use gpui::Keystroke;

use super::defaults::{DEFAULTS, PLATFORM_DEFAULTS};
use super::registry::{ACTIONS, action_description};
use paneflow_api::client_key::WrittenKeys;
use paneflow_api::methods::config::{
    BindingTarget, ClientKeymap, ENTER_MODE, EXIT_ALL_MODES, EXIT_MODE, KeyBindingRow,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutOwner {
    Builtin(&'static str),
    Lua(u64),
}

impl ShortcutOwner {
    pub fn builtin(self) -> Option<&'static str> {
        match self {
            Self::Builtin(name) => Some(name),
            Self::Lua(_) => None,
        }
    }
}

impl PartialEq<&str> for ShortcutOwner {
    fn eq(&self, name: &&str) -> bool {
        self.builtin() == Some(*name)
    }
}

#[derive(Clone)]
pub struct LuaBinding {
    pub action: String,
    pub source: String,
}

#[derive(Clone)]
pub struct ShortcutEntry {
    pub key: String,
    pub raw_key: Option<String>,
    pub extra_raw_keys: Vec<String>,
    pub extra_keys: Vec<String>,
    pub typed_as: Vec<(usize, Keystroke)>,
    pub customized: bool,
    pub description: String,
    pub action_name: ShortcutOwner,
    pub lua: Option<LuaBinding>,
    pub group: super::registry::ShortcutGroup,
    pub search_key: String,
}

pub fn default_keys(action_name: &str) -> Vec<&'static str> {
    DEFAULTS
        .iter()
        .chain(PLATFORM_DEFAULTS.iter())
        .filter(|d| d.action_name == action_name)
        .map(|d| d.key)
        .collect()
}

pub(super) fn split_keystroke(raw_key: &str) -> (&str, &str) {
    match raw_key.strip_suffix("--") {
        Some(modifiers) => (modifiers, "-"),
        None => match raw_key.rsplit_once('-') {
            Some((modifiers, key)) => (modifiers, key),
            None => ("", raw_key),
        },
    }
}

pub(super) fn needs_more_than_one_key(raw: &str) -> bool {
    let written = WrittenKeys::parse(raw);
    written.mode.is_some() || written.is_a_sequence()
}

pub(super) fn join_keys(raw: &str, mut shown: impl FnMut(&str) -> String) -> String {
    if !needs_more_than_one_key(raw) {
        return shown(raw);
    }
    let written = WrittenKeys::parse(raw);
    let keys: Vec<_> = written.keys.iter().map(|key| shown(key)).collect();
    match written.mode {
        Some(mode) => format!("{mode}: {}", keys.join(" ")),
        None => keys.join(" "),
    }
}

pub fn format_keys(raw: &str) -> String {
    join_keys(raw, format_keystroke)
}

pub fn as_written(raw_key: &str) -> Vec<Keystroke> {
    if needs_more_than_one_key(raw_key) {
        return Vec::new();
    }
    let mut keystrokes: Vec<_> = super::apply::written_keystroke(raw_key)
        .into_iter()
        .chain(super::apply::canonical_keystroke(raw_key))
        .collect();
    keystrokes.dedup();
    keystrokes
}

pub(super) fn format_with_shift(raw_key: &str) -> String {
    let normalized = super::apply::normalize_keystroke(raw_key);
    let (modifiers, key) = split_keystroke(&normalized);
    format_keystroke(&format!("{modifiers}-shift-{key}"))
}

pub fn format_keystroke(key: &str) -> String {
    let is_macos = cfg!(target_os = "macos");
    let normalized = super::apply::normalize_keystroke(key);
    let (modifier_part, key) = split_keystroke(&normalized);
    let tokens = modifier_part
        .split('-')
        .filter(|part| !part.is_empty())
        .chain(std::iter::once(key));
    let parts = tokens.map(|part| match part {
        "secondary" => {
            if is_macos {
                "\u{2318}".to_string()
            } else {
                "Ctrl".to_string()
            }
        }
        "cmd" | "super" | "win" => {
            if is_macos {
                "\u{2318}".to_string()
            } else {
                "Super".to_string()
            }
        }
        "ctrl" => {
            if is_macos {
                "\u{2303}".to_string()
            } else {
                "Ctrl".to_string()
            }
        }
        "shift" => {
            if is_macos {
                "\u{21E7}".to_string()
            } else {
                "Shift".to_string()
            }
        }
        "alt" => {
            if is_macos {
                "\u{2325}".to_string()
            } else {
                "Alt".to_string()
            }
        }
        "tab" => "Tab".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        other => key_label(other),
    });
    if is_macos {
        parts.collect::<String>()
    } else {
        parts.collect::<Vec<_>>().join("+")
    }
}

fn key_label(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if key.chars().count() > 1 => first.to_uppercase().chain(chars).collect(),
        _ => key.to_uppercase(),
    }
}

fn ascii_key_forms(raw: &str) -> String {
    let written = WrittenKeys::parse(raw);
    if written.mode.is_none() && !written.is_a_sequence() {
        return ascii_forms_of_one_key(raw);
    }
    let keys = written.keys.iter().map(|key| ascii_forms_of_one_key(key));
    written
        .mode
        .iter()
        .cloned()
        .chain(keys)
        .collect::<Vec<_>>()
        .join(" ")
}

fn ascii_forms_of_one_key(raw_key: &str) -> String {
    let (modifier_part, key) = split_keystroke(raw_key);

    let alternatives: Vec<Vec<&str>> = modifier_part
        .split('-')
        .filter(|part| !part.is_empty())
        .chain(std::iter::once(key))
        .map(|part| match part {
            "secondary" => vec!["ctrl", "cmd", "command"],
            "cmd" | "super" | "win" => vec!["cmd", "command", "super", "win"],
            "ctrl" => vec!["ctrl", "control"],
            "alt" => vec!["alt", "option", "opt"],
            other => vec![other],
        })
        .collect();

    let mut forms: Vec<String> = vec![String::new()];
    for options in &alternatives {
        let mut next = Vec::with_capacity(forms.len() * options.len());
        for prefix in &forms {
            for option in options {
                if prefix.is_empty() {
                    next.push((*option).to_string());
                } else {
                    next.push(format!("{prefix}+{option}"));
                }
            }
        }
        forms = next;
    }
    forms.join(" ").to_lowercase()
}

pub fn effective_shortcuts(keymap: &ClientKeymap) -> Vec<ShortcutEntry> {
    let mut by_action: HashMap<&str, Vec<_>> = HashMap::new();
    for row in &keymap.bindings {
        let binding = &row.binding;
        if binding.target == BindingTarget::Builtin {
            by_action.entry(&binding.action).or_default().push(binding);
        }
    }
    let mut entries = Vec::new();
    let mut seen_actions = HashSet::new();
    for meta in ACTIONS {
        let Some(mut rows) = by_action.remove(meta.name) else {
            continue;
        };
        rows.sort_by_key(|row| match row.source.as_str() {
            _ if row.mode.is_some() => (4, row.key.as_str()),
            "paneflow.json" => (0, row.key.as_str()),
            "default"
                if PLATFORM_DEFAULTS
                    .iter()
                    .any(|d| d.action_name == meta.name && d.key == row.key) =>
            {
                (2, "")
            }
            "default" => (3, ""),
            _ => (1, row.key.as_str()),
        });
        let keys: Vec<_> = rows.iter().map(|row| row.key.as_str()).collect();
        let customized = rows.iter().any(|row| row.source != "default");
        seen_actions.insert(meta.name);
        entries.push(bound_entry(meta, keys[0], &keys[1..], customized));
    }

    for meta in ACTIONS {
        if seen_actions.insert(meta.name) {
            entries.push(ShortcutEntry {
                key: "Unassigned".to_string(),
                raw_key: None,
                extra_raw_keys: Vec::new(),
                extra_keys: Vec::new(),
                typed_as: Vec::new(),
                customized: !default_keys(meta.name).is_empty(),
                description: action_description(meta.name).to_string(),
                action_name: ShortcutOwner::Builtin(meta.name),
                lua: None,
                group: meta.group,
                search_key: String::new(),
            });
        }
    }

    let lua = keymap.bindings.iter().map(|row| &row.binding);
    entries.extend(
        lua.filter(|binding| {
            binding.target != BindingTarget::Builtin
                || paneflow_api::methods::config::is_a_mode_action(&binding.action)
        })
        .map(lua_entry),
    );
    entries
}

fn lua_entry(binding: &KeyBindingRow) -> ShortcutEntry {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut identity = DefaultHasher::new();
    (&binding.mode, &binding.keys, &binding.source).hash(&mut identity);
    let name = binding.args.as_ref().and_then(|args| args.get("name"));
    let action = match binding.action.as_str() {
        _ if binding.target == BindingTarget::Function => "Lua function".to_owned(),
        ENTER_MODE => format!(
            "Enter key mode {}",
            name.and_then(serde_json::Value::as_str).unwrap_or_default()
        ),
        EXIT_MODE => "Leave key mode".to_owned(),
        EXIT_ALL_MODES => "Leave every key mode".to_owned(),
        name => name.to_owned(),
    };
    ShortcutEntry {
        key: format_keys(&binding.key),
        raw_key: Some(binding.key.clone()),
        extra_raw_keys: Vec::new(),
        extra_keys: Vec::new(),
        typed_as: as_written(&binding.key)
            .into_iter()
            .map(|keystroke| (0, keystroke))
            .collect(),
        customized: false,
        description: action.clone(),
        action_name: ShortcutOwner::Lua(identity.finish()),
        lua: Some(LuaBinding {
            action,
            source: binding.source.clone(),
        }),
        group: super::registry::ShortcutGroup::Lua,
        search_key: ascii_key_forms(&binding.key),
    }
}

fn bound_entry(
    meta: &'static super::registry::ActionMeta,
    primary: &str,
    extras: &[&str],
    customized: bool,
) -> ShortcutEntry {
    ShortcutEntry {
        key: format_keys(primary),
        raw_key: Some((*primary).to_string()),
        extra_raw_keys: extras.iter().map(|key| (*key).to_string()).collect(),
        extra_keys: extras.iter().map(|key| format_keys(key)).collect(),
        typed_as: std::iter::once(primary)
            .chain(extras.iter().copied())
            .enumerate()
            .flat_map(|(position, raw)| {
                as_written(raw)
                    .into_iter()
                    .map(move |keystroke| (position, keystroke))
            })
            .collect(),
        customized,
        description: meta.description.to_string(),
        action_name: ShortcutOwner::Builtin(meta.name),
        lua: None,
        group: meta.group,
        search_key: std::iter::once(primary)
            .chain(extras.iter().copied())
            .map(ascii_key_forms)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn is_bare_modifier(keystroke: &Keystroke) -> bool {
    matches!(
        keystroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_shortcuts(overrides: &HashMap<String, String>) -> Vec<ShortcutEntry> {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            paneflow_home::config_path_in(home.path()),
            serde_json::json!({"shortcuts": overrides}).to_string(),
        )
        .unwrap();
        let runtime = paneflow_serve::config_runtime::ConfigRuntime::new(
            home.path(),
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
            0,
        );
        effective_shortcuts(&runtime.window_shortcuts())
    }

    #[test]
    fn a_key_and_a_sequence_starting_with_it_are_two_shortcuts() {
        use crate::keybindings::keystrokes_conflict;

        assert!(keystrokes_conflict("Ctrl+B>c", "ctrl-b>c"));
        assert!(!keystrokes_conflict("ctrl-b", "ctrl-b>c"));
        assert!(!keystrokes_conflict("left", "resize/left"));
        assert_eq!(
            format_keys("resize/ctrl-b>left"),
            format!(
                "resize: {} {}",
                format_keystroke("ctrl-b"),
                format_keystroke("left")
            )
        );
        assert!(ascii_key_forms("ctrl-b>c").contains("ctrl+b c"));
    }

    #[test]
    fn an_invalid_user_chord_is_skipped_and_every_other_binding_applies() {
        let entries = server_shortcuts(&HashMap::from([
            ("ctrl-".into(), "close_pane".into()),
            ("ctrl-alt-shift-y".into(), "split_horizontally".into()),
        ]));
        let key = |action| {
            entries
                .iter()
                .find(|row| row.action_name == action)
                .unwrap()
                .raw_key
                .as_deref()
        };
        assert_eq!(
            key("close_pane"),
            default_keys("close_pane").first().copied()
        );
        assert_eq!(key("split_horizontally"), Some("ctrl-alt-shift-y"));
        assert!(
            !entries
                .iter()
                .any(|entry| entry.raw_key.as_deref() == Some("ctrl-"))
        );
    }

    #[test]
    fn user_override_of_a_tab_shortcut_wins_over_the_default() {
        let entries = server_shortcuts(&HashMap::from([(
            "secondary+]".into(),
            "split_horizontally".into(),
        )]));
        assert!(
            entries
                .iter()
                .any(|row| row.action_name == "next_tab" && row.raw_key.is_none())
        );
        assert!(
            entries
                .iter()
                .any(|row| row.action_name == "split_horizontally"
                    && row.key == format_keystroke("secondary-]"))
        );
    }

    #[test]
    fn paste_shortcut_display_tracks_available_bindings() {
        let native = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        let alternate = "ctrl-shift-v";
        let cases = [
            (vec![], Some(native)),
            (vec![(native, "none")], Some(alternate)),
            (vec![(alternate, "none")], Some(native)),
            (vec![(native, "none"), (alternate, "none")], None),
            (vec![(native, "split_horizontally")], Some(alternate)),
            (vec![(alternate, "split_horizontally")], Some(native)),
            (vec![("ctrl-alt-v", "terminal_paste")], Some("ctrl-alt-v")),
        ];
        for (overrides, expected) in cases {
            let overrides = overrides
                .into_iter()
                .map(|(key, action)| (key.to_string(), action.to_string()))
                .collect();
            let entries = server_shortcuts(&overrides);
            let paste: Vec<_> = entries
                .iter()
                .filter(|entry| entry.action_name == "terminal_paste")
                .collect();
            assert_eq!(paste.len(), 1);
            assert_eq!(
                paste[0].key,
                expected.map_or_else(|| "Unassigned".to_string(), format_keystroke),
                "overrides: {overrides:?}"
            );
            assert_eq!(
                paste[0].search_key,
                if overrides.is_empty() {
                    format!("{} {}", ascii_key_forms(native), ascii_key_forms(alternate))
                } else {
                    expected.map_or_else(String::new, ascii_key_forms)
                },
                "overrides: {overrides:?}"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn named_keys_render_in_sentence_case_and_letters_upper() {
        let enter = format_keystroke("shift-enter");
        let space = format_keystroke("secondary-shift-space");
        assert!(enter.ends_with("Enter"), "{enter}");
        assert!(space.ends_with("Space"), "{space}");
        assert!(format_keystroke("secondary-a").ends_with('A'));
    }

    #[test]
    fn effective_shortcuts_flag_overrides_and_masked_defaults_as_customized() {
        let mut user = HashMap::new();
        user.insert("ctrl-alt-h".to_string(), "split_horizontally".to_string());
        user.insert("secondary-shift-e".to_string(), "none".to_string());
        let entries = server_shortcuts(&user);
        let split_h = entries
            .iter()
            .find(|e| e.action_name == "split_horizontally")
            .expect("split_horizontally is listed");
        assert!(split_h.customized);
        assert_eq!(split_h.raw_key.as_deref(), Some("ctrl-alt-h"));
        let split_v = entries
            .iter()
            .find(|e| e.action_name == "split_vertically")
            .expect("split_vertically is listed");
        assert!(split_v.customized);
        assert_eq!(split_v.key, "Unassigned");
        assert_eq!(split_v.raw_key, None);
        let close = entries
            .iter()
            .find(|e| e.action_name == "close_pane")
            .expect("close_pane is listed");
        assert!(!close.customized);
        let clone = entries
            .iter()
            .find(|e| e.action_name == "clone_repository")
            .expect("clone_repository is listed");
        assert!(
            !clone.customized,
            "an action without a default is not a change"
        );
    }

    #[test]
    fn effective_shortcuts_user_override_replaces_key() {
        let mut overrides = HashMap::new();
        overrides.insert("ctrl-alt-h".to_string(), "split_horizontally".to_string());
        let entries = server_shortcuts(&overrides);
        let split_h = entries
            .iter()
            .find(|e| e.description == "Split horizontal")
            .expect("Split horizontal should be in effective list");
        let expected = if cfg!(target_os = "macos") {
            "\u{2303}\u{2325}H"
        } else {
            "Ctrl+Alt+H"
        };
        assert_eq!(
            split_h.key, expected,
            "User override should replace the default key"
        );
    }

    #[test]
    fn effective_shortcuts_expose_tab_cycling() {
        let entries = server_shortcuts(&HashMap::new());
        let row = |action: &str| {
            entries
                .iter()
                .find(|e| e.action_name == action)
                .unwrap_or_else(|| panic!("{action} must be listed in Settings -> Shortcuts"))
        };
        assert_eq!(row("next_tab").description, "Next tab");
        assert_eq!(row("previous_tab").description, "Previous tab");
        assert!(
            !row("next_tab").key.is_empty(),
            "the default chord is shown"
        );

        let mut overrides = HashMap::new();
        overrides.insert("ctrl-alt-n".to_string(), "next_tab".to_string());
        let overridden = server_shortcuts(&overrides);
        let next_tab = overridden
            .iter()
            .find(|e| e.action_name == "next_tab")
            .expect("next_tab stays listed once overridden");
        let expected = if cfg!(target_os = "macos") {
            "\u{2303}\u{2325}N"
        } else {
            "Ctrl+Alt+N"
        };
        assert_eq!(next_tab.key, expected);
    }

    #[test]
    fn effective_shortcuts_carry_matching_action_name() {
        let entries = server_shortcuts(&HashMap::new());
        for e in &entries {
            assert_eq!(
                e.description,
                e.action_name.builtin().map(action_description).unwrap(),
                "row description must match its action_name"
            );
        }
        assert!(entries.iter().any(|e| e.action_name == "terminal_copy"));
    }

    #[test]
    fn effective_shortcuts_action_name_survives_unbind_shift() {
        let mut overrides = HashMap::new();
        overrides.insert("secondary-shift-d".to_string(), "none".to_string());
        let entries = server_shortcuts(&overrides);
        assert_eq!(
            entries[0].action_name, "split_vertically",
            "first row should be the second default after the first is unbound"
        );
        assert_ne!(
            entries[0].action_name, "split_horizontally",
            "indexing DEFAULTS[0] here would rebind the wrong (unbound) action"
        );
    }

    #[test]
    fn ascii_key_forms_handles_a_minus_key() {
        let forms = ascii_key_forms("secondary--");
        assert!(forms.contains("ctrl+-"), "{forms}");
        assert!(forms.contains("cmd+-"), "{forms}");
        assert!(!forms.contains("++"), "{forms}");
    }

    #[test]
    fn every_default_chord_round_trips_through_parse() {
        use gpui::OperatingSystem;

        let host = super::super::apply::host_os();
        let tables = [
            (OperatingSystem::Mac, DEFAULTS),
            (OperatingSystem::Windows, DEFAULTS),
            (OperatingSystem::Linux, DEFAULTS),
            (host, PLATFORM_DEFAULTS),
        ];
        let mut secondary_chords = 0;
        for (os, table) in tables {
            for d in table {
                let parsed = Keystroke::parse_with_os(d.key, os)
                    .unwrap_or_else(|_| panic!("default chord {} does not parse on {os:?}", d.key));
                let round_tripped = Keystroke::parse_with_os(&parsed.unparse(os), os)
                    .unwrap_or_else(|_| panic!("unparse of {} does not re-parse on {os:?}", d.key));
                assert_eq!(
                    round_tripped.key, parsed.key,
                    "{} lost its key through unparse on {os:?}",
                    d.key
                );
                assert_eq!(
                    round_tripped.modifiers, parsed.modifiers,
                    "{} lost its modifiers through unparse on {os:?}",
                    d.key
                );
                if d.key.starts_with("secondary-") {
                    secondary_chords += 1;
                    let mac = os == OperatingSystem::Mac;
                    assert_eq!(
                        (parsed.modifiers.platform, parsed.modifiers.control),
                        (mac, !mac),
                        "{} must resolve secondary for {os:?}",
                        d.key
                    );
                }
            }
        }
        assert!(secondary_chords > 0, "the defaults carry secondary chords");
    }

    #[test]
    fn ascii_key_forms_covers_both_readings_of_secondary() {
        let forms = ascii_key_forms("secondary-shift-d");
        assert!(forms.contains("ctrl+shift+d"), "{forms}");
        assert!(forms.contains("cmd+shift+d"), "{forms}");
        assert!(forms.contains("command+shift+d"), "{forms}");
    }

    #[test]
    fn ascii_key_forms_expands_modifier_aliases() {
        assert!(ascii_key_forms("alt-left").contains("option+left"));
        assert!(ascii_key_forms("ctrl-c").contains("control+c"));
        assert!(ascii_key_forms("cmd-q").contains("super+q"));
    }

    #[test]
    fn ascii_key_forms_is_lowercase_for_substring_matching() {
        let forms = ascii_key_forms("ctrl-shift-PageUp");
        assert_eq!(forms, forms.to_lowercase());
        assert!(forms.contains("pageup"), "{forms}");
    }

    #[test]
    fn the_page_lists_each_action_exactly_once() {
        let entries = server_shortcuts(&HashMap::new());
        let mut seen = Vec::new();
        for entry in &entries {
            assert!(
                !seen.contains(&entry.action_name),
                "{:?} is listed more than once",
                entry.action_name
            );
            seen.push(entry.action_name);
        }
        assert_eq!(
            entries.len(),
            ACTIONS.len(),
            "every registry action gets exactly one row"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rows_show_the_platform_native_chord() {
        let entries = server_shortcuts(&HashMap::new());
        let copy = entries
            .iter()
            .find(|e| e.action_name == "terminal_copy")
            .expect("copy is bound");
        assert_eq!(copy.key, format_keystroke("cmd-c"));
    }

    #[test]
    fn every_entry_carries_its_registry_group() {
        let entries = server_shortcuts(&HashMap::new());
        for entry in &entries {
            let meta = ACTIONS
                .iter()
                .find(|a| entry.action_name == a.name)
                .expect("every entry comes from the registry");
            assert_eq!(
                entry.group, meta.group,
                "{:?} landed in the wrong section",
                entry.action_name
            );
        }
        for group in super::super::registry::ShortcutGroup::ALL {
            assert_eq!(
                entries.iter().any(|e| e.group == *group),
                *group != super::super::registry::ShortcutGroup::Lua,
                "{group:?} has a header, so it needs rows, and only init.lua adds the Lua ones"
            );
        }
    }

    #[test]
    fn bound_entries_have_a_searchable_ascii_key() {
        let entries = server_shortcuts(&HashMap::new());
        for entry in entries.iter().filter(|e| e.key != "Unassigned") {
            assert!(
                !entry.search_key.is_empty(),
                "{:?} is bound but not findable by key",
                entry.action_name
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn effective_shortcuts_none_unbinds_canonical_equivalent_key() {
        let mut overrides = HashMap::new();
        overrides.insert("ctrl+shift+d".to_string(), "none".to_string());
        let entries = server_shortcuts(&overrides);
        let split_h = entries
            .iter()
            .find(|e| e.action_name == "split_horizontally")
            .expect("unbound actions remain visible for rebinding");
        assert_eq!(split_h.key, "Unassigned");
    }

    #[test]
    fn effective_shortcuts_invalid_action_ignored() {
        let bindings = |entries: Vec<ShortcutEntry>| {
            entries
                .into_iter()
                .map(|e| (e.action_name, e.raw_key, e.extra_raw_keys, e.customized))
                .collect::<Vec<_>>()
        };
        let mut overrides = HashMap::new();
        overrides.insert(DEFAULTS[0].key.to_string(), "bogus_action".to_string());
        let entries = server_shortcuts(&overrides);
        assert!(entries.iter().all(|e| e.action_name != "bogus_action"));
        assert_eq!(
            bindings(entries),
            bindings(server_shortcuts(&HashMap::new())),
            "an unknown action neither adds a row nor takes a default's key"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn effective_shortcuts_preserves_unoverridden_defaults() {
        let mut overrides = HashMap::new();
        overrides.insert("ctrl+alt+h".to_string(), "split_horizontally".to_string());
        let entries = server_shortcuts(&overrides);
        let close = entries
            .iter()
            .find(|e| e.description == "Close pane (stops its sessions)")
            .expect("Close pane should be in effective list");
        assert_eq!(
            close.key, "Ctrl+Shift+W",
            "Unoverridden action should keep default key"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn format_keystroke_produces_readable_output() {
        assert_eq!(format_keystroke("ctrl-shift-d"), "Ctrl+Shift+D");
        assert_eq!(format_keystroke("alt-left"), "Alt+Left");
        assert_eq!(format_keystroke("ctrl-1"), "Ctrl+1");
        assert_eq!(format_keystroke("shift-pageup"), "Shift+PageUp");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn secondary_renders_as_ctrl_on_linux() {
        assert_eq!(format_keystroke("secondary-shift-d"), "Ctrl+Shift+D");
        assert_eq!(format_keystroke("secondary-tab"), "Ctrl+Tab");
        assert_eq!(format_keystroke("secondary-1"), "Ctrl+1");
        assert_eq!(format_keystroke("secondary-g"), "Ctrl+G");
        assert_eq!(format_keystroke("secondary-j"), "Ctrl+J");
    }

    #[test]
    fn format_keystroke_keeps_the_minus_key() {
        let (secondary, shift) = if cfg!(target_os = "macos") {
            ("\u{2318}", "\u{21E7}")
        } else {
            ("Ctrl+", "Shift+")
        };
        assert_eq!(format_keystroke("secondary--"), format!("{secondary}-"));
        assert_eq!(
            format_keystroke("secondary-shift--"),
            format!("{secondary}{shift}-")
        );
        assert_eq!(format_keystroke("secondary-="), format!("{secondary}="));
        assert_eq!(format_keystroke("tab"), "Tab");
    }

    #[test]
    fn font_size_decrease_shows_its_minus_key_in_the_shortcut_list() {
        let entries = server_shortcuts(&HashMap::new());
        let decrease = entries
            .iter()
            .find(|entry| entry.action_name == "font_size_decrease")
            .expect("font_size_decrease is listed");
        assert_eq!(decrease.raw_key.as_deref(), Some("secondary--"));
        assert!(decrease.key.ends_with('-'), "{}", decrease.key);
    }

    #[test]
    fn every_user_shortcut_of_an_action_is_listed_in_a_stable_order() {
        let user: HashMap<String, String> = [
            ("ctrl-alt-z", "split_horizontally"),
            ("ctrl-alt-a", "split_horizontally"),
            ("ctrl-alt-m", "split_horizontally"),
        ]
        .into_iter()
        .map(|(key, action)| (key.to_string(), action.to_string()))
        .collect();
        for _ in 0..8 {
            let entries = server_shortcuts(&user);
            let split: Vec<_> = entries
                .iter()
                .filter(|entry| entry.action_name == "split_horizontally")
                .collect();
            assert_eq!(split.len(), 1);
            assert_eq!(split[0].raw_key.as_deref(), Some("ctrl-alt-a"));
            assert_eq!(split[0].extra_raw_keys, ["ctrl-alt-m", "ctrl-alt-z"]);
            assert!(split[0].customized);
            for form in ["ctrl+alt+a", "ctrl+alt+m", "ctrl+alt+z"] {
                assert!(split[0].search_key.contains(form), "{form}");
            }
        }
    }

    #[test]
    fn user_only_actions_list_all_their_shortcuts() {
        let unbound_by_default = ACTIONS
            .iter()
            .find(|meta| default_keys(meta.name).is_empty())
            .expect("at least one action ships without a default");
        let user: HashMap<String, String> = [
            ("ctrl-alt-y", unbound_by_default.name),
            ("ctrl-alt-b", unbound_by_default.name),
        ]
        .into_iter()
        .map(|(key, action)| (key.to_string(), action.to_string()))
        .collect();
        let entries = server_shortcuts(&user);
        let entry = entries
            .iter()
            .find(|entry| entry.action_name == unbound_by_default.name)
            .expect("the user-bound action is listed");
        assert_eq!(entry.raw_key.as_deref(), Some("ctrl-alt-b"));
        assert_eq!(entry.extra_raw_keys, ["ctrl-alt-y"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn secondary_renders_as_cmd_glyph_on_macos() {
        assert_eq!(format_keystroke("secondary-shift-d"), "\u{2318}\u{21E7}D");
        assert_eq!(format_keystroke("secondary-tab"), "\u{2318}Tab");
        assert_eq!(format_keystroke("secondary-1"), "\u{2318}1");
        assert_eq!(format_keystroke("cmd-shift-d"), "\u{2318}\u{21E7}D");
        assert_eq!(format_keystroke("secondary-g"), "\u{2318}G");
        assert_eq!(format_keystroke("secondary-j"), "\u{2318}J");
    }
}
