use std::collections::{BTreeMap, HashMap, HashSet};

use paneflow_api::client_key::{WrittenKeys, is_a_mode_name, standard_spelling};
use paneflow_api::default_bindings::{
    DEFAULTS, PLATFORM_DEFAULTS, context_for, repeats_while_held,
};
use paneflow_api::methods::config::{
    ActionKind, ActionSummary, BindingTarget, ClientBinding, ClientDeclaredAction, ClientKeymap,
    ClientKeymapParams, ConfigProblem, DeclaredMode, ENTER_MODE, KeyBindingRow, Keymap,
    KeymapAction, KeymapLayer, KeymapMode, KeymapRemoval, LayerBinding, ServerActions, Severity,
    ShortcutProblem,
};
use paneflow_api::methods::events::{EventData, EventIds};
use paneflow_api::places::{Place, Places};
use paneflow_host::client_key::Chord;
use paneflow_host::worker_lane::KeyRequest;
use paneflow_script::config::{About, split_location};
use serde_json::Value;

use crate::server::Worker;

const DEFAULT_SOURCE: &str = "default";
const SETTINGS_SOURCE: &str = "paneflow.json";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pressed {
    Chord(Chord),
    Unread(String),
}

impl Pressed {
    fn read(key: &str) -> Self {
        Chord::parse(key).map_or_else(|| Self::Unread(key.to_ascii_lowercase()), Self::Chord)
    }
}

fn pressed(keys: &[String]) -> Vec<Pressed> {
    keys.iter().map(|key| Pressed::read(key)).collect()
}

#[derive(Debug, Clone)]
struct Entry {
    on: Vec<Pressed>,
    row: ClientBinding,
    built_in: bool,
    runs_in: Places,
}

impl Entry {
    fn mode(&self) -> Option<&str> {
        self.row.binding.mode.as_deref()
    }

    fn is_at(&self, mode: Option<&str>, on: &[Pressed]) -> bool {
        self.mode() == mode && self.on == on
    }

    fn is_a_function(&self) -> bool {
        self.row.binding.target == BindingTarget::Function
    }

    fn hides_in(&self, beneath: &Self) -> Places {
        let shorter = self.on.len().min(beneath.on.len());
        let same_start = self.on.len() != beneath.on.len()
            && self.mode() == beneath.mode()
            && self.on[..shorter] == beneath.on[..shorter];
        if same_start {
            self.runs_in.and(beneath.runs_in)
        } else {
            Places::of(&[])
        }
    }

    fn does(&self) -> &str {
        if self.is_a_function() {
            "a Lua function"
        } else {
            &self.row.binding.action
        }
    }

    fn about(&self) -> About {
        let row = &self.row.binding;
        About {
            action: Some(row.action.clone()),
            key: Some(row.keys.join(" ")),
            mode: row.mode.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct Blocked {
    mode: String,
    on: Vec<Pressed>,
    keys: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Shortcuts {
    pub revision: u64,
    pub settings: HashMap<String, String>,
    entries: Vec<Entry>,
    blocked: Vec<Blocked>,
    declared: Vec<DeclaredMode>,
    repeats: HashMap<String, bool>,
    known: Option<HashSet<String>>,
    errors: Vec<ShortcutProblem>,
    problems: Vec<ConfigProblem>,
}

pub(super) struct Sources<'a> {
    pub lua: &'a Keymap,
    pub actions: &'a [ActionSummary],
    pub settings: &'a HashMap<String, String>,
}

fn row(written: &str, keys: WrittenKeys, action: &str, source: &str) -> KeyBindingRow {
    KeyBindingRow {
        key: written.into(),
        keys: keys.keys,
        mode: keys.mode,
        action: action.into(),
        source: source.into(),
        target: BindingTarget::Builtin,
        args: None,
        function: None,
        of_the_client: false,
    }
}

pub(super) fn unbound(action: &str, target: BindingTarget) -> KeyBindingRow {
    KeyBindingRow {
        target,
        ..row("", WrittenKeys::default(), action, "client.action")
    }
}

fn check_layer(layer: &KeymapLayer, names: &mut HashSet<String>) -> Result<(), String> {
    let name = &layer.name;
    if name.is_empty() || name.contains(':') {
        return Err(format!(
            "'{name}' is not a layer name: give one that is not empty and has no colon"
        ));
    }
    if !names.insert(name.clone()) {
        return Err(format!("two layers are named '{name}'"));
    }
    let modes = layer
        .bindings
        .iter()
        .map(|binding| &binding.mode)
        .chain(layer.removals.iter().map(|removal| &removal.mode));
    for mode in modes.flatten() {
        if !is_a_mode_name(mode) {
            return Err(format!("layer {name}: '{mode}' is not a mode name"));
        }
    }
    if layer.bindings.iter().any(|binding| binding.keys.is_empty()) {
        return Err(format!("layer {name}: a binding needs at least one key"));
    }
    for removal in &layer.removals {
        if removal.keys.is_empty() && (removal.mode.is_none() || removal.action.is_some()) {
            return Err(format!(
                "layer {name}: a removal without keys removes a whole mode, so it takes a mode and no action"
            ));
        }
    }
    Ok(())
}

impl Shortcuts {
    pub(super) fn build(revision: u64, sources: &Sources<'_>) -> Self {
        let mut map = Self {
            revision,
            settings: sources.settings.clone(),
            ..Self::default()
        };
        map.learn_actions(sources.actions);
        map.lay_window_defaults();
        map.lay_configuration(sources);
        map.settle();
        map
    }

    pub(super) fn for_client(
        revision: u64,
        sources: &Sources<'_>,
        params: &ClientKeymapParams,
        script: Option<&Keymap>,
    ) -> Result<Self, String> {
        let mut names = HashSet::new();
        let layers = |list: &Option<Vec<KeymapLayer>>| list.clone().unwrap_or_default();
        let overrides = layers(&params.overrides);
        for layer in layers(&params.defaults).iter().chain(&overrides) {
            check_layer(layer, &mut names)?;
        }
        let mut map = Self {
            revision,
            ..Self::default()
        };
        map.learn_actions(sources.actions);
        if let Some(actions) = params.actions.as_ref().filter(|list| !list.is_empty()) {
            map.learn_client_actions(actions);
        }
        match &params.defaults {
            Some(defaults) => {
                for layer in defaults {
                    map.lay(layer, sources.actions, true);
                }
            }
            None => map.lay_window_defaults(),
        }
        map.lay_configuration(sources);
        if let Some(script) = script {
            map.lay_lua(script, sources.actions);
        }
        for layer in &overrides {
            map.lay(layer, sources.actions, false);
        }
        map.settle();
        Ok(map)
    }

    fn learn_actions(&mut self, actions: &[ActionSummary]) {
        self.repeats.extend(
            actions
                .iter()
                .filter_map(|action| Some((action.name.clone(), action.repeats?))),
        );
    }

    fn learn_client_actions(&mut self, actions: &[ClientDeclaredAction]) {
        for action in actions {
            if let Some(repeats) = action.repeats {
                self.repeats.entry(action.name.clone()).or_insert(repeats);
            }
        }
        self.known = Some(actions.iter().map(|action| action.name.clone()).collect());
    }

    fn lay_window_defaults(&mut self) {
        for default in DEFAULTS.iter().chain(PLATFORM_DEFAULTS) {
            let keys = WrittenKeys::parse(default.key);
            self.push(
                row(default.key, keys, default.action_name, DEFAULT_SOURCE),
                default.context.map(str::to_owned),
                true,
            );
        }
    }

    fn lay_configuration(&mut self, sources: &Sources<'_>) {
        self.lay_lua(sources.lua, sources.actions);
        let mut sorted: Vec<_> = sources.settings.iter().collect();
        sorted.sort_unstable();
        for (key, action) in sorted {
            let keys = WrittenKeys::parse(key);
            self.apply(row(key, keys, action, SETTINGS_SOURCE), true);
        }
    }

    fn lay_lua(&mut self, lua: &Keymap, actions: &[ActionSummary]) {
        for removal in &lua.unbound {
            let written = WrittenKeys::parse(&removal.key);
            let (mode, keys) = match &removal.mode {
                Some(mode) => (Some(mode.clone()), Vec::new()),
                None => (written.mode.clone(), written.keys.clone()),
            };
            if let Some(unread) = keys.iter().find(|key| Chord::parse(key).is_none()) {
                self.refuse(&removal.source, &removal.key, "none", &not_a_key(unread));
                continue;
            }
            let removal_of = KeymapRemoval {
                keys,
                action: removal.action.clone(),
                mode,
            };
            let removed = self.remove(&removal_of);
            if !removed && !removal.removed_one {
                self.warn_of_a_vain_removal(&removal_of, &removal.source, &removal.key);
            }
        }
        self.declared.extend(lua.modes.iter().cloned());
        for binding in &lua.bindings {
            let mut binding = binding.clone();
            if binding.target == BindingTarget::Builtin
                && actions.iter().any(|action| action.name == binding.action)
            {
                binding.target = BindingTarget::Lua;
            }
            self.apply(binding, false);
        }
    }

    fn lay(&mut self, layer: &KeymapLayer, actions: &[ActionSummary], built_in: bool) {
        for removal in &layer.removals {
            let removed = self.remove(removal);
            let readable = removal.keys.iter().all(|key| Chord::parse(key).is_some());
            if !removed && !built_in && readable {
                let written = WrittenKeys {
                    mode: removal.mode.clone(),
                    keys: removal.keys.clone(),
                };
                self.warn_of_a_vain_removal(removal, &layer.name, &written.to_string());
            }
        }
        for binding in &layer.bindings {
            self.lay_binding(layer, binding, actions, built_in);
        }
    }

    fn lay_binding(
        &mut self,
        layer: &KeymapLayer,
        binding: &LayerBinding,
        actions: &[ActionSummary],
        built_in: bool,
    ) {
        let written = WrittenKeys {
            mode: binding.mode.clone(),
            keys: binding
                .keys
                .iter()
                .map(|key| standard_spelling(key))
                .collect(),
        };
        let mut row = row(&written.to_string(), written, &binding.action, &layer.name);
        row.args = binding.args.clone();
        let context = match actions.iter().find(|action| action.name == row.action) {
            Some(action) => {
                row.target = BindingTarget::Lua;
                let args = Value::Object(row.args.clone().unwrap_or_default());
                if !built_in
                    && self.known.is_some()
                    && let Err(violation) = paneflow_api::schema::validate(&action.args, &args)
                {
                    let message = format!(
                        "{} passes arguments {} does not take: {}",
                        row.key, row.action, violation.message
                    );
                    self.warn(&row, message);
                }
                None
            }
            None => {
                let window_action = context_for(&row.action);
                let unknown = window_action.is_none()
                    && self
                        .known
                        .as_ref()
                        .is_some_and(|known| !known.contains(&row.action));
                if unknown && !built_in {
                    let message = format!(
                        "{} is bound to {}, an action nobody has",
                        row.key, row.action
                    );
                    self.warn(&row, message);
                }
                window_action.flatten().map(str::to_owned)
            }
        };
        let on = pressed(&row.keys);
        self.entries
            .retain(|entry| !entry.is_at(row.mode.as_deref(), &on));
        self.push(row, context, built_in);
    }

    fn push(&mut self, binding: KeyBindingRow, context: Option<String>, built_in: bool) {
        let repeats = self.repeats.get(&binding.action).copied();
        let alone = binding.mode.is_none() && binding.keys.len() == 1;
        self.entries.push(Entry {
            on: pressed(&binding.keys),
            runs_in: Places::of_context(context.as_deref()),
            row: ClientBinding {
                repeats: repeats.unwrap_or_else(|| {
                    alone
                        || binding.target == BindingTarget::Function
                        || repeats_while_held(&binding.action)
                }),
                binding,
                context,
            },
            built_in,
        });
    }

    fn remove(&mut self, removal: &KeymapRemoval) -> bool {
        let mode = removal.mode.as_deref();
        let before = (self.entries.len(), self.blocked.len(), self.declared.len());
        if removal.keys.is_empty() {
            self.entries.retain(|entry| entry.mode() != mode);
            self.blocked
                .retain(|blocked| Some(blocked.mode.as_str()) != mode);
            self.declared
                .retain(|declared| Some(declared.name.as_str()) != mode);
            return before != (self.entries.len(), self.blocked.len(), self.declared.len());
        }
        let on = pressed(&removal.keys);
        self.entries.retain(|entry| {
            !(entry.is_at(mode, &on)
                && removal
                    .action
                    .as_ref()
                    .is_none_or(|action| *action == entry.row.binding.action))
        });
        if let (Some(mode), None) = (mode, &removal.action) {
            self.blocked
                .retain(|blocked| blocked.mode != mode || blocked.on != on);
            self.blocked.push(Blocked {
                mode: mode.to_owned(),
                on,
                keys: removal
                    .keys
                    .iter()
                    .map(|key| standard_spelling(key))
                    .collect(),
            });
            return true;
        }
        before.0 != self.entries.len()
    }

    fn warn_of_a_vain_removal(&mut self, removal: &KeymapRemoval, source: &str, key: &str) {
        let what = match (&removal.action, &removal.mode) {
            (Some(action), _) => format!("{key} is not bound to {action}"),
            (None, Some(mode)) if removal.keys.is_empty() => format!("there is no mode {mode}"),
            _ => format!("{key} is not bound"),
        };
        let about = About {
            action: removal.action.clone(),
            key: (!removal.keys.is_empty()).then(|| removal.keys.join(" ")),
            mode: removal.mode.clone(),
        };
        let message = format!("{what}, so there is nothing to remove");
        self.problems
            .push(placed(about, Severity::Warning, source, message));
    }

    fn warn(&mut self, binding: &KeyBindingRow, message: String) {
        let about = About {
            action: Some(binding.action.clone()),
            key: Some(binding.keys.join(" ")),
            mode: binding.mode.clone(),
        };
        self.problems
            .push(placed(about, Severity::Warning, &binding.source, message));
    }

    fn refuse(&mut self, source: &str, key: &str, action: &str, reason: &str) {
        let (file, line) = split_location(source);
        self.errors.push(ShortcutProblem {
            source: source.into(),
            file,
            line,
            key: key.into(),
            message: format!("{source}: {reason} for {key}"),
        });
        let written = WrittenKeys::parse(key);
        self.problems.push(placed(
            About::binding(action, &written),
            Severity::Error,
            source,
            format!("{reason} for {key}"),
        ));
    }

    fn apply(&mut self, binding: KeyBindingRow, remap: bool) {
        if let Some(unread) = binding.keys.iter().find(|key| Chord::parse(key).is_none()) {
            let reason = not_a_key(unread);
            self.refuse(&binding.source, &binding.key, &binding.action, &reason);
            return;
        }
        if binding.action == "none" {
            self.remove(&KeymapRemoval {
                keys: binding.keys,
                action: None,
                mode: binding.mode,
            });
            return;
        }
        let context = match binding.target {
            BindingTarget::Lua => None,
            BindingTarget::Function => Some("Terminal".to_owned()),
            BindingTarget::Builtin => match context_for(&binding.action) {
                Some(context) => context.map(str::to_owned),
                None if self
                    .known
                    .as_ref()
                    .is_some_and(|known| known.contains(&binding.action)) =>
                {
                    None
                }
                None => {
                    let reason = format!("unknown action {}", binding.action);
                    self.refuse(&binding.source, &binding.key, &binding.action, &reason);
                    return;
                }
            },
        };
        let on = pressed(&binding.keys);
        let function = binding.target == BindingTarget::Function;
        self.entries.retain(|entry| {
            let stays_beside_a_function =
                entry.is_a_function() || entry.row.context.as_deref() != Some("Terminal");
            let gives_way =
                entry.is_at(binding.mode.as_deref(), &on) && !(function && stays_beside_a_function);
            let moved = remap
                && binding.mode.is_none()
                && entry.built_in
                && entry.row.binding.action == binding.action;
            !gives_way && !moved
        });
        self.push(binding, context, false);
    }

    fn settle(&mut self) {
        let mut kept: Vec<Entry> = Vec::new();
        for mut entry in std::mem::take(&mut self.entries).into_iter().rev() {
            let applies_in = entry.runs_in;
            for winner in &kept {
                let hidden = winner.hides_in(&entry);
                if hidden.is_empty() {
                    continue;
                }
                entry.runs_in = entry.runs_in.without(hidden);
                if winner.built_in && entry.built_in {
                    continue;
                }
                let (row, above) = (&entry.row.binding, &winner.row.binding);
                let place = if hidden == applies_in {
                    String::new()
                } else {
                    format!(" in {}", hidden.names())
                };
                let message = format!(
                    "{} ({}) never runs {}{place}: {} ({}) runs {} instead",
                    row.key,
                    row.source,
                    entry.does(),
                    above.key,
                    above.source,
                    winner.does()
                );
                let source = if winner.built_in || split_location(&row.source).1.is_some() {
                    &row.source
                } else {
                    &above.source
                };
                self.problems
                    .push(placed(entry.about(), Severity::Warning, source, message));
            }
            if !entry.runs_in.is_empty() {
                kept.push(entry);
            }
        }
        kept.reverse();
        self.entries = kept;
        self.check_modes();
    }

    fn check_modes(&mut self) {
        let modes = self.modes();
        let mut warnings = Vec::new();
        for entry in &self.entries {
            let binding = &entry.row.binding;
            if binding.action != ENTER_MODE || entry.built_in {
                continue;
            }
            let name = binding.args.as_ref().and_then(|args| args.get("name"));
            let message = match name.and_then(Value::as_str) {
                Some(name) if modes.iter().any(|mode| mode.name == name) => continue,
                Some(name) => format!("{} enters {name}, a mode with no keys", binding.key),
                None => format!(
                    "{} enters no mode: give its name, as in {{ name = \"resize\" }}",
                    binding.key
                ),
            };
            warnings.push(placed(
                entry.about(),
                Severity::Warning,
                &binding.source,
                message,
            ));
        }
        for declared in &self.declared {
            let bound = self
                .entries
                .iter()
                .any(|entry| entry.mode() == Some(&declared.name));
            if !bound {
                let about = About {
                    mode: Some(declared.name.clone()),
                    ..About::default()
                };
                let message = format!("the mode {} has no key bound in it", declared.name);
                warnings.push(placed(about, Severity::Warning, &declared.source, message));
            }
        }
        self.problems.extend(warnings);
    }

    fn modes(&self) -> Vec<KeymapMode> {
        let mut modes: BTreeMap<&str, KeymapMode> = BTreeMap::new();
        let names = self
            .entries
            .iter()
            .filter_map(Entry::mode)
            .chain(self.blocked.iter().map(|blocked| blocked.mode.as_str()))
            .chain(self.declared.iter().map(|declared| declared.name.as_str()));
        for name in names {
            modes.entry(name).or_insert_with(|| KeymapMode {
                name: name.to_owned(),
                ..KeymapMode::default()
            });
        }
        for declared in &self.declared {
            if let Some(mode) = modes.get_mut(declared.name.as_str()) {
                mode.exclusive = declared.exclusive;
            }
        }
        for blocked in &self.blocked {
            if let Some(mode) = modes.get_mut(blocked.mode.as_str()) {
                mode.blocked.push(blocked.keys.clone());
            }
        }
        modes.into_values().collect()
    }

    pub fn warnings(&self) -> impl Iterator<Item = &ConfigProblem> {
        self.problems
            .iter()
            .filter(|problem| problem.severity == Severity::Warning)
    }

    pub fn list(&self) -> ClientKeymap {
        ClientKeymap {
            revision: self.revision,
            bindings: self.entries.iter().map(|entry| entry.row.clone()).collect(),
            modes: self.modes(),
            diagnostics: self.problems.clone(),
            ..ClientKeymap::default()
        }
    }

    pub fn named(&self, name: &str, key: Option<&str>) -> Option<KeyBindingRow> {
        self.entries
            .iter()
            .rev()
            .filter(|entry| !entry.is_a_function())
            .map(|entry| &entry.row.binding)
            .find(|row| row.action == name && key.is_none_or(|key| row.key == key))
            .cloned()
    }

    pub fn lookup(&self, request: &KeyRequest) -> Vec<ClientBinding> {
        let runs_in_a_terminal = |entry: &&Entry| entry.runs_in.has(Place::Terminal);
        let bindings = || self.entries.iter().rev().filter(runs_in_a_terminal);
        let found = match &request.binding {
            Some(key) => bindings().find(|entry| entry.row.binding.key == *key),
            None => request.chords.iter().find_map(|chord| {
                let on: Vec<_> = request
                    .prefix
                    .iter()
                    .chain([chord])
                    .map(|chord| Pressed::Chord(*chord))
                    .collect();
                bindings().find(|entry| entry.is_at(None, &on))
            }),
        };
        let Some(found) = found else {
            return Vec::new();
        };
        if !found.is_a_function() {
            return vec![found.row.clone()];
        }
        bindings()
            .filter(|entry| entry.is_a_function() && entry.is_at(found.mode(), &found.on))
            .map(|entry| entry.row.clone())
            .collect()
    }

    pub fn report(&self, worker: &Worker, before: &Self) {
        for problem in &self.errors {
            worker.events.append(
                EventIds::default(),
                &EventData::ConfigError(problem.clone()),
            );
        }
        if self.settings == before.settings {
            return;
        }
        for problem in self.warnings() {
            if before.problems.contains(problem) {
                continue;
            }
            let source = match (&problem.file, problem.line) {
                (Some(file), Some(line)) => format!("{file}:{line}"),
                _ => SETTINGS_SOURCE.to_owned(),
            };
            worker.events.append(
                EventIds::default(),
                &EventData::ConfigError(ShortcutProblem {
                    message: format!("{source}: {}", problem.message),
                    source,
                    file: problem.file.clone(),
                    line: problem.line,
                    key: problem.key.clone().unwrap_or_default(),
                }),
            );
        }
    }
}

fn placed(about: About, severity: Severity, source: &str, message: String) -> ConfigProblem {
    let mut problem = about.problem(severity, source, message);
    if source == SETTINGS_SOURCE {
        problem.file = Some(source.to_owned());
    }
    problem
}

fn not_a_key(unread: &str) -> String {
    if unread.is_empty() {
        "missing key".into()
    } else {
        format!("invalid chord {unread}")
    }
}

pub(super) fn listed_actions(actions: &[ActionSummary], which: ServerActions) -> Vec<KeymapAction> {
    let mut listed = Vec::new();
    if which != ServerActions::None {
        listed.extend(actions.iter().map(|action| KeymapAction {
            name: action.name.clone(),
            kind: ActionKind::Lua,
            title: Some(action.title.clone()),
            description: action.description.clone(),
            category: Some(action.category.clone()),
            keywords: action.keywords.clone(),
            args: Some(action.args.clone()),
            repeats: action.repeats,
            source: Some(action.source.clone()),
        }));
    }
    if which == ServerActions::All {
        listed.extend(
            crate::control_lane::server_actions().map(|name| KeymapAction {
                name: name.to_owned(),
                kind: ActionKind::Server,
                title: None,
                description: None,
                category: None,
                keywords: Vec::new(),
                args: None,
                repeats: repeats_while_held(name).then_some(true),
                source: None,
            }),
        );
    }
    listed
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;

    fn build(lua: &Keymap, settings: &[(&str, &str)]) -> Shortcuts {
        let settings = settings
            .iter()
            .map(|(key, action)| ((*key).to_owned(), (*action).to_owned()))
            .collect();
        Shortcuts::build(
            1,
            &Sources {
                lua,
                actions: &[],
                settings: &settings,
            },
        )
    }

    fn bound(rows: &[(&str, &str)]) -> Keymap {
        Keymap {
            bindings: rows
                .iter()
                .enumerate()
                .map(|(index, (key, action))| {
                    let source = format!("init.lua:{}", index + 1);
                    row(key, WrittenKeys::parse(key), action, &source)
                })
                .collect(),
            ..Keymap::default()
        }
    }

    fn typed(prefix: &[&str], key: &str) -> KeyRequest {
        let read = |key: &str| Chord::parse(key).unwrap();
        KeyRequest {
            prefix: prefix.iter().map(|key| read(key)).collect(),
            chords: vec![read(key)],
            ..KeyRequest::default()
        }
    }

    fn action(map: &Shortcuts, prefix: &[&str], key: &str) -> Option<String> {
        let found = map.lookup(&typed(prefix, key));
        Some(found.first()?.binding.action.clone())
    }

    #[test]
    fn client_key_matches_only_terminal_contexts_and_preserves_lua_arguments() {
        let mut lua = bound(&[("shift+ctrl+c", "copy_data")]);
        lua.bindings[0].target = BindingTarget::Lua;
        lua.bindings[0].args = Some(Map::from_iter([("mode".into(), json!("text"))]));
        let defaults = build(&Keymap::default(), &[]);
        let copy = |map: &Shortcuts| action(map, &[], "ctrl-shift-c");
        assert_eq!(copy(&defaults).as_deref(), Some("terminal_copy"));
        assert_eq!(action(&defaults, &[], "enter"), None);
        let found = build(&lua, &[]).lookup(&typed(&[], "ctrl-shift-c"));
        assert_eq!(found[0].binding, lua.bindings[0]);
        assert_eq!(copy(&build(&lua, &[("ctrl-shift-c", "none")])), None);
    }

    #[test]
    fn a_shortcut_written_with_an_accented_letter_is_listed_beside_its_digit() {
        let map = build(&Keymap::default(), &[("ctrl-é", "new_tab")]);
        assert!(map.problems.is_empty(), "{:?}", map.problems);
        assert_eq!(action(&map, &[], "ctrl-é").as_deref(), Some("new_tab"));
        assert_ne!(Chord::parse("ctrl-é"), Chord::parse("ctrl-è"));
        assert_eq!(action(&map, &[], "ctrl-É").as_deref(), Some("new_tab"));
        assert_eq!(Chord::parse("ctrl-eacute"), None);
        let digit = if cfg!(target_os = "macos") {
            "cmd-2"
        } else {
            "ctrl-2"
        };
        assert_eq!(
            action(&map, &[], digit).as_deref(),
            Some("select_workspace_2")
        );
    }

    #[test]
    fn a_sequence_and_its_first_key_cannot_both_run_and_the_newer_one_stays() {
        let map = build(&bound(&[("ctrl-k", "quit"), ("ctrl-k>s", "new_tab")]), &[]);
        assert_eq!(action(&map, &[], "ctrl-k"), None);
        assert_eq!(action(&map, &["ctrl-k"], "s").as_deref(), Some("new_tab"));
        let [problem] = &map.problems[..] else {
            panic!("{:?}", map.problems);
        };
        assert_eq!(
            (problem.line, problem.key.as_deref()),
            (Some(1), Some("ctrl-k"))
        );
        assert_eq!(problem.action.as_deref(), Some("quit"));
        for source in ["init.lua:1", "init.lua:2"] {
            assert!(problem.message.contains(source), "{problem:?}");
        }
        let swapped = build(&bound(&[("ctrl-k>s", "new_tab"), ("ctrl-k", "quit")]), &[]);
        assert_eq!(action(&swapped, &[], "ctrl-k").as_deref(), Some("quit"));
        assert_eq!(action(&swapped, &["ctrl-k"], "s"), None);
        assert_eq!(swapped.problems[0].key.as_deref(), Some("ctrl-k s"));
        let settings = build(&bound(&[("ctrl-k>s", "new_tab")]), &[("ctrl-k", "quit")]);
        assert_eq!(action(&settings, &[], "ctrl-k").as_deref(), Some("quit"));
        assert_eq!(settings.problems[0].line, Some(1));
        let only_in_markdown = bound(&[("ctrl-k>s", "new_tab"), ("ctrl-k", "markdown_copy")]);
        let both = build(&only_in_markdown, &[]);
        assert_eq!(action(&both, &["ctrl-k"], "s").as_deref(), Some("new_tab"));
        let [problem] = &both.problems[..] else {
            panic!("{:?}", both.problems);
        };
        assert_eq!(problem.line, Some(1));
        assert_eq!(
            problem.message,
            "ctrl-k>s (init.lua:1) never runs new_tab in Markdown previews: \
             ctrl-k (init.lua:2) runs markdown_copy instead"
        );
    }

    fn settled(rows: &[(&str, Option<&str>, BindingTarget)]) -> Shortcuts {
        let mut map = Shortcuts::default();
        for (index, (key, context, target)) in rows.iter().enumerate() {
            let source = format!("init.lua:{}", index + 1);
            let mut binding = row(key, WrittenKeys::parse(key), "quit", &source);
            binding.target = *target;
            map.push(binding, context.map(str::to_owned), false);
        }
        map.settle();
        map
    }

    fn row_that_runs(
        rows: &[(&str, Option<&str>, BindingTarget)],
        typed: &str,
        place: Place,
    ) -> Option<usize> {
        let typed = WrittenKeys::parse(typed);
        for count in 1..=typed.keys.len() {
            let (index, keys) = rows.iter().enumerate().rev().find_map(|(index, row)| {
                let bound = WrittenKeys::parse(row.0);
                let begins = bound.mode == typed.mode
                    && bound.keys.len() >= count
                    && bound.keys[..count] == typed.keys[..count];
                (begins && Places::of_context(row.1).has(place)).then_some((index, bound.keys))
            })?;
            if keys.len() == count {
                return Some(index);
            }
        }
        None
    }

    #[test]
    fn a_shortcut_is_reported_for_exactly_the_places_where_another_takes_its_keys() {
        let contexts: HashSet<_> = DEFAULTS
            .iter()
            .chain(PLATFORM_DEFAULTS)
            .map(|default| default.context)
            .chain([None, Some("Terminal")])
            .collect();
        let pairs = contexts
            .iter()
            .flat_map(|older| contexts.iter().map(move |newer| (*older, *newer)));
        let mut reported = 0;
        for (older, newer) in pairs {
            for (old_key, new_key) in [
                ("f13", "f13>x"),
                ("f13>x", "f13"),
                ("f13>x", "f13>x>y"),
                ("f13>x>y", "f13>x"),
                ("f13>x", "f13>y"),
                ("f13", "resize/f13>x"),
                ("resize/f13", "resize/f13>x"),
                ("resize/f13>x", "resize/f13"),
                ("resize/f13>x", "jump/f13"),
            ] {
                let rows = [
                    (old_key, older, BindingTarget::Builtin),
                    (new_key, newer, BindingTarget::Function),
                ];
                let map = settled(&rows);
                let case = format!("{old_key} in {older:?}, then {new_key} in {newer:?}");
                let applies_in = Places::of_context(older);
                let lost: Vec<_> = paneflow_api::places::PLACES
                    .into_iter()
                    .filter(|place| applies_in.has(*place))
                    .filter(|place| row_that_runs(&rows, old_key, *place) != Some(0))
                    .collect();
                let lost = Places::of(&lost);
                let kept = map
                    .entries
                    .iter()
                    .find(|entry| entry.row.binding.key == old_key);
                let left = kept.map_or(Places::of(&[]), |entry| entry.runs_in);
                assert_eq!(left, applies_in.without(lost), "{case}");
                assert_eq!(map.problems.len(), usize::from(!lost.is_empty()), "{case}");
                let Some(problem) = map.problems.first() else {
                    continue;
                };
                reported += 1;
                assert_eq!(problem.line, Some(1), "{case}");
                let place = if lost == applies_in {
                    String::new()
                } else {
                    format!(" in {}", lost.names())
                };
                assert_eq!(
                    problem.message,
                    format!(
                        "{old_key} (init.lua:1) never runs quit{place}: {new_key} (init.lua:2) \
                         runs a Lua function instead"
                    ),
                    "{case}"
                );
            }
        }
        assert!(reported > 0);
    }

    #[test]
    fn two_shortcuts_can_hide_a_third_one_everywhere_together() {
        use paneflow_api::default_bindings::{FIND_BAR, FIND_FIELD};

        let map = settled(&[
            ("f13>x", Some(FIND_BAR), BindingTarget::Builtin),
            ("f13", Some(FIND_FIELD), BindingTarget::Builtin),
            ("f13", Some("Terminal"), BindingTarget::Function),
        ]);
        assert_eq!(map.entries.len(), 2);
        let messages: Vec<_> = map.problems.iter().map(|it| it.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "f13>x (init.lua:1) never runs quit in terminals being searched: \
                 f13 (init.lua:3) runs a Lua function instead",
                "f13>x (init.lua:1) never runs quit in the terminal search field: \
                 f13 (init.lua:2) runs quit instead",
            ]
        );
    }

    #[test]
    fn a_key_sent_alone_never_runs_what_a_sequence_took_from_terminals() {
        let mut lua = bound(&[("ctrl-b", "quit"), ("ctrl-b>c", "function")]);
        lua.bindings[1].target = BindingTarget::Function;
        let map = build(&lua, &[]);
        assert_eq!(action(&map, &[], "ctrl-b"), None);
        assert!(
            map.entries
                .iter()
                .any(|entry| entry.row.binding.key == "ctrl-b")
        );
        assert_eq!(
            map.problems[0].message,
            "ctrl-b (init.lua:1) never runs quit in terminals: \
             ctrl-b>c (init.lua:2) runs a Lua function instead"
        );
    }

    #[test]
    fn a_mode_keeps_its_keys_to_itself_and_reports_what_leads_nowhere() {
        let mut lua = bound(&[("resize/ctrl-t", "focus_left"), ("ctrl-r", ENTER_MODE)]);
        lua.bindings[1].args = Some(Map::from_iter([("name".into(), json!("resise"))]));
        lua.modes = vec![DeclaredMode {
            name: "empty".into(),
            exclusive: true,
            source: "init.lua:9".into(),
        }];
        let map = build(&lua, &[("resize/x", "none"), ("resize/", "quit")]);
        assert_ne!(action(&map, &[], "ctrl-t").as_deref(), Some("focus_left"));
        let within = KeyRequest {
            binding: Some("resize/ctrl-t".into()),
            ..KeyRequest::default()
        };
        assert_eq!(map.lookup(&within)[0].binding.action, "focus_left");
        let modes = map.modes();
        assert_eq!(modes[0].name, "empty");
        assert!(modes[0].exclusive && !modes[1].exclusive);
        assert_eq!(modes[1].blocked, [["x"]]);
        let about: Vec<_> = map
            .problems
            .iter()
            .map(|problem| (problem.line, problem.severity))
            .collect();
        assert_eq!(
            about,
            [
                (None, Severity::Error),
                (Some(2), Severity::Warning),
                (Some(9), Severity::Warning)
            ],
            "{:?}",
            map.problems
        );
        assert!(map.problems[1].message.contains("resise"));
    }

    #[test]
    fn an_action_repeats_from_its_own_word_then_from_where_it_is_bound() {
        let rows = [
            ("ctrl-j", "quit"),
            ("ctrl-b>q", "quit"),
            ("resize/q", "quit"),
            ("resize/left", "focus_left"),
            ("ctrl-b>s", "steady"),
        ];
        let mut lua = bound(&rows);
        lua.bindings[4].target = BindingTarget::Lua;
        let steady: ActionSummary = serde_json::from_value(json!({
            "name": "steady", "title": "Steady", "category": "Actions", "keywords": [],
            "args": {}, "agents": false, "repeats": true, "source": "init.lua:1"
        }))
        .unwrap();
        let map = Shortcuts::build(
            1,
            &Sources {
                lua: &lua,
                actions: &[steady],
                settings: &HashMap::new(),
            },
        );
        let repeats: Vec<_> = rows
            .iter()
            .map(|(key, _)| {
                let listed = map.list().bindings;
                listed
                    .iter()
                    .find(|row| row.binding.key == *key)
                    .unwrap()
                    .repeats
            })
            .collect();
        assert_eq!(repeats, [true, false, false, true, true]);
    }
}
