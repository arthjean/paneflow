use gpui::{KeyBindingContextPredicate, KeyContext};
use paneflow_api::methods::config::{BindingTarget, ClientBinding, ClientKeymap};
use paneflow_host::client_key::Chord;

use super::ShortcutEntry;

pub struct ShortcutTable {
    keymap: ClientKeymap,
    chords: Vec<Option<Chord>>,
    entries: Vec<ShortcutEntry>,
}

impl ShortcutTable {
    pub const EMPTY: Self = Self {
        keymap: ClientKeymap {
            revision: 0,
            bindings: Vec::new(),
        },
        chords: Vec::new(),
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
            .map(|row| Chord::parse(&row.binding.key))
            .collect();
        Self {
            keymap,
            chords,
            entries,
        }
    }

    pub fn entries(&self) -> &[ShortcutEntry] {
        &self.entries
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
            .find(|(row, key)| {
                **key == Some(chord)
                    && row.context.as_deref().is_none_or(|context| {
                        KeyBindingContextPredicate::parse(context)
                            .is_ok_and(|predicate| predicate.eval(contexts))
                    })
            })
            .map(|(row, _)| row)
    }

    pub fn lua_label(&self, action: &str) -> Option<String> {
        self.keymap
            .bindings
            .iter()
            .map(|row| &row.binding)
            .find(|row| row.target == BindingTarget::Lua && row.action == action)
            .map(|row| super::format_keystroke(&row.key))
    }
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
