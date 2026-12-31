use gpui::{Bounds, Context, Entity, Focusable as _, Pixels, Point, Window};
use paneflow_config::schema::{PaneButton, TerminalSurfaceProfile};
use paneflow_layout::{Edge, LayerId, Op};

use super::geometry::{dock_anchor, floated, frame_of};
use super::{ONLY_PANE_MESSAGE, ONLY_WINDOW_MESSAGE, UNMEASURED, measured};
use crate::app::close_policy::{CloseTarget, floating_window};
use crate::app::window::PaneButtonsMenu;
use crate::app::workspace_ops::SurfaceLaunch;
use crate::layout::LayoutTree;
use crate::pane_group::PaneGroup;
use crate::ui_primitives::action_menu::{ActionMenu, MenuItem};
use crate::workspace::Tab;
use crate::{
    MinimizeFloatingWindow, MinimizeFloatingWindows, NewFloatingPane, PaneFlowApp,
    ToggleFloatingPane,
};

fn button_label(button: PaneButton) -> &'static str {
    match button {
        PaneButton::SplitRight => "Split Right",
        PaneButton::SplitDown => "Split Down",
        PaneButton::Float => "Float Pane",
        PaneButton::Maximize => "Maximize Pane",
        PaneButton::Minimize => "Minimize Floating Window",
        PaneButton::Close => "Close Pane",
    }
}

impl PaneFlowApp {
    fn floating_content(&self) -> Bounds<Pixels> {
        Bounds {
            origin: Point::default(),
            size: measured(self.pane_grid_bounds.get()).map_or(UNMEASURED, |grid| grid.size),
        }
    }

    fn tiled_frames(&self, tab: &Tab) -> Vec<(Entity<PaneGroup>, Bounds<Pixels>)> {
        let divider = if measured(self.pane_grid_bounds.get()).is_some() {
            self.pane_grid_frame.divider_px()
        } else {
            0.
        };
        tab.tiled()
            .map(|root| root.pane_frames(self.floating_content(), divider))
            .unwrap_or_default()
    }

    pub(super) fn active_window_layer(
        &self,
        id: LayerId,
    ) -> Option<&crate::workspace::FloatingLayer> {
        self.shown_tab()?
            .floating
            .iter()
            .find(|layer| layer.id == id)
    }

    fn grid_tab_holding(&self, pane: &Entity<PaneGroup>) -> Option<&Tab> {
        self.grids()
            .map(crate::workspace::Workspace::active_tab)
            .find(|tab| tab.contains_pane(pane))
    }

    pub(crate) fn toggle_floating_pane(
        &mut self,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_divider_drags(cx);
        let Some(tab) = self.grid_tab_holding(pane) else {
            return;
        };
        let floats = tab.layer_of(pane).is_none();
        if floats && tab.tiled().map_or(0, LayoutTree::leaf_count) < 2 {
            self.show_toast(ONLY_PANE_MESSAGE, cx);
            return;
        }
        if tab.is_zoomed() || tab.floating_zoomed.is_some() {
            let tab = tab.id;
            self.exit_zoom_through_model(tab, cx);
        }
        self.adopt_layout(cx);
        let Some(tab) = self.grid_tab_holding(pane) else {
            return;
        };
        let op = if floats {
            self.float_op(tab, pane)
        } else {
            self.dock_op(tab, pane)
        };
        let Some(op) = op else {
            return;
        };
        if self.apply_layout_op(op, cx).is_err() {
            self.show_toast(
                if floats {
                    "The pane could not be floated"
                } else {
                    "The pane could not be docked"
                },
                cx,
            );
            return;
        }
        self.pending_pane_focus = Some(pane.clone());
        cx.notify();
    }

    fn float_op(&self, tab: &Tab, pane: &Entity<PaneGroup>) -> Option<Op> {
        let (_, frame) = self
            .tiled_frames(tab)
            .into_iter()
            .find(|(known, _)| known == pane)?;
        Some(Op::FloatPane {
            pane: self.layout.pane_id(pane)?,
            bounds: floated(
                frame,
                self.floating_content().size,
                tab.visible_layers()
                    .map(|layer| self.floating_windows.place_of(layer)),
            ),
        })
    }

    fn dock_op(&self, tab: &Tab, pane: &Entity<PaneGroup>) -> Option<Op> {
        let id = self.layout.pane_id(pane)?;
        let layer = tab.layer_of(pane)?;
        let window = frame_of(
            self.floating_windows.place_of(layer),
            self.floating_content().size,
        );
        let tiled = self.tiled_frames(tab);
        let Some((anchor, direction)) = dock_anchor(window, &tiled) else {
            return Some(Op::DockPane { pane: id });
        };
        Some(Op::MovePane {
            pane: id,
            target: self.layout.pane_id(anchor)?,
            direction,
            edge: Edge::After,
            ratio: None,
        })
    }

    pub(crate) fn handle_toggle_floating_pane(
        &mut self,
        _: &ToggleFloatingPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = self.focused_or_first_pane(window, cx) {
            self.toggle_floating_pane(&pane, cx);
        }
    }

    pub(crate) fn handle_new_floating_pane(
        &mut self,
        _: &NewFloatingPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shown_tab().filter(|tab| tab.has_panes()) else {
            return;
        };
        if !tab.can_add_pane() {
            self.show_toast(
                crate::layout::pane_limit_message(crate::layout::limits().panes_per_tab),
                cx,
            );
            return;
        }
        let content = self.floating_content();
        let bounds = floated(
            content,
            content.size,
            tab.visible_layers()
                .map(|layer| self.floating_windows.place_of(layer)),
        );
        let zoomed = tab.floating_zoomed.is_some().then_some(tab.id);
        let source = self.focused_or_first_pane(window, cx);
        if let Some(tab) = zoomed {
            self.exit_zoom_through_model(tab, cx);
        }
        match self.open_floating_through_model(
            source.as_ref(),
            bounds,
            TerminalSurfaceProfile::Normal,
            SurfaceLaunch::default(),
            cx,
        ) {
            Ok(_) => self.settle_layout_focus(window, cx),
            Err(message) => self.show_toast(message, cx),
        }
    }

    pub(crate) fn minimize_layer_of(&mut self, pane: &Entity<PaneGroup>, cx: &mut Context<Self>) {
        let layer = self
            .shown_tab()
            .and_then(|tab| tab.layer_of(pane))
            .map(|layer| layer.id);
        if let Some(layer) = layer {
            self.minimize_floating_window(layer, cx);
        }
    }

    fn keeps_one_window_shown(&self) -> bool {
        self.shown_tab()
            .is_some_and(|tab| tab.tiled().is_none() && tab.visible_layers().count() == 1)
    }

    fn minimize_floating_window(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        if self.keeps_one_window_shown() {
            self.show_toast(ONLY_WINDOW_MESSAGE, cx);
            return;
        }
        let _ = self.apply_layout_op(Op::MinimizeLayer { layer }, cx);
        cx.notify();
    }

    pub(super) fn show_floating_window(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        let first = self
            .active_window_layer(layer)
            .and_then(|layer| layer.tree.first_leaf());
        if self
            .apply_layout_op(Op::ShowLayer { layer, focus: true }, cx)
            .is_ok()
            && self.pending_pane_focus.is_none()
        {
            self.pending_pane_focus = first;
        }
        cx.notify();
    }

    pub(crate) fn handle_minimize_floating_window(
        &mut self,
        _: &MinimizeFloatingWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shown_tab() else {
            return;
        };
        let focused = tab
            .focused_pane(window, cx)
            .and_then(|pane| tab.layer_of(&pane))
            .map(|layer| layer.id);
        let minimized = tab
            .floating
            .iter()
            .rfind(|layer| layer.minimized)
            .map(|layer| layer.id);
        if let Some(layer) = focused {
            self.minimize_floating_window(layer, cx);
        } else if let Some(layer) = minimized {
            self.show_floating_window(layer, cx);
        }
    }

    pub(crate) fn handle_minimize_floating_windows(
        &mut self,
        _: &MinimizeFloatingWindows,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shown_tab() else {
            return;
        };
        let mut visible: Vec<LayerId> = tab.visible_layers().map(|layer| layer.id).collect();
        if visible.is_empty() {
            let all: Vec<LayerId> = tab.floating.iter().map(|layer| layer.id).collect();
            for layer in all {
                self.show_floating_window(layer, cx);
            }
            return;
        }
        if tab.tiled().is_none() {
            if visible.len() == 1 {
                self.show_toast(ONLY_WINDOW_MESSAGE, cx);
                return;
            }
            visible.pop();
        }
        for layer in visible {
            let _ = self.apply_layout_op(Op::MinimizeLayer { layer }, cx);
        }
        cx.notify();
    }

    pub(crate) fn raise_floating_window_of(
        &mut self,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) {
        let layer = self
            .shown_tab()
            .and_then(|tab| tab.layer_of(pane))
            .map(|layer| layer.id);
        if let Some(layer) = layer {
            self.raise_floating_window(layer, cx);
        }
    }

    pub(super) fn raise_floating_window(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        let on_top = self
            .shown_tab()
            .and_then(|tab| tab.floating.last())
            .is_some_and(|last| last.id == layer);
        if !on_top {
            let _ = self.apply_layout_op(Op::RaiseLayer { layer, above: None }, cx);
        }
    }

    pub(crate) fn reveal_floating_window(
        &mut self,
        ws_idx: usize,
        pane: &Entity<PaneGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.workspaces.get(ws_idx).map(|ws| ws.active_tab()) else {
            return false;
        };
        let Some(layer) = tab.layer_of(pane) else {
            return false;
        };
        let (id, minimized, tab_id) = (layer.id, layer.minimized, tab.id);
        let covered = tab
            .floating_zoomed
            .as_ref()
            .is_some_and(|zoomed| zoomed != pane);
        if covered {
            self.exit_zoom_through_model(tab_id, cx);
        }
        if minimized {
            let pending = self.pending_pane_focus.clone();
            let _ = self.apply_layout_op(
                Op::ShowLayer {
                    layer: id,
                    focus: false,
                },
                cx,
            );
            self.pending_pane_focus = pending;
        } else {
            let _ = self.apply_layout_op(
                Op::RaiseLayer {
                    layer: id,
                    above: None,
                },
                cx,
            );
        }
        minimized || covered
    }

    pub(crate) fn request_close_floating_window(
        &mut self,
        layer: LayerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_close(CloseTarget::FloatingWindow(layer), Some(window), cx);
    }

    pub(crate) fn close_floating_window(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        if floating_window(self.grids(), layer).is_none() {
            return;
        }
        let _ = self.apply_layout_op(
            Op::CloseLayer {
                layer,
                undoable_for_secs: paneflow_layout::WINDOW_UNDOABLE_SECS,
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn focus_floating_pane_at(
        &mut self,
        layer: LayerId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = measured(self.pane_grid_bounds.get()) else {
            return;
        };
        let Some(tab) = self.shown_tab() else {
            return;
        };
        let Some(held) = self.active_window_layer(layer) else {
            return;
        };
        let frame = frame_of(self.floating_windows.place_of(held), grid.size);
        let pane = tab.floating_zoomed.clone().or_else(|| {
            held.tree
                .pane_frames(frame, crate::layout::DIVIDER_PX)
                .into_iter()
                .find(|(_, frame)| frame.contains(&(at - grid.origin)))
                .map(|(pane, _)| pane)
        });
        if let Some(pane) = pane
            && tab.focused_pane(window, cx).as_ref() != Some(&pane)
        {
            pane.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn open_pane_buttons_menu(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_transient_surfaces();
        self.pane_buttons_menu_open = Some(PaneButtonsMenu { position });
        cx.notify();
    }

    pub(crate) fn render_pane_buttons_menu(
        &self,
        menu: PaneButtonsMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let shown = self.cached_config.pane_buttons;
        let actions = PaneButton::ALL.into_iter().fold(
            ActionMenu::new().heading("Pane Buttons"),
            |actions, button| {
                actions.item(
                    MenuItem::new(button_label(button), button)
                        .toggle(shown.shows(button))
                        .keep_open(),
                )
            },
        );
        let handlers = self.menu_handlers(
            cx,
            |this, button: &PaneButton, _, cx| {
                let next = this.cached_config.pane_buttons.toggled(*button);
                match serde_json::to_value(next) {
                    Ok(value) => this.persist_setting(false, "pane_buttons", value, cx),
                    Err(error) => log::warn!("the pane buttons did not encode: {error}"),
                }
            },
            |this| this.pane_buttons_menu_open = None,
        );
        crate::app::sidebar::context_menu::render_context_menu(
            "pane-buttons-menu",
            actions,
            menu.position,
            handlers,
            window,
            cx,
        )
    }
}
