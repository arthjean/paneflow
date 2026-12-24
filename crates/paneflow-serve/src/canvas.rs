mod input;
mod rows;

use std::io::Write as _;
use std::time::Duration;

use paneflow_host::SessionAppearance;
use paneflow_host::drawn::{Screen, ScreenClosed, ScreenEvent, ScreenSize, Waited};
use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::widgets::{StatefulWidget, Widget};

use input::Decoder;
pub use input::{Input, Key, Modifiers, MouseButton, Pointer, PointerAction};
use rows::Painter;

const EVENTS_PER_FRAME: usize = 256;
const ENTER: &[u8] = concat!(
    "\x1b[?1049h\x1b[=1u\x1b[?25l\x1b[?1002h\x1b[?1006h\x1b[?1004h\x1b[?2004h",
    "\x1b[0m\x1b[2J",
)
.as_bytes();
const LEAVE: &[u8] =
    b"\x1b[?2004l\x1b[?1004l\x1b[?1006l\x1b[?1002l\x1b[?25h\x1b[=0u\x1b[0m\x1b[?1049l";

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(Input),
    Resized(ScreenSize),
    Recolored(Box<SessionAppearance>),
    Woken,
    Elapsed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Draw,
    Ignore,
    End,
}

pub struct Page<'a> {
    buffer: &'a mut Buffer,
    cursor: Option<Position>,
}

impl Page<'_> {
    pub fn area(&self) -> Rect {
        self.buffer.area
    }

    pub fn buffer(&mut self) -> &mut Buffer {
        self.buffer
    }

    pub fn render(&mut self, widget: impl Widget, area: Rect) {
        widget.render(area.intersection(self.area()), self.buffer);
    }

    pub fn render_stateful<W: StatefulWidget>(
        &mut self,
        widget: W,
        area: Rect,
        state: &mut W::State,
    ) {
        widget.render(area.intersection(self.area()), self.buffer, state);
    }

    pub fn show_cursor(&mut self, position: Position) {
        self.cursor = self.area().contains(position).then_some(position);
    }
}

pub trait Drawing {
    fn title(&self) -> String;

    fn draw(&mut self, page: &mut Page<'_>);

    fn event(&mut self, event: Event) -> Flow;

    fn patience(&self) -> Option<Duration> {
        None
    }
}

struct Canvas {
    buffer: Buffer,
    painter: Painter,
    title: Option<String>,
}

impl Canvas {
    fn new(size: ScreenSize) -> Self {
        Self {
            buffer: Buffer::empty(Rect::new(0, 0, size.cols, size.rows)),
            painter: Painter::default(),
            title: None,
        }
    }

    fn frame(&mut self, drawing: &mut dyn Drawing) -> Vec<u8> {
        self.buffer.reset();
        let mut page = Page {
            buffer: &mut self.buffer,
            cursor: None,
        };
        drawing.draw(&mut page);
        let cursor = page.cursor;
        let mut out = b"\x1b[?2026h\x1b[?25l".to_vec();
        let title: String = drawing
            .title()
            .chars()
            .filter(|shown| !shown.is_control())
            .collect();
        if self.title.as_ref() != Some(&title) {
            let _ = write!(out, "\x1b]2;{title}\x1b\\");
            self.title = Some(title);
        }
        self.painter.paint(&self.buffer, &mut out);
        if let Some(Position { x, y }) = cursor {
            let _ = write!(
                out,
                "\x1b[{};{}H\x1b[?25h",
                u32::from(y) + 1,
                u32::from(x) + 1
            );
        }
        out.extend_from_slice(b"\x1b[?2026l");
        out
    }
}

pub fn run(screen: &Screen, drawing: &mut dyn Drawing) -> Result<(), String> {
    match show(screen, drawing) {
        Ok(()) | Err(ScreenClosed) => Ok(()),
    }
}

fn show(screen: &Screen, drawing: &mut dyn Drawing) -> Result<(), ScreenClosed> {
    let mut canvas = Canvas::new(screen.size());
    let mut decoder = Decoder::default();
    let mut out = ENTER.to_vec();
    if let Some(appearance) = screen.appearance() {
        drawing.event(Event::Recolored(Box::new(appearance)));
    }
    out.extend(canvas.frame(drawing));
    screen.write(&out)?;
    loop {
        let mut draws = false;
        let mut whole = false;
        let mut handled = 0;
        let mut waited = screen.wait(drawing.patience());
        loop {
            let events = match waited {
                Waited::Closed => return Err(ScreenClosed),
                Waited::Elapsed => vec![Event::Elapsed],
                Waited::Event(ScreenEvent::Woken) => vec![Event::Woken],
                Waited::Event(ScreenEvent::RedrawAsked) => {
                    whole = true;
                    Vec::new()
                }
                Waited::Event(ScreenEvent::Recolored(appearance)) => {
                    draws = true;
                    vec![Event::Recolored(appearance)]
                }
                Waited::Event(ScreenEvent::Resized(size)) => {
                    let title = canvas.title.take();
                    canvas = Canvas::new(size);
                    canvas.title = title;
                    whole = true;
                    vec![Event::Resized(size)]
                }
                Waited::Event(ScreenEvent::Input(bytes)) => {
                    decoder.feed(&bytes).into_iter().map(Event::Input).collect()
                }
            };
            for event in events {
                match drawing.event(event) {
                    Flow::Draw => draws = true,
                    Flow::Ignore => {}
                    Flow::End => return screen.write(LEAVE),
                }
            }
            handled += 1;
            if handled == EVENTS_PER_FRAME {
                break;
            }
            waited = match screen.wait(Some(Duration::ZERO)) {
                Waited::Elapsed => break,
                more => more,
            };
        }
        if !draws && !whole {
            continue;
        }
        let mut out = Vec::new();
        if whole {
            canvas.painter.clear(&mut out);
            out.splice(0..0, ENTER.iter().copied());
        }
        out.extend(canvas.frame(drawing));
        screen.write(&out)?;
    }
}

#[cfg(test)]
mod tests;
