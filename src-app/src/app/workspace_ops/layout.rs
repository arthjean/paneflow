use gpui::{Context, Focusable, Window};

use crate::{
    LayoutEvenHorizontal, LayoutEvenVertical, LayoutMainVertical, LayoutTiled, PaneFlowApp,
    SplitEqualize, ToggleZoom,
};

impl PaneFlowApp {
    pub(crate) fn handle_toggle_zoom(
        &mut self,
        _: &ToggleZoom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shown_tab() else {
            return;
        };
        let id = tab.id;
        let focused = tab.focused_pane(window, cx);
        let restores = tab.floating_zoomed.is_some()
            || (tab.is_zoomed()
                && focused
                    .as_ref()
                    .is_none_or(|pane| tab.layer_of(pane).is_none()));
        if restores {
            if let Some(pane) = self.exit_zoom_through_model(id, cx) {
                self.pending_pane_focus = None;
                pane.read(cx).focus_handle(cx).focus(window, cx);
            }
            return;
        }
        if tab.pane_count() <= 1 {
            return;
        }
        let Some(focused) = focused else {
            return;
        };
        if self.zoom_pane_through_model(id, &focused, cx) {
            self.pending_pane_focus = None;
            focused.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn toggle_pane_zoom(
        &mut self,
        pane: &gpui::Entity<crate::pane_group::PaneGroup>,
        cx: &mut Context<Self>,
    ) {
        let Some((tab, panes)) = self
            .grids()
            .map(crate::workspace::Workspace::active_tab)
            .find(|tab| tab.shows_pane(pane))
            .map(|tab| (tab.id, tab.pane_count()))
        else {
            return;
        };
        if pane.read(cx).place().zoomed {
            self.exit_zoom_through_model(tab, cx);
        } else if panes > 1 {
            self.zoom_pane_through_model(tab, pane, cx);
        }
    }

    fn apply_layout_preset(
        &mut self,
        preset: paneflow_layout::Preset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.shown_tab() else {
            return;
        };
        let id = tab.id;
        let Some(tree) = tab.tiled() else {
            return;
        };
        if tree.leaf_count() <= 1 {
            if tab.is_zoomed() {
                self.exit_zoom_through_model(id, cx);
            }
            return;
        }
        let main = matches!(preset, paneflow_layout::Preset::MainVertical)
            .then(|| tab.root.as_ref()?.focused_pane(window, cx))
            .flatten();
        self.adopt_layout(cx);
        if let Some(main) = main {
            self.hint_layout_focus(&main);
        }
        if self.apply_preset_through_model(preset, cx) {
            self.settle_layout_focus(window, cx);
        }
    }

    pub(crate) fn handle_layout_even_h(
        &mut self,
        _: &LayoutEvenHorizontal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_layout_preset(paneflow_layout::Preset::EvenHorizontal, window, cx);
    }

    pub(crate) fn handle_layout_even_v(
        &mut self,
        _: &LayoutEvenVertical,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_layout_preset(paneflow_layout::Preset::EvenVertical, window, cx);
    }

    pub(crate) fn handle_layout_main_v(
        &mut self,
        _: &LayoutMainVertical,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_layout_preset(paneflow_layout::Preset::MainVertical, window, cx);
    }

    pub(crate) fn handle_layout_tiled(
        &mut self,
        _: &LayoutTiled,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_layout_preset(paneflow_layout::Preset::Tiled, window, cx);
    }

    pub(crate) fn handle_split_equalize(
        &mut self,
        _: &SplitEqualize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shown_tab().is_some_and(|tab| tab.root.is_some()) {
            self.equalize_through_model(cx);
        }
    }
}
