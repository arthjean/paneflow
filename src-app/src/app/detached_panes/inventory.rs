use gpui::{AnyElement, Context, MouseButton, SharedString, Window, div, prelude::*, px, svg};
use paneflow_api::methods::workspace::{DetachedInventory, ViewPane};
use paneflow_layout::{Direction, Edge, Op, PaneId, Workspace, WorkspaceId};

use crate::PaneFlowApp;
use crate::settings::components::{KeyboardStopExt as _, secondary_button};
use crate::ui_primitives::AccessibleControlExt as _;

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Toggle,
    NewTab,
    Place(PaneId),
    Close(PaneId),
}

pub(crate) fn placement_target(workspace: &Workspace) -> Option<PaneId> {
    let tab = workspace.active_tab()?;
    let root = tab.root.as_ref()?;
    tab.focused
        .filter(|pane| root.contains(*pane))
        .or_else(|| root.first_pane().map(|pane| pane.id))
}

pub(crate) fn place(pane: PaneId, target: PaneId) -> Op {
    Op::PlaceDetachedPane {
        pane,
        target,
        direction: Direction::Vertical,
        edge: Edge::After,
    }
}

pub(crate) fn close(pane: PaneId) -> Op {
    Op::CloseDetachedPane { pane }
}

fn pane_title(pane: &ViewPane) -> String {
    let active = pane
        .surfaces
        .iter()
        .find(|surface| Some(surface.surface_id) == pane.active_surface_id);
    if let Some(name) = active.and_then(|surface| surface.name.as_ref()) {
        return name.clone();
    }
    let kind = match active.map(|surface| surface.kind.as_str()) {
        Some("terminal") => "Terminal",
        Some("markdown") => "Markdown",
        _ => "Pane",
    };
    format!("{kind} {}", pane.pane_id)
}

pub(crate) fn render(
    inventory: &DetachedInventory,
    expanded: bool,
    can_place: bool,
    cx: &Context<PaneFlowApp>,
    act: impl Fn(&mut PaneFlowApp, Action, &mut Window, &mut Context<PaneFlowApp>) + Clone + 'static,
) -> Option<AnyElement> {
    if inventory.panes.is_empty() {
        return None;
    }
    let ui = crate::theme::active_palette();
    let toggle = act.clone();
    let label = SharedString::from(format!("Detached panes ({})", inventory.panes.len()));
    let chevron = if expanded {
        "icons/chevron-down.svg"
    } else {
        "icons/chevron-right.svg"
    };
    let heading = div()
        .id("detached-panes-toggle")
        .debug_selector(|| "detached-panes-toggle".into())
        .accessible_control(gpui::accesskit::Role::Button, label.clone())
        .aria_expanded(expanded)
        .keyboard_stop(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1()
        .rounded_sm()
        .px_2()
        .py_1()
        .text_size(px(12.))
        .text_color(ui.text_color)
        .hover(move |button| button.bg(ui.surface_hover_color))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_activate(cx.listener(move |app, _, window, cx| toggle(app, Action::Toggle, window, cx)))
        .child(svg().path(chevron).size(px(12.)).text_color(ui.text_color))
        .child(label);
    let mut shelf = div()
        .flex_none()
        .flex()
        .flex_col()
        .items_start()
        .px_2()
        .py_1()
        .border_t_1()
        .border_color(ui.divider_color)
        .child(heading);
    if expanded {
        let rows = inventory.panes.iter().map(|entry| {
            let pane = PaneId(entry.pane_id);
            let place = act.clone();
            let close = act.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .text_color(ui.text_color)
                        .child(pane_title(entry)),
                )
                .when(can_place, |row| {
                    row.child(
                        secondary_button(
                            format!("detached-pane-{}-place", pane.0),
                            "Place beside focus",
                            ui,
                            cx.listener(move |app, _, window, cx| {
                                place(app, Action::Place(pane), window, cx);
                            }),
                        )
                        .debug_selector(move || format!("detached-pane-{}-place", pane.0))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default()),
                    )
                })
                .child(
                    secondary_button(
                        format!("detached-pane-{}-close", pane.0),
                        "Close",
                        ui,
                        cx.listener(move |app, _, window, cx| {
                            close(app, Action::Close(pane), window, cx);
                        }),
                    )
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default()),
                )
        });
        shelf = shelf
            .when(!can_place, |shelf| {
                let new_tab = act.clone();
                shelf.child(
                    secondary_button(
                        "detached-panes-new-tab",
                        "New tab",
                        ui,
                        cx.listener(move |app, _, window, cx| {
                            new_tab(app, Action::NewTab, window, cx)
                        }),
                    )
                    .debug_selector(|| "detached-panes-new-tab".into()),
                )
            })
            .child(
                div()
                    .id("detached-pane-list")
                    .w_full()
                    .max_h(px(144.))
                    .overflow_y_scroll()
                    .children(rows),
            );
    }
    Some(shelf.into_any_element())
}

impl PaneFlowApp {
    pub(crate) fn render_local_detached(&mut self, cx: &Context<Self>) -> Option<AnyElement> {
        let workspace = self.layout_workspace_id(self.active_workspace()?.id)?;
        self.layout.sync.watch_detached(workspace.0);
        let inventory = self.layout.sync.detached_inventory(workspace.0)?;
        let scope = self.layout.sync.detached_scope();
        let can_place = self.detached_placement_target(workspace).is_some();
        render(
            inventory,
            self.layout.sync.detached_expanded(),
            can_place,
            cx,
            move |app, action, window, cx| {
                app.local_detached_action(workspace, scope, action, window, cx);
            },
        )
    }

    fn local_detached_action(
        &mut self,
        workspace: WorkspaceId,
        scope: u64,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_hosts.active()
            || self.layout.sync.detached_scope() != scope
            || self
                .active_workspace()
                .and_then(|ws| self.layout_workspace_id(ws.id))
                != Some(workspace)
        {
            return;
        }
        match action {
            Action::Toggle => self.layout.sync.toggle_detached_inventory(workspace.0),
            Action::NewTab => {
                if self.layout.sync.can_detach(workspace.0)
                    && let Some(index) = self.shown_workspace_idx()
                {
                    self.open_shell_tab(index, window, cx);
                }
            }
            Action::Place(pane) => {
                let target = self.detached_placement_target(workspace);
                if !target.is_some_and(|target| {
                    self.layout
                        .sync
                        .submit_detached(workspace.0, pane, &place(pane, target))
                }) {
                    self.show_toast("The detached pane could not be placed", cx);
                }
            }
            Action::Close(pane) => {
                if !self
                    .layout
                    .sync
                    .submit_detached(workspace.0, pane, &close(pane))
                {
                    self.show_toast("The detached pane could not be closed", cx);
                }
            }
        }
        cx.notify();
    }
}
