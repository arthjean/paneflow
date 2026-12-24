mod apply;
mod chord_query;
mod defaults;
mod digit_key;
mod display;
#[cfg(test)]
pub mod keyboards;
mod registry;
mod table;

#[cfg(test)]
pub use apply::parse_keystroke;
pub use apply::{host_os, keyboard_layout_changed, keystrokes_conflict, register_editing_keys};
pub use chord_query::{ChordFit, ChordPattern};
pub use digit_key::{digit_shortcut_lost_to_text, types_a_character};
#[cfg(test)]
pub use display::as_written;
pub use display::{
    ShortcutEntry, ShortcutOwner, default_keys, effective_shortcuts, format_keys, format_keystroke,
    is_bare_modifier,
};
pub use registry::ShortcutGroup;
pub use table::{FoundKeys, PressedKey, ShortcutTable, TypedShortcut, label_in};

pub const APP_KEY_CONTEXT: &str = "Paneflow";

pub fn action_for_name(name: &str) -> Option<Box<dyn gpui::Action>> {
    registry::action_from_name(name)
}

thread_local! {
    static SCRIPTED_DISPATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static REPEATED_DISPATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn a_user_acts() -> bool {
    !SCRIPTED_DISPATCH.with(std::cell::Cell::get)
}

pub fn a_held_key_repeats() -> bool {
    REPEATED_DISPATCH.with(std::cell::Cell::get)
}

pub fn dispatch_repeated(
    window: &mut gpui::Window,
    action: Box<dyn gpui::Action>,
    cx: &mut gpui::App,
) {
    cx.defer(|_| REPEATED_DISPATCH.with(|repeated| repeated.set(true)));
    window.dispatch_action(action, cx);
    cx.defer(|_| REPEATED_DISPATCH.with(|repeated| repeated.set(false)));
}

pub fn dispatch_from_script(
    window: &mut gpui::Window,
    action: Box<dyn gpui::Action>,
    cx: &mut gpui::App,
) {
    cx.defer(|_| SCRIPTED_DISPATCH.with(|scripted| scripted.set(true)));
    window.dispatch_action(action, cx);
    cx.defer(|_| SCRIPTED_DISPATCH.with(|scripted| scripted.set(false)));
}

pub fn builtin_actions() -> Vec<paneflow_api::methods::config::BuiltinAction> {
    registry::builtin_actions()
        .map(
            |(name, description, group)| paneflow_api::methods::config::BuiltinAction {
                name: name.to_string(),
                description: description.to_string(),
                group: group.to_string(),
            },
        )
        .collect()
}

pub fn is_builtin_action(name: &str) -> bool {
    registry::action_from_name(name).is_some()
}
