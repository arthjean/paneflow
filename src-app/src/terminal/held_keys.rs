use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{Context, KeyDownEvent, Keystroke};
use paneflow_terminal_ghostty as ghostty;

use super::TerminalView;
use super::ghostty_session::KeyReader;
use super::input::{direct_key, ghostty_release_id, ghostty_text_key_input};
use super::pty_session::BackendInputResult;
use crate::app::wake::AppWake;

pub(crate) struct HeldSequence {
    held: Cell<bool>,
    wake: AppWake,
}

impl HeldSequence {
    pub(crate) fn new(wake: AppWake) -> Rc<Self> {
        Rc::new(Self {
            held: Cell::new(true),
            wake,
        })
    }

    pub(crate) fn is_held(&self) -> bool {
        self.held.get()
    }

    fn given_back(&self) {
        self.held.set(false);
        self.wake.notify();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeldBefore {
    Keep,
    GiveBack,
    Forget,
}

pub(crate) enum KeyUse {
    Type,
    Ignore,
    Hold(Rc<HeldSequence>),
    Run {
        binding: String,
        may_be_refused: bool,
    },
}

pub(crate) struct KeyOrder {
    pub(crate) before: HeldBefore,
    pub(crate) key: KeyUse,
}

thread_local! {
    static ORDER: RefCell<Option<KeyOrder>> = const { RefCell::new(None) };
}

pub(crate) fn order_next_key(order: Option<KeyOrder>) {
    ORDER.with(|slot| *slot.borrow_mut() = order);
}

pub(super) fn take_order() -> KeyOrder {
    ORDER
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or(KeyOrder {
            before: HeldBefore::GiveBack,
            key: KeyUse::Type,
        })
}

pub(crate) fn key_id(keystroke: &Keystroke) -> String {
    ghostty_release_id(keystroke)
}

enum HeldEvent {
    Down(KeyDownEvent),
    Up(String),
}

#[derive(Default)]
pub(super) struct HeldKeys {
    events: Vec<HeldEvent>,
    sequence: Option<Rc<HeldSequence>>,
}

impl HeldKeys {
    fn forget(&mut self) {
        *self = Self::default();
    }

    pub(super) fn takes_the_release_of(&mut self, id: &str) -> bool {
        let is_down = self
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                HeldEvent::Down(down) => (key_id(&down.keystroke) == id).then_some(true),
                HeldEvent::Up(up) => (up == id).then_some(false),
            })
            .unwrap_or_default();
        if is_down {
            self.events.push(HeldEvent::Up(id.to_owned()));
        }
        is_down
    }
}

fn action_of(event: &KeyDownEvent) -> ghostty::KeyAction {
    if event.is_held {
        ghostty::KeyAction::Repeat
    } else {
        ghostty::KeyAction::Press
    }
}

fn a_key_without_a_name(action: ghostty::KeyAction) -> ghostty::KeyInput {
    ghostty::KeyInput {
        key: ghostty::Key::Unidentified,
        action,
        modifiers: ghostty::Modifiers::empty(),
        consumed_modifiers: ghostty::Modifiers::empty(),
        text: String::new(),
        unshifted_codepoint: None,
        composing: true,
    }
}

impl TerminalView {
    pub(super) fn used_up_by_a_shortcut(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let order = take_order();
        match order.before {
            HeldBefore::Keep => {}
            HeldBefore::GiveBack => self.give_back_held_keys(),
            HeldBefore::Forget => self.held_keys.forget(),
        }
        match order.key {
            KeyUse::Type => return false,
            KeyUse::Ignore => {}
            KeyUse::Hold(sequence) => {
                self.held_keys.sequence = Some(sequence);
                self.held_keys.events.push(HeldEvent::Down(event.clone()));
            }
            KeyUse::Run {
                binding,
                may_be_refused,
            } => self.run_key_binding(event, binding, may_be_refused),
        }
        cx.stop_propagation();
        true
    }

    #[cfg(test)]
    pub(crate) fn commit_the_key_for_test(&mut self, text: &str) {
        if self.ghostty_pending_text_key.is_some() {
            self.commit_text(text);
        }
    }

    fn run_key_binding(&mut self, event: &KeyDownEvent, binding: String, may_be_refused: bool) {
        if !self.terminal.host_link.accepts_input() {
            return;
        }
        let reader = KeyReader::Binding {
            key: binding,
            may_be_refused,
        };
        let input = self
            .input_typed_by(event)
            .filter(|input| paneflow_host::client_key::to_wire(input).is_ok())
            .unwrap_or_else(|| a_key_without_a_name(action_of(event)));
        let release = release_of(&input);
        let written = self.write_key_for(input, self.bottom_return_when_written(), reader);
        if may_be_refused && written == BackendInputResult::Accepted {
            self.ghostty_pressed_keys
                .insert(key_id(&event.keystroke), release);
        }
    }

    fn input_typed_by(&self, event: &KeyDownEvent) -> Option<ghostty::KeyInput> {
        let action = action_of(event);
        let keystroke = &event.keystroke;
        direct_key(
            keystroke,
            self.option_as_meta,
            event.prefer_character_input,
            action,
        )
        .or_else(|| {
            let text = keystroke.clone().with_simulated_ime().key_char?;
            Some(ghostty_text_key_input(
                keystroke,
                action,
                event.prefer_character_input,
                &text,
            ))
        })
    }

    pub(super) fn give_back_held_keys(&mut self) {
        let held = std::mem::take(&mut self.held_keys);
        for event in held.events {
            match event {
                HeldEvent::Down(down) => {
                    let Some(input) = self.input_typed_by(&down) else {
                        continue;
                    };
                    let release = release_of(&input);
                    let bottom_return = self.bottom_return_when_written();
                    if self.write_key_for(input, bottom_return, KeyReader::Program)
                        == BackendInputResult::Accepted
                    {
                        self.ghostty_pressed_keys
                            .insert(key_id(&down.keystroke), release);
                    }
                }
                HeldEvent::Up(id) => {
                    if let Some(release) = self.ghostty_pressed_keys.remove(&id) {
                        self.write_client_key(
                            release,
                            super::ghostty_session::BottomReturn::NotNeeded,
                        );
                    }
                }
            }
        }
        if let Some(sequence) = held.sequence {
            sequence.given_back();
        }
    }
}

fn release_of(input: &ghostty::KeyInput) -> ghostty::KeyInput {
    ghostty::KeyInput {
        action: ghostty::KeyAction::Release,
        text: String::new(),
        composing: false,
        ..input.clone()
    }
}
