mod actions;
mod drag;
mod geometry;
mod motion;
mod pointer;
mod render;
pub(crate) mod shared;
mod taskbar;

use std::time::Instant;

use gpui::{Bounds, Pixels, Size, px};
use paneflow_layout::{Bounds as Share, LayerId};

use crate::workspace::FloatingLayer;
use drag::{HeldPlace, WindowDrag};

pub(crate) const ONLY_PANE_MESSAGE: &str = "Can't float the only pane in a tab";
const ONLY_WINDOW_MESSAGE: &str = "Can't minimize the only pane in a tab";
const UNMEASURED: Size<Pixels> = Size {
    width: px(1.),
    height: px(1.),
};

#[derive(Default)]
pub(crate) struct FloatingWindows {
    drag: Option<WindowDrag>,
    held: Vec<HeldPlace>,
    motion: motion::WindowMotion,
    taskbar: taskbar::Taskbar,
    hovered_capsule: Option<LayerId>,
    capsule_dragged: bool,
    replaying: bool,
}

impl FloatingWindows {
    fn place_of(&self, layer: &FloatingLayer) -> Share {
        self.drag
            .as_ref()
            .filter(|drag| drag.window == layer.id)
            .and_then(WindowDrag::placed)
            .or_else(|| {
                self.held
                    .iter()
                    .find(|held| held.window == layer.id)
                    .map(|held| held.place)
            })
            .unwrap_or(layer.bounds)
    }

    fn hold(&mut self, window: LayerId, place: Share) {
        self.held.retain(|held| held.window != window);
        self.held
            .push(HeldPlace::new(window, place, Instant::now()));
    }
}

fn measured(grid: Option<Bounds<Pixels>>) -> Option<Bounds<Pixels>> {
    grid.filter(|grid| grid.size.width > px(0.) && grid.size.height > px(0.))
}
