use std::collections::HashMap;

use paneflow_api::default_bindings::{DEFAULTS, PLATFORM_DEFAULTS, context_for};
use paneflow_api::methods::config::{
    BindingTarget, CONFIG_ERROR, ClientBinding, ClientKeymap, KeyBindingRow, Keymap,
};
use paneflow_api::methods::events::EventIds;
use paneflow_host::client_key::Chord;
use serde_json::{Map, json};

use crate::server::Worker;

#[derive(Default)]
pub(super) struct Shortcuts {
    pub revision: u64,
    pub settings: HashMap<String, String>,
    bindings: Vec<(Chord, ClientBinding)>,
    errors: Vec<(String, String, String)>,
}

fn builtin(key: &str, action: &str, source: &str) -> KeyBindingRow {
    KeyBindingRow {
        key: key.into(),
        action: action.into(),
        source: source.into(),
        target: BindingTarget::Builtin,
        args: None,
    }
}

impl Shortcuts {
    pub fn build(revision: u64, lua: &Keymap, settings: HashMap<String, String>) -> Self {
        let mut map = Self {
            revision,
            ..Self::default()
        };
        for d in DEFAULTS.iter().chain(PLATFORM_DEFAULTS) {
            if let Some(chord) = Chord::parse(d.key) {
                map.bindings.push((
                    chord,
                    ClientBinding {
                        binding: builtin(d.key, d.action_name, "default"),
                        context: d.context.map(str::to_owned),
                    },
                ));
            }
        }
        for u in &lua.unbound {
            map.apply(builtin(&u.key, "none", &u.source), false);
        }
        for b in &lua.bindings {
            map.apply(b.clone(), false);
        }
        let mut sorted: Vec<_> = settings.iter().collect();
        sorted.sort_unstable();
        for (key, action) in sorted {
            map.apply(builtin(key, action, "paneflow.json"), true);
        }
        map.settings = settings;
        map
    }

    fn apply(&mut self, binding: KeyBindingRow, remap: bool) {
        let Some(chord) = Chord::parse(&binding.key) else {
            self.errors
                .push((binding.source, binding.key, "invalid chord".into()));
            return;
        };
        let unbind = binding.action == "none";
        let context = if binding.target == BindingTarget::Lua || unbind {
            None
        } else if let Some(context) = context_for(&binding.action) {
            context.map(str::to_owned)
        } else {
            self.errors.push((
                binding.source,
                binding.key,
                format!("unknown action {}", binding.action),
            ));
            return;
        };
        self.bindings.retain(|(key, row)| {
            *key != chord
                && !(remap
                    && row.binding.source == "default"
                    && row.binding.action == binding.action)
        });
        if !unbind {
            self.bindings
                .push((chord, ClientBinding { binding, context }));
        }
    }

    pub fn list(&self) -> ClientKeymap {
        ClientKeymap {
            revision: self.revision,
            bindings: self.bindings.iter().map(|(_, b)| b.clone()).collect(),
        }
    }

    pub fn named(&self, name: &str, key: Option<&str>) -> Option<KeyBindingRow> {
        self.bindings
            .iter()
            .rev()
            .map(|(_, row)| &row.binding)
            .find(|row| row.action == name && key.is_none_or(|key| row.key == key))
            .cloned()
    }

    pub fn lookup(&self, chord: Chord) -> Option<KeyBindingRow> {
        self.bindings
            .iter()
            .rev()
            .find(|(key, b)| {
                *key == chord && matches!(b.context.as_deref(), None | Some("Terminal"))
            })
            .map(|(_, b)| b.binding.clone())
    }

    pub fn report(&self, worker: &Worker) {
        for (source, key, reason) in &self.errors {
            worker.events.append(
                CONFIG_ERROR,
                EventIds::default(),
                Map::from_iter([
                    ("source".into(), json!(source)),
                    ("key".into(), json!(key)),
                    (
                        "message".into(),
                        json!(format!("{source}: {reason} for {key}")),
                    ),
                ]),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_key_matches_only_terminal_contexts_and_preserves_lua_arguments() {
        let mut row = builtin("shift+ctrl+c", "copy_data", "init.lua:7");
        row.target = BindingTarget::Lua;
        row.args = Some(Map::from_iter([("mode".into(), json!("text"))]));
        let lua = Keymap {
            bindings: vec![row.clone()],
            unbound: vec![],
        };
        let chord = Chord::parse("ctrl-shift-c").unwrap();
        let defaults = Shortcuts::build(1, &Keymap::default(), HashMap::new());
        assert_eq!(defaults.lookup(chord).unwrap().action, "terminal_copy");
        assert!(defaults.lookup(Chord::parse("enter").unwrap()).is_none());
        let bound = Shortcuts::build(2, &lua, HashMap::new());
        assert_eq!(bound.lookup(chord), Some(row));
        let cleared = Shortcuts::build(
            3,
            &lua,
            HashMap::from([("ctrl-shift-c".into(), "none".into())]),
        );
        assert!(cleared.lookup(chord).is_none());
    }

    #[test]
    fn a_shortcut_written_with_an_accented_letter_is_listed_beside_its_digit() {
        let settings = HashMap::from([("ctrl-é".into(), "new_tab".into())]);
        let map = Shortcuts::build(1, &Keymap::default(), settings);
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        let action = |key: &str| map.lookup(Chord::parse(key)?).map(|row| row.action);
        assert_eq!(action("ctrl-é").as_deref(), Some("new_tab"));
        assert_ne!(Chord::parse("ctrl-é"), Chord::parse("ctrl-è"));
        assert_eq!(action("ctrl-É").as_deref(), Some("new_tab"));
        assert_eq!(Chord::parse("ctrl-eacute"), None);
        let digit = if cfg!(target_os = "macos") {
            "cmd-2"
        } else {
            "ctrl-2"
        };
        assert_eq!(action(digit).as_deref(), Some("select_workspace_2"));
    }
}
