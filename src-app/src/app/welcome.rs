use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, ParentElement, Pixels, Styled,
    Window, div, prelude::*, px, svg,
};

use crate::PaneFlowApp;
use crate::app::onboarding::parts::{Button, Kind, space};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::squircle::squircle_fill;

const EMPTY_ICON: &str = "icons/palette/computer-terminal-01.svg";

impl PaneFlowApp {
    pub(crate) fn open_recent_workspace(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.recent_workspaces.get(idx).cloned() else {
            return;
        };
        cx.spawn_in(window, async move |this: gpui::WeakEntity<Self>, cx| {
            let state = crate::fs_probe::probe_dirs(
                vec![entry.path.clone()],
                crate::app::recents::RECENT_PROBE_TIMEOUT,
                std::path::Path::is_dir,
            )
            .await
            .pop()
            .map(|(_, state)| state);
            let _ = this.update_in(cx, |app, window, cx| match state {
                Some(crate::fs_probe::DirProbe::Dir) => {
                    app.open_workspace_folders(std::slice::from_ref(&entry.path), cx);
                    if let Some(idx) = app.local_workspace_idx() {
                        app.select_workspace(idx, window, cx);
                    }
                }
                Some(crate::fs_probe::DirProbe::Missing) => {
                    app.forget_recent_workspace(&entry.path, cx);
                    app.show_toast("That folder is gone", cx);
                }
                _ => app.show_toast("That folder did not respond", cx),
            });
        })
        .detach();
    }

    pub(crate) fn render_terminal_card(
        &self,
        content: AnyElement,
        content_top: Pixels,
        reaches_the_right: bool,
    ) -> gpui::Div {
        let color = crate::pane_group::pane_card_background(
            &crate::theme::active_palette(),
            self.backdrop,
            true,
        );
        let fill = if self.flush_shell() {
            crate::layout::flush_fill(crate::layout::grid_edges(reaches_the_right), color)
                .into_any_element()
        } else {
            squircle_fill(crate::app::constants::PANE_RADIUS, color)
        };
        div()
            .debug_selector(|| "page-card".into())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(fill)
            .child(div().size_full().pt(content_top).child(content))
    }

    pub(crate) fn render_welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let mut open = Button::new("welcome-new-session", "New session", Kind::Secondary);
        if let Some(shortcut) = self.shortcut_for_action("new_session") {
            open = open.hint(shortcut.to_string());
        }
        div()
            .id("welcome")
            .debug_selector(|| "welcome".into())
            .track_focus(&self.welcome_focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(
                svg()
                    .flex_none()
                    .size(px(32.))
                    .path(EMPTY_ICON)
                    .text_color(ui.text_muted_color),
            )
            .child(space(4.))
            .child(
                div()
                    .text_size(px(18.7))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui.text_color)
                    .child("No open session"),
            )
            .child(
                div()
                    .text_size(px(13.3))
                    .text_color(ui.text_muted_color)
                    .child("Open a new session to start a terminal."),
            )
            .child(space(10.))
            .child(
                open.render(&ui)
                    .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.start_session(window, cx);
                    })),
            )
            .into_any_element()
    }
}
