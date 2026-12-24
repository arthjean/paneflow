use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, Context, FocusHandle, KeyContext, KeyDownEvent, KeyUpEvent, SharedString, Window,
    WindowId, deferred, div, prelude::*, px,
};
use paneflow_api::methods::config::{
    BindingTarget, ClientBinding, ENTER_MODE, EXIT_ALL_MODES, EXIT_MODE, is_a_mode_action,
};
use serde_json::{Map, Value};

use crate::PaneFlowApp;
use crate::keybindings::{FoundKeys, PressedKey, ShortcutTable, TypedShortcut, is_bare_modifier};
use crate::settings::components::{floating_shadow, select_menu_surface, surface_edge};
use crate::terminal::held_keys::{
    HeldBefore, HeldSequence, KeyOrder, KeyUse, key_id, order_next_key,
};
use crate::theme::ColorPalette;
use crate::ui_primitives::interface_style::{circular, frame_corner};
use crate::ui_primitives::squircle::squircle_fill;

const BADGE_HEIGHT: f32 = 28.;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveMode {
    name: String,
    once: bool,
}

struct Sequence {
    keys: Vec<PressedKey>,
    typed_in: TypedIn,
    focus: Option<FocusHandle>,
}

enum TypedIn {
    Terminal(Rc<HeldSequence>),
    Elsewhere(Vec<KeyDownEvent>),
}

enum KeyDown {
    Held,
    Ran(Box<ClientBinding>),
    Ignored,
}

#[derive(Default)]
pub(crate) struct KeyModes {
    host: Option<String>,
    modes: Vec<ActiveMode>,
    sequence: Option<Sequence>,
    down: HashMap<String, KeyDown>,
    replaying: bool,
}

enum Step {
    Runs {
        row: Box<ClientBinding>,
        server_matches_it_too: bool,
    },
    Waits,
    Blocked,
    OutsideTheMode,
    LeavesTheMode,
    Unbound,
}

#[derive(Default)]
struct WindowsThatIgnoreText(HashSet<WindowId>);

impl gpui::Global for WindowsThatIgnoreText {}

pub(crate) fn ignores_text(window: &Window, cx: &gpui::App) -> bool {
    cx.try_global::<WindowsThatIgnoreText>()
        .is_some_and(|windows| windows.0.contains(&window.window_handle().window_id()))
}

pub(crate) fn ignore_text(window: WindowId, ignores: bool, cx: &mut gpui::App) {
    let ignored = cx
        .try_global::<WindowsThatIgnoreText>()
        .is_some_and(|windows| windows.0.contains(&window));
    if ignores == ignored {
        return;
    }
    let windows = &mut cx.default_global::<WindowsThatIgnoreText>().0;
    if ignores {
        windows.insert(window);
    } else {
        windows.remove(&window);
    }
}

impl KeyModes {
    fn step(
        &self,
        table: &ShortcutTable,
        pressed: &[PressedKey],
        typed: &TypedShortcut,
        contexts: &[KeyContext],
        key: KeyFacts,
    ) -> Step {
        let step_of = |found: Option<FoundKeys<'_>>| match found {
            Some(FoundKeys::Runs(row)) => Step::Runs {
                row: Box::new(row.clone()),
                server_matches_it_too: false,
            },
            Some(FoundKeys::Waits) => Step::Waits,
            Some(FoundKeys::Blocked) => Step::Blocked,
            None => Step::Unbound,
        };
        let alone = pressed.len() == 1;
        for mode in self.modes.iter().rev() {
            let step = step_of(table.pressed(Some(&mode.name), pressed, contexts));
            match step {
                Step::Unbound | Step::Blocked if alone && key.leaves => {
                    return Step::LeavesTheMode;
                }
                Step::Unbound => {}
                step => return step,
            }
            if table.mode(&mode.name).is_some_and(|mode| mode.exclusive) {
                return Step::OutsideTheMode;
            }
        }
        if !alone {
            return step_of(table.pressed(None, pressed, contexts));
        }
        if key.types_a_character {
            return Step::Unbound;
        }
        match table.typed(typed, contexts) {
            Some(matched) if matched.starts_a_sequence() => Step::Waits,
            Some(matched) => Step::Runs {
                row: Box::new(matched.row.clone()),
                server_matches_it_too: matched.server_matches_it_too,
            },
            None => Step::Unbound,
        }
    }

    pub(super) fn shown(&self) -> Option<String> {
        let modes = self.modes.iter().map(|mode| mode.name.as_str());
        let mut shown = modes.collect::<Vec<_>>().join(" / ");
        if let Some(sequence) = &self.sequence {
            if !shown.is_empty() {
                shown.push_str(": ");
            }
            for key in &sequence.keys {
                shown.push_str(&key.shown);
                shown.push(' ');
            }
            shown.push('\u{2026}');
        }
        (!shown.is_empty()).then_some(shown)
    }

    fn end_sequence(&mut self, given_back: bool) -> Option<Sequence> {
        let ended = self.sequence.take()?;
        if given_back {
            self.down.retain(|_, down| !matches!(down, KeyDown::Held));
        } else {
            for down in self.down.values_mut() {
                if matches!(down, KeyDown::Held) {
                    *down = KeyDown::Ignored;
                }
            }
        }
        Some(ended)
    }

    pub(crate) fn window_left(&mut self) {
        if self
            .sequence
            .as_ref()
            .is_some_and(|sequence| matches!(sequence.typed_in, TypedIn::Elsewhere(_)))
        {
            self.sequence = None;
        }
        self.down.clear();
    }
}

#[derive(Clone, Copy)]
struct KeyFacts {
    leaves: bool,
    types_a_character: bool,
}

fn repeats_arrive_as_presses(cx: &gpui::App) -> bool {
    cfg!(target_os = "linux") && cx.compositor_name() == "X11"
}

struct TypedKey<'a> {
    event: &'a KeyDownEvent,
    id: String,
    in_a_terminal: bool,
}

impl PaneFlowApp {
    fn key_table(&self) -> &ShortcutTable {
        self.remote_hosts
            .shortcuts()
            .unwrap_or(&self.lua_config.shortcuts)
    }

    pub(super) fn handle_client_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        order_next_key(None);
        if self.recording_shortcut.is_some()
            || self.key_modes.replaying
            || is_bare_modifier(&event.keystroke)
        {
            return;
        }
        let contexts = window.context_stack();
        let key = TypedKey {
            event,
            id: key_id(&event.keystroke),
            in_a_terminal: contexts
                .last()
                .is_some_and(|context| context.contains("Terminal")),
        };
        let shown = self.key_modes.shown();
        self.settle_key_modes(cx);
        self.drop_a_sequence_typed_elsewhere(window, cx);
        self.match_key(&key, &contexts, window, cx);
        self.sync_key_modes(shown, window.window_handle().window_id(), cx);
    }

    fn match_key(
        &mut self,
        key: &TypedKey<'_>,
        contexts: &[KeyContext],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let event = key.event;
        let repeats = event.is_held
            || (repeats_arrive_as_presses(cx) && self.key_modes.down.contains_key(&key.id));
        if !repeats {
            self.key_modes.down.remove(&key.id);
        } else if self.repeat_key(key, window, cx) {
            return;
        }
        let types_a_character = key.in_a_terminal && event.prefer_character_input;
        let idle = self.key_modes.modes.is_empty() && self.key_modes.sequence.is_none();
        if idle && types_a_character {
            return;
        }
        let facts = KeyFacts {
            leaves: event.keystroke.key == "escape" && !event.keystroke.modifiers.modified(),
            types_a_character,
        };
        let typed = TypedShortcut::pressed(event, cx);
        let this_key = TypedShortcut::within_a_sequence(event, cx);
        let step = |app: &Self, pressed: &[PressedKey]| {
            app.key_modes
                .step(app.key_table(), pressed, &typed, contexts, facts)
        };
        let mut before = HeldBefore::GiveBack;
        if repeats {
            let alone = std::slice::from_ref(&this_key);
            match step(self, alone) {
                Step::Waits | Step::Unbound => {}
                Step::OutsideTheMode | Step::Blocked | Step::LeavesTheMode => {
                    self.use_key(key, HeldBefore::Keep, KeyUse::Ignore, KeyDown::Ignored, cx);
                }
                Step::Runs {
                    row,
                    server_matches_it_too,
                } => self.run_key(key, before, row, server_matches_it_too, window, cx),
            }
            return;
        }
        if let Some(pending) = &self.key_modes.sequence {
            let mut pressed = pending.keys.clone();
            pressed.push(this_key.clone());
            match step(self, &pressed) {
                Step::Runs { row, .. } => {
                    self.key_modes.end_sequence(false);
                    self.run_key(key, HeldBefore::Forget, row, false, window, cx);
                    return;
                }
                Step::Waits => {
                    self.hold_key(key, HeldBefore::Keep, this_key, window, cx);
                    return;
                }
                Step::Blocked => {
                    self.key_modes.end_sequence(false);
                    self.use_key(
                        key,
                        HeldBefore::Forget,
                        KeyUse::Ignore,
                        KeyDown::Ignored,
                        cx,
                    );
                    return;
                }
                Step::OutsideTheMode | Step::Unbound | Step::LeavesTheMode if facts.leaves => {
                    self.key_modes.end_sequence(false);
                    self.use_key(
                        key,
                        HeldBefore::Forget,
                        KeyUse::Ignore,
                        KeyDown::Ignored,
                        cx,
                    );
                    return;
                }
                Step::OutsideTheMode => {
                    self.key_modes.end_sequence(false);
                    before = HeldBefore::Forget;
                }
                Step::Unbound | Step::LeavesTheMode => {
                    let ended = self.key_modes.end_sequence(true);
                    if let Some(Sequence {
                        typed_in: TypedIn::Elsewhere(keys),
                        ..
                    }) = ended
                    {
                        self.type_again(keys, event, window, cx);
                        return;
                    }
                    before = HeldBefore::GiveBack;
                }
            }
        }
        match step(self, std::slice::from_ref(&this_key)) {
            Step::Runs {
                row,
                server_matches_it_too,
            } => self.run_key(key, before, row, server_matches_it_too, window, cx),
            Step::Waits => self.hold_key(key, before, this_key, window, cx),
            Step::Blocked | Step::OutsideTheMode => {
                self.use_key(key, before, KeyUse::Ignore, KeyDown::Ignored, cx);
            }
            Step::LeavesTheMode => {
                self.key_modes.modes.pop();
                self.use_key(key, before, KeyUse::Ignore, KeyDown::Ignored, cx);
            }
            Step::Unbound => order_next_key(key.in_a_terminal.then_some(KeyOrder {
                before,
                key: KeyUse::Type,
            })),
        }
    }

    fn repeat_key(
        &mut self,
        key: &TypedKey<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.key_modes.down.get(&key.id) {
            None => return false,
            Some(KeyDown::Held) => {
                let held = match &mut self.key_modes.sequence {
                    Some(Sequence {
                        typed_in: TypedIn::Terminal(held),
                        ..
                    }) => KeyUse::Hold(Rc::clone(held)),
                    _ => KeyUse::Ignore,
                };
                self.use_key(key, HeldBefore::Keep, held, KeyDown::Held, cx);
            }
            Some(KeyDown::Ran(row)) if row.repeats && !is_a_mode_action(&row.binding.action) => {
                let row = row.clone();
                self.run_key(key, HeldBefore::Keep, row, false, window, cx);
            }
            Some(KeyDown::Ran(_) | KeyDown::Ignored) => {
                order_next_key(key.in_a_terminal.then_some(KeyOrder {
                    before: HeldBefore::Keep,
                    key: KeyUse::Ignore,
                }));
                if !key.in_a_terminal {
                    cx.stop_propagation();
                }
            }
        }
        true
    }

    fn use_key(
        &mut self,
        key: &TypedKey<'_>,
        before: HeldBefore,
        used: KeyUse,
        down: KeyDown,
        cx: &mut Context<Self>,
    ) {
        self.key_modes.down.insert(key.id.clone(), down);
        if key.in_a_terminal {
            order_next_key(Some(KeyOrder { before, key: used }));
        } else {
            cx.stop_propagation();
        }
    }

    fn hold_key(
        &mut self,
        key: &TypedKey<'_>,
        before: HeldBefore,
        pressed: PressedKey,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let wake = self.app_wake.clone();
        let sequence = self.key_modes.sequence.get_or_insert_with(|| Sequence {
            keys: Vec::new(),
            typed_in: if key.in_a_terminal {
                TypedIn::Terminal(HeldSequence::new(wake))
            } else {
                TypedIn::Elsewhere(Vec::new())
            },
            focus: window.focused(cx),
        });
        sequence.keys.push(pressed);
        let used = match &mut sequence.typed_in {
            TypedIn::Terminal(held) => KeyUse::Hold(Rc::clone(held)),
            TypedIn::Elsewhere(keys) => {
                keys.push(key.event.clone());
                KeyUse::Ignore
            }
        };
        self.use_key(key, before, used, KeyDown::Held, cx);
    }

    fn run_key(
        &mut self,
        key: &TypedKey<'_>,
        before: HeldBefore,
        row: Box<ClientBinding>,
        server_matches_it_too: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let binding = &row.binding;
        if is_a_mode_action(&binding.action) {
            self.leave_a_mode_entered_once(binding.mode.as_deref());
            let (action, args) = (binding.action.clone(), binding.args.clone());
            self.run_mode_action(&action, args.as_ref(), cx);
            self.use_key(key, before, KeyUse::Ignore, KeyDown::Ran(row), cx);
            return;
        }
        if key.in_a_terminal && server_matches_it_too {
            order_next_key(Some(KeyOrder {
                before,
                key: KeyUse::Type,
            }));
            return;
        }
        self.leave_a_mode_entered_once(binding.mode.as_deref());
        let is_a_function = binding.target == BindingTarget::Function;
        let is_more_than_a_key = binding.keys.len() > 1 || binding.mode.is_some();
        let runs_in_a_terminal = matches!(row.context.as_deref(), None | Some("Terminal"));
        if key.in_a_terminal && runs_in_a_terminal && (is_more_than_a_key || is_a_function) {
            let run = KeyUse::Run {
                binding: binding.key.clone(),
                may_be_refused: is_a_function,
            };
            self.use_key(key, before, run, KeyDown::Ran(row), cx);
            return;
        }
        self.run_client_shortcut(binding.clone(), window, cx);
        self.use_key(key, before, KeyUse::Ignore, KeyDown::Ran(row), cx);
    }

    fn leave_a_mode_entered_once(&mut self, mode: Option<&str>) {
        self.key_modes
            .modes
            .retain(|active| !active.once || Some(active.name.as_str()) != mode);
    }

    fn type_again(
        &mut self,
        keys: Vec<KeyDownEvent>,
        after: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let then = (!after.prefer_character_input).then(|| after.keystroke.clone());
        if then.is_some() {
            cx.stop_propagation();
        }
        let app = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let replaying = |replaying: bool, cx: &mut gpui::App| {
                let _ = app.update(cx, |app, _| app.key_modes.replaying = replaying);
            };
            replaying(true, cx);
            for key in keys {
                window.dispatch_keystroke(key.keystroke, cx);
            }
            replaying(false, cx);
            if let Some(keystroke) = then {
                window.dispatch_keystroke(keystroke, cx);
            }
        });
    }

    pub(super) fn handle_client_key_up(&mut self, event: &KeyUpEvent, cx: &gpui::App) {
        let known = self.key_modes.down.remove(&key_id(&event.keystroke));
        if known.is_none() && repeats_arrive_as_presses(cx) {
            self.key_modes.down.clear();
        }
    }

    fn drop_a_sequence_typed_elsewhere(&mut self, window: &Window, cx: &gpui::App) {
        let moved = self
            .key_modes
            .sequence
            .as_ref()
            .is_some_and(|sequence| sequence.focus != window.focused(cx));
        if moved {
            self.key_modes.end_sequence(true);
        }
    }

    pub(crate) fn settle_key_modes(&mut self, cx: &mut Context<Self>) {
        let shown = self.key_modes.shown();
        if self.key_modes.host.as_deref() != self.remote_hosts.shown_host() {
            self.key_modes.host = self.remote_hosts.shown_host().map(str::to_owned);
            self.key_modes.modes.clear();
        }
        let mut modes = std::mem::take(&mut self.key_modes.modes);
        modes.retain(|mode| self.key_table().mode(&mode.name).is_some());
        self.key_modes.modes = modes;
        let given_back = self.key_modes.sequence.as_ref().is_some_and(
            |sequence| matches!(&sequence.typed_in, TypedIn::Terminal(held) if !held.is_held()),
        );
        if given_back {
            self.key_modes.end_sequence(true);
        }
        if let Some(handle) = self.lua_config.window {
            self.sync_key_modes(shown, handle.window_id(), cx);
        }
    }

    fn sync_key_modes(
        &self,
        shown_before: Option<String>,
        window: WindowId,
        cx: &mut Context<Self>,
    ) {
        let ignores = self
            .key_modes
            .modes
            .iter()
            .filter_map(|mode| self.key_table().mode(&mode.name))
            .any(|mode| mode.exclusive);
        ignore_text(window, ignores, cx);
        if self.key_modes.shown() != shown_before {
            cx.notify();
        }
    }

    pub(super) fn run_mode_action(
        &mut self,
        action: &str,
        args: Option<&Map<String, Value>>,
        cx: &mut Context<Self>,
    ) {
        let shown = self.key_modes.shown();
        match action {
            ENTER_MODE => {
                let args = |name: &str| args.and_then(|args| args.get(name));
                let name = args("name").and_then(Value::as_str).unwrap_or_default();
                if self.key_table().mode(name).is_none() {
                    self.show_toast(format!("There is no key mode named \"{name}\""), cx);
                    return;
                }
                self.key_modes.modes.retain(|mode| mode.name != name);
                self.key_modes.modes.push(ActiveMode {
                    name: name.to_owned(),
                    once: args("once") == Some(&Value::Bool(true)),
                });
            }
            EXIT_MODE => {
                self.key_modes.modes.pop();
            }
            EXIT_ALL_MODES => self.key_modes.modes.clear(),
            _ => {}
        }
        if let Some(handle) = self.lua_config.window {
            self.sync_key_modes(shown, handle.window_id(), cx);
        }
    }

    pub(crate) fn key_modes_left_by_the_window(&mut self, cx: &mut Context<Self>) {
        let shown = self.key_modes.shown();
        self.key_modes.window_left();
        if self.key_modes.shown() != shown {
            cx.notify();
        }
    }

    pub(crate) fn render_key_mode_badge(&self, ui: ColorPalette) -> Option<AnyElement> {
        let shown = SharedString::from(self.key_modes.shown()?);
        let in_a_mode = !self.key_modes.modes.is_empty();
        let framed = circular();
        let badge = div()
            .id("key-mode-badge")
            .debug_selector(|| "key-mode-badge".into())
            .role(gpui::Role::Status)
            .aria_label(if in_a_mode {
                SharedString::from(format!("Key mode {shown}"))
            } else {
                shown.clone()
            })
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(BADGE_HEIGHT))
            .px(px(12.))
            .text_size(px(12.))
            .text_color(ui.text_color);
        let badge = if framed {
            badge
                .rounded(frame_corner(px(BADGE_HEIGHT / 2.)))
                .bg(select_menu_surface(ui))
                .border_1()
                .border_color(surface_edge(ui))
                .shadow(floating_shadow())
        } else {
            badge.child(squircle_fill(px(BADGE_HEIGHT / 2.), ui.surface_hover_color))
        };
        let badge = badge
            .when(in_a_mode, |badge| {
                badge.child(div().text_color(ui.text_muted_color).child("Mode"))
            })
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(shown));
        let row = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(18.))
            .flex()
            .justify_center()
            .child(badge);
        Some(deferred(row).priority(2).into_any_element())
    }
}
