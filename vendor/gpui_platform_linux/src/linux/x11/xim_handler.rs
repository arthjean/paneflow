use std::default::Default;

use x11rb::protocol::{Event, xproto};
use xim::{AHashMap, AttributeName, Client, ClientError, ClientHandler, InputStyle};

use crate::linux::keyboard::ImeInput;

pub(crate) enum XimCallbackEvent {
    XimXEvent(x11rb::protocol::Event),
    XimPreeditEvent(xproto::Window, String),
    XimCommitEvent(xproto::Window, String),
}

/// The composition of the input method, and what a pointer press left of it.
#[derive(Debug, Default)]
pub(crate) enum XimComposition {
    #[default]
    Idle,
    Composing(String),
    /// A press ended the composition and the field kept its text. IBus answers
    /// the reset by committing that text, which would insert it a second time
    /// and replace what the press selected. fcitx5 doesn't commit.
    KeptOnPress {
        text: String,
        pressed_at: xproto::Timestamp,
    },
}

impl XimComposition {
    pub(crate) fn is_composing(&self) -> bool {
        match self {
            Self::Composing(_) => true,
            Self::Idle | Self::KeptOnPress { .. } => false,
        }
    }

    pub(crate) fn preedit(&mut self, text: String) -> ImeInput {
        if !text.is_empty() {
            *self = Self::Composing(text.clone());
        } else if self.is_composing() {
            *self = Self::Idle;
        }
        ImeInput::from_preedit(text, None)
    }

    /// Returns nothing if the field already holds the text.
    pub(crate) fn commit(&mut self, text: String) -> Option<ImeInput> {
        match std::mem::take(self) {
            Self::KeptOnPress { text: kept, .. } if kept == text => None,
            Self::Idle | Self::Composing(_) | Self::KeptOnPress { .. } => {
                Some(ImeInput::InsertText(text))
            }
        }
    }

    /// Ends the composition in the pressed window, which keeps its text.
    pub(crate) fn keep_on_press(&mut self, pressed_at: xproto::Timestamp) {
        if let Self::Composing(text) = self {
            *self = Self::KeptOnPress {
                text: std::mem::take(text),
                pressed_at,
            };
        }
    }

    pub(crate) fn reset(&mut self) {
        if self.is_composing() {
            *self = Self::Idle;
        }
    }

    /// The input method answers in order. Once it returns a key from after the
    /// press, it has nothing left to say about the reset.
    pub(crate) fn key_returned(&mut self, key_time: xproto::Timestamp) {
        if let Self::KeptOnPress { pressed_at, .. } = self
            // IBus sends keys that an engine makes up without a time.
            && key_time != x11rb::CURRENT_TIME
            // Server time wraps around every 49 days.
            && key_time.wrapping_sub(*pressed_at).cast_signed() > 0
        {
            *self = Self::Idle;
        }
    }
}

pub(crate) struct XimHandler {
    pub(super) im_id: u16,
    pub(super) ic_id: u16,
    pub(super) connected: bool,
    pub(super) window: xproto::Window,
    pub(super) last_callback_event: Option<XimCallbackEvent>,
}

impl XimHandler {
    pub(crate) fn new() -> Self {
        Self {
            im_id: Default::default(),
            ic_id: Default::default(),
            connected: false,
            window: Default::default(),
            last_callback_event: None,
        }
    }
}

impl<C: Client<XEvent = xproto::KeyPressEvent>> ClientHandler<C> for XimHandler {
    fn handle_connect(&mut self, client: &mut C) -> Result<(), ClientError> {
        client.open("C")
    }

    fn handle_open(&mut self, client: &mut C, input_method_id: u16) -> Result<(), ClientError> {
        self.im_id = input_method_id;

        client.get_im_values(input_method_id, &[AttributeName::QueryInputStyle])
    }

    fn handle_get_im_values(
        &mut self,
        client: &mut C,
        input_method_id: u16,
        _attributes: AHashMap<AttributeName, Vec<u8>>,
    ) -> Result<(), ClientError> {
        let ic_attributes = client
            .build_ic_attributes()
            .push(AttributeName::InputStyle, InputStyle::PREEDIT_CALLBACKS)
            .push(AttributeName::ClientWindow, self.window)
            .push(AttributeName::FocusWindow, self.window)
            .build();
        client.create_ic(input_method_id, ic_attributes)
    }

    fn handle_create_ic(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
    ) -> Result<(), ClientError> {
        self.connected = true;
        self.ic_id = input_context_id;
        Ok(())
    }

    fn handle_commit(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        _input_context_id: u16,
        text: &str,
    ) -> Result<(), ClientError> {
        self.last_callback_event = Some(XimCallbackEvent::XimCommitEvent(
            self.window,
            String::from(text),
        ));
        Ok(())
    }

    fn handle_forward_event(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        _input_context_id: u16,
        _flag: xim::ForwardEventFlag,
        xev: C::XEvent,
    ) -> Result<(), ClientError> {
        match xev.response_type {
            x11rb::protocol::xproto::KEY_PRESS_EVENT => {
                self.last_callback_event = Some(XimCallbackEvent::XimXEvent(Event::KeyPress(xev)));
            }
            x11rb::protocol::xproto::KEY_RELEASE_EVENT => {
                self.last_callback_event =
                    Some(XimCallbackEvent::XimXEvent(Event::KeyRelease(xev)));
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_close(&mut self, client: &mut C, _input_method_id: u16) -> Result<(), ClientError> {
        client.disconnect()
    }

    fn handle_preedit_draw(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        _input_context_id: u16,
        _caret: i32,
        _chg_first: i32,
        _chg_len: i32,
        _status: xim::PreeditDrawStatus,
        preedit_string: &str,
        _feedbacks: Vec<xim::Feedback>,
    ) -> Result<(), ClientError> {
        // XIMReverse: 1, XIMPrimary: 8, XIMTertiary: 32: selected text
        // XIMUnderline: 2, XIMSecondary: 16: underlined text
        // XIMHighlight: 4: normal text
        // XIMVisibleToForward: 64, XIMVisibleToBackward: 128, XIMVisibleCenter: 256: text align position
        // XIMPrimary, XIMHighlight, XIMSecondary, XIMTertiary are not specified,
        // but interchangeable as above
        // Currently there's no way to support these.
        self.last_callback_event = Some(XimCallbackEvent::XimPreeditEvent(
            self.window,
            String::from(preedit_string),
        ));
        Ok(())
    }
}
