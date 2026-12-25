use std::time::{Duration, Instant};

use paneflow_libghostty_sys as sys;

use crate::cell_offset::CellOffset;
use crate::engine::DisplayTerminal;
use crate::grid::GridLine;
use crate::handles::{OwnedHandle, check};
use crate::navigation::MAX_SELECTION_BYTES;
use crate::selection_gesture::GestureHandle;
use crate::snapshot_ffi::ghostty_point;
use crate::web_links::web_links;
use crate::{
    DragOptions, GestureBehavior, GestureGeometry, GhosttyError, Modifiers, MouseAction,
    MouseButton, Point, PressOptions, Result,
};

const MAX_CLIENTS: usize = 16;
const REPEATED_CLICK: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug)]
pub struct ClientPointer<'a> {
    pub client: &'a str,
    pub action: MouseAction,
    pub button: Option<MouseButton>,
    pub left_held: bool,
    pub modifiers: Modifiers,
    pub x: f32,
    pub y: f32,
    pub cell_width: u16,
    pub cell_height: u16,
    pub click_count: Option<u32>,
    pub at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PointerOutcome {
    LeftToTheProgram,
    Taken,
    Selected(SelectedText),
    Clicked(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedText {
    pub text: Option<String>,
    pub bytes: usize,
}

struct TrackedCell(OwnedHandle<sys::GhosttyTrackedGridRef>);

impl TrackedCell {
    fn now(&self) -> Result<Option<sys::GhosttyGridRef>> {
        let mut reference: sys::GhosttyGridRef = unsafe { std::mem::zeroed() };
        let result =
            unsafe { sys::ghostty_tracked_grid_ref_snapshot(self.0.raw(), &mut reference) };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("tracked_grid_ref_snapshot", result)?;
        Ok(Some(reference))
    }
}

struct HeldSelection {
    start: TrackedCell,
    end: TrackedCell,
    rectangle: bool,
    alternate_screen: bool,
}

struct Gesture {
    handle: GestureHandle,
    behavior: GestureBehavior,
    selection: Option<HeldSelection>,
    pressed: (usize, usize),
    last: (usize, usize),
    rectangle: Option<bool>,
    link: Option<String>,
}

#[derive(Clone, Copy)]
struct Press {
    at: Instant,
    x: f32,
    y: f32,
    count: u32,
}

struct Hand {
    client: String,
    press: Option<Press>,
    gesture: Option<Gesture>,
}

#[derive(Default)]
pub(crate) struct ClientHands {
    hands: Vec<Hand>,
}

impl ClientHands {
    fn take(&mut self, client: &str) -> Hand {
        match self.hands.iter().position(|hand| hand.client == client) {
            Some(index) => self.hands.remove(index),
            None => Hand {
                client: client.to_owned(),
                press: None,
                gesture: None,
            },
        }
    }

    fn give_back(&mut self, hand: Hand) {
        if hand.press.is_none() && hand.gesture.is_none() {
            return;
        }
        if self.hands.len() >= MAX_CLIENTS {
            self.hands.remove(0);
        }
        self.hands.push(hand);
    }
}

struct Pointed {
    row: usize,
    column: usize,
    position: (f64, f64),
    geometry: GestureGeometry,
}

impl Pointed {
    fn cell(&self) -> (usize, usize) {
        (self.row, self.column)
    }

    fn point(&self) -> Point {
        Point::new(i32::try_from(self.row).unwrap_or(i32::MAX), self.column)
    }
}

impl Hand {
    fn click_count(&self, pointer: &ClientPointer<'_>) -> u32 {
        let near = |before: f32, now: f32| (before - now).abs() <= f32::from(pointer.cell_width);
        let repeated = self.press.filter(|press| {
            pointer.at.saturating_duration_since(press.at) <= REPEATED_CLICK
                && near(press.x, pointer.x)
                && near(press.y, pointer.y)
        });
        pointer
            .click_count
            .unwrap_or_else(|| repeated.map_or(1, |press| press.count + 1))
            .clamp(1, 3)
    }
}

impl DisplayTerminal {
    pub fn client_pointer(&mut self, pointer: &ClientPointer<'_>) -> Result<PointerOutcome> {
        let mut hand = self.client_hands.take(pointer.client);
        let outcome = self.moved_by(&mut hand, pointer);
        self.client_hands.give_back(hand);
        outcome
    }

    fn moved_by(
        &mut self,
        hand: &mut Hand,
        pointer: &ClientPointer<'_>,
    ) -> Result<PointerOutcome> {
        let left = pointer.button == Some(MouseButton::Left);
        match pointer.action {
            MouseAction::Press if left => {
                hand.gesture = None;
                if self.program_reads_the_mouse()? && !pointer.modifiers.contains(Modifiers::SHIFT)
                {
                    hand.press = None;
                    return Ok(PointerOutcome::LeftToTheProgram);
                }
                let Some(pointed) = self.pointed_by(pointer)? else {
                    return Ok(PointerOutcome::LeftToTheProgram);
                };
                let count = hand.click_count(pointer);
                hand.press = Some(Press {
                    at: pointer.at,
                    x: pointer.x,
                    y: pointer.y,
                    count,
                });
                hand.gesture = Some(self.start_gesture(&pointed, count)?);
                Ok(PointerOutcome::Taken)
            }
            MouseAction::Motion => {
                let Some(mut gesture) = hand.gesture.take_if(|_| pointer.left_held || left) else {
                    hand.gesture = None;
                    return Ok(PointerOutcome::LeftToTheProgram);
                };
                if let Some(pointed) = self.pointed_by(pointer)? {
                    let rectangle = pointer.modifiers.contains(Modifiers::ALT);
                    self.drag_gesture(&mut gesture, &pointed, rectangle)?;
                }
                hand.gesture = Some(gesture);
                Ok(PointerOutcome::Taken)
            }
            MouseAction::Release if left => {
                let Some(mut gesture) = hand.gesture.take() else {
                    return Ok(PointerOutcome::LeftToTheProgram);
                };
                if let Some(pointed) = self.pointed_by(pointer)?
                    && pointed.cell() != gesture.last
                {
                    let rectangle = gesture
                        .rectangle
                        .unwrap_or(pointer.modifiers.contains(Modifiers::ALT));
                    self.drag_gesture(&mut gesture, &pointed, rectangle)?;
                }
                if gesture.last != gesture.pressed {
                    hand.press = None;
                }
                self.finish_gesture(gesture)
            }
            _ => Ok(PointerOutcome::LeftToTheProgram),
        }
    }

    fn program_reads_the_mouse(&self) -> Result<bool> {
        let modes = self.modes()?;
        Ok(modes.mouse_report_click || modes.mouse_drag || modes.mouse_motion)
    }

    fn pointed_by(&self, pointer: &ClientPointer<'_>) -> Result<Option<Pointed>> {
        let grid = self.grid_geometry()?;
        let rows = grid
            .total_rows
            .saturating_sub(usize::try_from(grid.scrollback).unwrap_or(0));
        let (width, height) = (f32::from(pointer.cell_width), f32::from(pointer.cell_height));
        let Some(geometry) = GestureGeometry::laid_out(grid.cols, width, height * rows as f32)
        else {
            return Ok(None);
        };
        let column = CellOffset::along(pointer.x, width, grid.cols);
        Ok(Some(Pointed {
            row: CellOffset::along(pointer.y, height, rows).index,
            column: column.index,
            position: GestureGeometry::position(column, pointer.y),
            geometry,
        }))
    }

    fn start_gesture(&self, pointed: &Pointed, count: u32) -> Result<Gesture> {
        let behavior = match count {
            1 => GestureBehavior::Cell,
            2 => GestureBehavior::Word,
            _ => GestureBehavior::Line,
        };
        let handle = GestureHandle::new(self.terminal.raw())?;
        let point = pointed.point();
        let selected =
            self.pressed_with(&handle, point, &PressOptions::of(behavior, pointed.position))?;
        let link = match behavior {
            GestureBehavior::Cell => self.link_at(point)?,
            _ => None,
        };
        Ok(Gesture {
            handle,
            behavior,
            selection: self.hold(selected)?,
            pressed: pointed.cell(),
            last: pointed.cell(),
            rectangle: None,
            link,
        })
    }

    fn drag_gesture(
        &self,
        gesture: &mut Gesture,
        pointed: &Pointed,
        rectangle: bool,
    ) -> Result<()> {
        let selected = self.dragged_with(
            &gesture.handle,
            pointed.point(),
            pointed.geometry,
            &DragOptions::of(pointed.position, rectangle),
        )?;
        gesture.selection = self.hold(selected)?;
        gesture.last = pointed.cell();
        gesture.rectangle = Some(rectangle);
        Ok(())
    }

    fn finish_gesture(&self, gesture: Gesture) -> Result<PointerOutcome> {
        if let Some(selected) = self.held_text(&gesture)? {
            return Ok(PointerOutcome::Selected(selected));
        }
        Ok(match gesture.link {
            Some(link) if gesture.last == gesture.pressed => PointerOutcome::Clicked(link),
            _ => PointerOutcome::Taken,
        })
    }

    fn held_text(&self, gesture: &Gesture) -> Result<Option<SelectedText>> {
        let Some(held) = &gesture.selection else {
            return Ok(None);
        };
        if held.alternate_screen != self.shows_alternate_screen()? {
            return Ok(None);
        }
        let (Some(start), Some(end)) = (held.start.now()?, held.end.now()?) else {
            return Ok(None);
        };
        let selection = sys::GhosttySelection {
            start,
            end,
            rectangle: held.rectangle,
        };
        if !gesture
            .behavior
            .copies(&self.selection_range_of(&selection)?)
        {
            return Ok(None);
        }
        let output = self.text_of(&selection)?;
        let text = (output.total <= MAX_SELECTION_BYTES)
            .then(|| String::from_utf8(output.bytes))
            .transpose()
            .map_err(|_| GhosttyError::InvalidUtf8("selection text"))?;
        Ok((output.total > 0).then_some(SelectedText {
            text,
            bytes: output.total,
        }))
    }

    fn hold(&self, selection: Option<sys::GhosttySelection>) -> Result<Option<HeldSelection>> {
        selection
            .map(|selection| {
                let range = self.selection_range_of(&selection)?;
                Ok(HeldSelection {
                    start: self.track(range.start)?,
                    end: self.track(range.end)?,
                    rectangle: range.rectangle,
                    alternate_screen: self.shows_alternate_screen()?,
                })
            })
            .transpose()
    }

    fn track(&self, point: Point) -> Result<TrackedCell> {
        let mut raw: sys::GhosttyTrackedGridRef = std::ptr::null_mut();
        let point = ghostty_point(
            sys::GhosttyPointTag_GHOSTTY_POINT_TAG_SCREEN,
            self.screen_row(point)?,
            point.column,
        )?;
        let result = unsafe {
            sys::ghostty_terminal_grid_ref_track(self.terminal.raw(), point, &mut raw)
        };
        check("terminal_grid_ref_track", result)?;
        if raw.is_null() {
            return Err(GhosttyError::AbiMismatch(
                "terminal_grid_ref_track returned a null handle".into(),
            ));
        }
        Ok(TrackedCell(unsafe {
            OwnedHandle::from_raw(raw, sys::ghostty_tracked_grid_ref_free)
        }))
    }

    fn link_at(&self, point: Point) -> Result<Option<String>> {
        if let Some(link) = self.hyperlink_at(point)? {
            return Ok(Some(link.uri));
        }
        let mut line = GridLine::default();
        self.fill_grid_line(
            self.screen_row(point)?,
            &self.grid_geometry()?,
            &mut line,
            &mut Vec::new(),
        )?;
        Ok(web_links(line.text.trim_end())
            .find(|link| {
                let column = |character: usize| line.char_to_column.get(character).copied();
                column(link.first_char).is_some_and(|first| first <= point.column)
                    && column(link.last_char).is_some_and(|last| point.column <= last)
            })
            .map(|link| link.uri.to_owned()))
    }
}

#[cfg(test)]
#[path = "client_pointer_tests.rs"]
mod tests;
