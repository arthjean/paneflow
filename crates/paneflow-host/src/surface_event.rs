use paneflow_api::methods::surface::{
    FocusAction, MouseAction, MouseButton, SurfaceEvent, WheelUnit,
};
use paneflow_ipc_client::send_text::{bracketed_paste_frame, normalize_paste_text};
use paneflow_terminal_ghostty as ghostty;

use crate::host::CellSize;

#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub(crate) bytes: Vec<u8>,
    pub(crate) outcome: Option<ghostty::PointerOutcome>,
}

#[derive(Debug, Default)]
pub(crate) struct Hand {
    pub(crate) client: Option<String>,
    left_held: bool,
    click_count: Option<u32>,
}

impl Hand {
    fn selects(
        &self,
        input: &ghostty::MouseInput,
        terminal: &mut ghostty::DisplayTerminal,
        cell: CellSize,
    ) -> ghostty::Result<Option<ghostty::PointerOutcome>> {
        let Some(client) = self.client.as_deref() else {
            return Ok(None);
        };
        let outcome = terminal.client_pointer(&ghostty::ClientPointer {
            client,
            action: input.action,
            button: input.button,
            left_held: self.left_held,
            modifiers: input.modifiers,
            x: input.x,
            y: input.y,
            cell_width: cell.width,
            cell_height: cell.height,
            click_count: self.click_count,
            at: std::time::Instant::now(),
        })?;
        Ok((outcome != ghostty::PointerOutcome::LeftToTheProgram).then_some(outcome))
    }
}

pub(crate) enum Event {
    Paste {
        text: String,
        require_bracketed: bool,
    },
    Focus(ghostty::FocusEvent),
    Pointer {
        input: ghostty::MouseInput,
        wheel: Option<(f32, f32, WheelUnit)>,
        grid: Option<(u16, u16, CellSize)>,
        hand: Hand,
    },
}

fn engine_button(button: MouseButton) -> Option<ghostty::MouseButton> {
    Some(match button {
        MouseButton::Left => ghostty::MouseButton::Left,
        MouseButton::Middle => ghostty::MouseButton::Middle,
        MouseButton::Right => ghostty::MouseButton::Right,
        MouseButton::Four => ghostty::MouseButton::Four,
        MouseButton::Five => ghostty::MouseButton::Five,
        MouseButton::Six => ghostty::MouseButton::Six,
        MouseButton::Seven => ghostty::MouseButton::Seven,
        MouseButton::Eight => ghostty::MouseButton::Eight,
        MouseButton::Nine => ghostty::MouseButton::Nine,
        MouseButton::Ten => ghostty::MouseButton::Ten,
        MouseButton::Eleven => ghostty::MouseButton::Eleven,
        MouseButton::None => return None,
    })
}

fn pointer(x: f32, y: f32, mods: &str) -> Result<ghostty::MouseInput, &'static str> {
    if !(0.0..u32::MAX as f32).contains(&x) || !(0.0..u32::MAX as f32).contains(&y) {
        return Err("invalid pointer coordinates");
    }
    let mut modifiers = ghostty::Modifiers::empty();
    if !mods.is_empty() {
        for name in mods.split('+') {
            modifiers = modifiers
                | match name {
                    "shift" => ghostty::Modifiers::SHIFT,
                    "ctrl" => ghostty::Modifiers::CONTROL,
                    "alt" => ghostty::Modifiers::ALT,
                    "super" => ghostty::Modifiers::SUPER,
                    "caps_lock" | "num_lock" | "shift_side" | "ctrl_side" | "alt_side"
                    | "super_side" => continue,
                    _ => return Err("invalid pointer modifier"),
                };
        }
    }
    Ok(ghostty::MouseInput {
        x,
        y,
        modifiers,
        action: ghostty::MouseAction::Press,
        button: None,
        any_button_pressed: false,
        screen_width: 0,
        screen_height: 0,
        padding_top: 0,
        padding_bottom: 0,
        padding_left: 0,
        padding_right: 0,
    })
}

impl TryFrom<SurfaceEvent> for Event {
    type Error = &'static str;

    fn try_from(event: SurfaceEvent) -> Result<Self, Self::Error> {
        Ok(match event {
            SurfaceEvent::Paste {
                text,
                require_bracketed,
            } => Self::Paste {
                text,
                require_bracketed,
            },
            SurfaceEvent::Focus { action } => Self::Focus(match action {
                FocusAction::In => ghostty::FocusEvent::Gained,
                FocusAction::Out => ghostty::FocusEvent::Lost,
            }),
            SurfaceEvent::Mouse {
                action,
                button,
                x_px,
                y_px,
                mods,
                buttons,
                click_count,
            } => {
                let mut input = pointer(x_px, y_px, &mods)?;
                input.action = match action {
                    MouseAction::Press => ghostty::MouseAction::Press,
                    MouseAction::Release => ghostty::MouseAction::Release,
                    MouseAction::Motion => ghostty::MouseAction::Motion,
                };
                let held = match buttons {
                    Some(buttons) => buttons
                        .into_iter()
                        .map(engine_button)
                        .collect::<Option<Vec<_>>>()
                        .ok_or("none is not a held button")?,
                    None if action == MouseAction::Release => Vec::new(),
                    None => engine_button(button).into_iter().collect(),
                };
                input.button = engine_button(button).or_else(|| {
                    let dragging = action == MouseAction::Motion;
                    held.first().copied().filter(|_| dragging)
                });
                input.any_button_pressed = !held.is_empty();
                Self::Pointer {
                    input,
                    wheel: None,
                    grid: None,
                    hand: Hand {
                        client: None,
                        left_held: held.contains(&ghostty::MouseButton::Left),
                        click_count,
                    },
                }
            }
            SurfaceEvent::Wheel {
                delta_x,
                delta_y,
                delta_z,
                unit,
                x_px,
                y_px,
                mods,
            } => {
                if [delta_x, delta_y, delta_z]
                    .iter()
                    .any(|delta| !delta.is_finite())
                {
                    return Err("invalid wheel delta");
                }
                Self::Pointer {
                    input: pointer(x_px, y_px, &mods)?,
                    wheel: Some((delta_x, delta_y, unit)),
                    grid: None,
                    hand: Hand::default(),
                }
            }
        })
    }
}

impl Event {
    pub(crate) fn apply(
        self,
        terminal: &mut ghostty::DisplayTerminal,
        cols: u16,
        rows: u16,
        cell: CellSize,
    ) -> ghostty::Result<Applied> {
        if let Self::Pointer {
            input,
            wheel: None,
            grid,
            hand,
        } = &self
        {
            let shown = grid.map_or(cell, |(_, _, cell)| cell);
            if let Some(outcome) = hand.selects(input, terminal, shown)? {
                return Ok(Applied {
                    bytes: Vec::new(),
                    outcome: Some(outcome),
                });
            }
        }
        Ok(Applied {
            bytes: self.encode(terminal, cols, rows, cell)?,
            outcome: None,
        })
    }

    fn encode(
        self,
        terminal: &mut ghostty::DisplayTerminal,
        cols: u16,
        rows: u16,
        cell: CellSize,
    ) -> ghostty::Result<Vec<u8>> {
        match self {
            Self::Paste {
                text,
                require_bracketed,
            } => Ok(if terminal.modes()?.bracketed_paste {
                bracketed_paste_frame(&text)
            } else if require_bracketed {
                return Ok(Vec::new());
            } else {
                normalize_paste_text(&text).replace('\n', "\r")
            }
            .into_bytes()),
            Self::Focus(event) => terminal.encode_focus(event),
            Self::Pointer {
                mut input,
                wheel,
                grid,
                ..
            } => {
                let (cols, rows, cell) = grid.unwrap_or((cols, rows, cell));
                let mut encode = |input| {
                    terminal.encode_mouse_with_cell_size(
                        input,
                        cell.width.into(),
                        cell.height.into(),
                    )
                };
                input.screen_width = u32::from(cols) * u32::from(cell.width);
                input.screen_height = u32::from(rows) * u32::from(cell.height);
                let Some((dx, dy, unit)) = wheel else {
                    return encode(input);
                };
                let mut bytes = Vec::new();
                for (delta, size, page, positive, negative) in [
                    (
                        dy,
                        cell.height,
                        rows,
                        ghostty::MouseButton::Four,
                        ghostty::MouseButton::Five,
                    ),
                    (
                        dx,
                        cell.width,
                        cols,
                        ghostty::MouseButton::Six,
                        ghostty::MouseButton::Seven,
                    ),
                ] {
                    if delta == 0.0 {
                        continue;
                    }
                    let lines = match unit {
                        WheelUnit::Lines => delta,
                        WheelUnit::Pixels => delta / f32::from(size),
                        WheelUnit::Pages => delta * f32::from(page),
                    };
                    input.button = Some(if delta > 0.0 { positive } else { negative });
                    let report = encode(input)?;
                    bytes.extend(
                        report.repeat(
                            lines
                                .abs()
                                .round()
                                .clamp(1.0, paneflow_api::methods::surface::MAX_WHEEL_LINES as f32)
                                as usize,
                        ),
                    );
                }
                Ok(bytes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn send(terminal: &mut ghostty::DisplayTerminal, kind: &str, payload: Value) -> Vec<u8> {
        let event: SurfaceEvent =
            serde_json::from_value(json!({"type":kind,"payload":payload})).unwrap();
        Event::try_from(event)
            .unwrap()
            .encode(
                terminal,
                80,
                24,
                CellSize {
                    width: 11,
                    height: 21,
                },
            )
            .unwrap()
    }

    #[test]
    fn a_paste_loses_only_its_escapes_and_c1_controls() {
        let mut term = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 11, 21).unwrap(),
            1_000,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        let controls: String = ('\0'..='\u{9f}').filter(|c| c.is_control()).collect();
        let text = json!({"text": format!("a{controls}\r\n\u{e9}")});
        let before_the_escape = "\x0e\x0f\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a";
        let after_it = "\x1c\x1d\x1e\x1f\x7f";
        let sent = |end: &str| {
            format!(
                "a\0\x01\x02\x03\x04\x05\x06\x07\x08\t{end}\x0b\x0c{end}{before_the_escape}{after_it}{end}\u{e9}"
            )
        };
        let pasted = |term: &mut ghostty::DisplayTerminal, payload: &Value| {
            String::from_utf8(send(term, "paste", payload.clone())).unwrap()
        };
        assert_eq!(pasted(&mut term, &text), sent("\r"));
        assert_eq!(pasted(&mut term, &json!({"text": ""})), "");
        term.feed(b"\x1b[?2004h").unwrap();
        let framed = format!("\x1b[200~{}\x1b[201~", sent("\n"));
        assert_eq!(pasted(&mut term, &text), framed);
        assert_eq!(
            pasted(&mut term, &json!({"text": ""})),
            "\x1b[200~\x1b[201~"
        );
    }

    #[test]
    fn surface_event_uses_the_owner_geometry_and_live_modes() {
        let mut term = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 11, 21).unwrap(),
            1_000,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        let click = json!({"action":"press","button":"left","x_px":20,"y_px":37,"mods":""});
        let wheel =
            json!({"delta_x":0,"delta_y":-42,"unit":"pixels","x_px":20,"y_px":37,"mods":""});
        let paste = json!({"text":"first\r\nsecond\n"});
        let guarded = json!({"text":"first\nsecond","require_bracketed":true});
        term.feed(b"\x1b[?2004h").unwrap();
        assert_eq!(
            send(&mut term, "paste", guarded.clone()),
            b"\x1b[200~first\nsecond\x1b[201~"
        );
        term.feed(b"\x1b[?2004l").unwrap();
        assert!(send(&mut term, "paste", guarded).is_empty());
        let focus = json!({"action":"in"});
        assert!(send(&mut term, "mouse", click.clone()).is_empty());
        assert!(send(&mut term, "focus", focus.clone()).is_empty());
        assert_eq!(send(&mut term, "paste", paste.clone()), b"first\rsecond\r");
        term.feed(b"\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h")
            .unwrap();
        assert_eq!(
            send(&mut term, "paste", paste),
            b"\x1b[200~first\nsecond\n\x1b[201~"
        );
        assert_eq!(send(&mut term, "focus", focus), b"\x1b[I");
        assert_eq!(send(&mut term, "focus", json!({"action":"out"})), b"\x1b[O");
        assert_eq!(send(&mut term, "mouse", click.clone()), b"\x1b[<0;2;2M");
        assert_eq!(
            send(&mut term, "wheel", wheel.clone()),
            b"\x1b[<65;2;2M\x1b[<65;2;2M"
        );
        let mut scroll = |lines| {
            send(
                &mut term,
                "wheel",
                json!({"delta_x":0,"delta_y":lines,"unit":"lines","x_px":20,"y_px":37,"mods":""}),
            )
        };
        assert_eq!(scroll(300), b"\x1b[<64;2;2M".repeat(256));
        assert_eq!(
            [scroll(256), scroll(44)].concat(),
            b"\x1b[<64;2;2M".repeat(300)
        );
        let page = json!({"delta_x":0,"delta_y":-1,"unit":"pages","x_px":20,"y_px":37,"mods":""});
        assert_eq!(send(&mut term, "wheel", page), b"\x1b[<65;2;2M".repeat(24));
        let back = json!({"action":"press","button":"eight","x_px":20,"y_px":37,"mods":""});
        assert_eq!(send(&mut term, "mouse", back), b"\x1b[<128;2;2M");
        term.feed(b"\x1b[?1016h").unwrap();
        assert_eq!(send(&mut term, "mouse", click), b"\x1b[<0;20;37M");
        assert_eq!(
            send(&mut term, "wheel", wheel),
            b"\x1b[<65;20;37M\x1b[<65;20;37M"
        );
    }
}
