use std::time::Instant;

use gpui::{
    Context, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, Window,
};
use paneflow_layout::{Bounds as Share, LayerId, Op};

use super::drag::{Grip, WindowDrag};
use super::geometry::frame_of;
use super::measured;
use crate::PaneFlowApp;
use crate::pane_group::PaneGroup;

impl PaneFlowApp {
    pub(super) fn grab_floating_window(
        &mut self,
        layer: LayerId,
        grip: Grip,
        pressed: Point<Pixels>,
        click: Option<MouseDownEvent>,
        swallowed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = measured(self.pane_grid_bounds.get()) else {
            return;
        };
        if self
            .shown_tab()
            .is_none_or(|tab| tab.floating_zoomed.is_some())
        {
            return;
        }
        let Some(held) = self.active_window_layer(layer) else {
            return;
        };
        let start = self.floating_windows.place_of(held);
        self.floating_windows.drag = Some(WindowDrag::new(
            layer,
            grip,
            pressed,
            (start, frame_of(start, grid.size)),
            click,
            swallowed,
        ));
        cx.notify();
    }

    pub(crate) fn grab_floating_header(
        &mut self,
        pane: &Entity<PaneGroup>,
        pressed: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let layer = self
            .shown_tab()
            .and_then(|tab| tab.layer_of(pane))
            .map(|layer| layer.id);
        if let Some(layer) = layer {
            self.grab_floating_window(layer, Grip::Move, pressed, None, false, cx);
        }
    }

    pub(super) fn floating_window_pressed(
        &mut self,
        layer: LayerId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.floating_windows.replaying {
            return;
        }
        self.focus_floating_pane_at(layer, event.position, window, cx);
        self.raise_floating_window(layer, cx);
        if event.button != MouseButton::Left
            || self
                .shown_tab()
                .is_none_or(|tab| tab.floating_zoomed.is_some())
        {
            return;
        }
        let held = event.modifiers;
        let only_control = held.control && !held.alt && !held.shift && !held.platform;
        if held.alt || only_control {
            let click = only_control.then(|| event.clone());
            self.grab_floating_window(layer, Grip::Move, event.position, click, true, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn place_floating_window(&mut self, layer: LayerId, bounds: Share, cx: &mut Context<Self>) {
        if self
            .apply_layout_op(Op::PlaceLayer { layer, bounds }, cx)
            .is_ok()
        {
            self.floating_windows.hold(layer, bounds);
        }
        cx.notify();
    }

    fn put_back_floating_window(&mut self, layer: LayerId, start: Share, cx: &mut Context<Self>) {
        self.layout.sync.hold_layer(layer, None);
        self.floating_windows.hold(layer, start);
        cx.notify();
    }

    pub(super) fn floating_pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pressed = event.pressed_button == Some(MouseButton::Left);
        if self.floating_windows.taskbar.grabbed() {
            if !pressed {
                self.release_capsule(event.position, cx);
                return false;
            }
            let moving = self
                .floating_windows
                .taskbar
                .follow(event.position, Instant::now());
            if moving {
                self.floating_windows.capsule_dragged = true;
                cx.notify();
            }
            return moving;
        }
        if self.floating_windows.drag.is_none() {
            return false;
        }
        if !pressed {
            self.drop_floating_window(None, window, cx);
            return false;
        }
        let Some(grid) = measured(self.pane_grid_bounds.get()) else {
            return true;
        };
        let Some(drag) = self.floating_windows.drag.as_mut() else {
            return false;
        };
        if drag.follow(event.position, grid.size) {
            let window = drag.window;
            if let Some(place) = drag.due(Instant::now()) {
                self.layout.sync.hold_layer(window, Some(place));
            }
            cx.notify();
        }
        true
    }

    pub(super) fn floating_pointer_released(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.button != MouseButton::Left {
            return false;
        }
        if self.floating_windows.taskbar.grabbed() {
            self.release_capsule(event.position, cx);
            return false;
        }
        self.drop_floating_window(Some(event), window, cx)
    }

    fn drop_floating_window(
        &mut self,
        release: Option<&MouseUpEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.floating_windows.drag.take() else {
            return false;
        };
        let start = drag.start();
        let dropped = drag.drop();
        if dropped.place == Some(start) {
            self.put_back_floating_window(dropped.window, start, cx);
        } else if let Some(place) = dropped.place {
            self.place_floating_window(dropped.window, place, cx);
        }
        if let (Some(click), Some(release)) = (dropped.click, release) {
            self.replay_click(click, release.clone(), window, cx);
        }
        cx.notify();
        dropped.swallowed
    }

    fn replay_click(
        &mut self,
        press: MouseDownEvent,
        release: MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let replaying = |on: bool, cx: &mut gpui::App| {
                let _ = app.update(cx, |app, _| app.floating_windows.replaying = on);
            };
            replaying(true, cx);
            window.dispatch_event(PlatformInput::MouseDown(press), cx);
            window.dispatch_event(PlatformInput::MouseUp(release), cx);
            replaying(false, cx);
        });
    }

    fn release_capsule(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(grid) = measured(self.pane_grid_bounds.get()) else {
            self.floating_windows.taskbar.cancel();
            return;
        };
        if let Some(corner) = self
            .floating_windows
            .taskbar
            .release(at, grid, Instant::now())
        {
            self.persist_setting(
                false,
                "floating_taskbar_corner",
                serde_json::Value::from(corner.wire_str()),
                cx,
            );
        }
        let app = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, _| app.floating_windows.capsule_dragged = false);
        });
        cx.notify();
    }

    pub(crate) fn cancel_floating_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if self.floating_windows.taskbar.cancel() {
            cx.notify();
            return true;
        }
        if !self
            .floating_windows
            .drag
            .as_ref()
            .is_some_and(WindowDrag::moving)
        {
            return false;
        }
        if let Some(drag) = self.floating_windows.drag.take() {
            let (window, start) = (drag.window, drag.start());
            self.put_back_floating_window(window, start, cx);
        }
        true
    }
}
