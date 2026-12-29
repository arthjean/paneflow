use crate::ui_primitives::{AnimatedHoverExt, TooltipDelayExt, footer_control_fill, squircle_skin};

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Styled, div, prelude::*, px, svg,
};

use crate::PaneFlowApp;
use crate::app::constants::SIDEBAR_HEADER_ICON_SIZE;
use crate::app::self_update_flow::ManualUpdateCheck;
use crate::app::sidebar::{NEW_SESSION_ICON, SIDEBAR_NEW_SESSION};
use crate::settings::components::with_alpha;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{DISMISS_BUTTON_SIZE, ROW_RADIUS, dismiss_button};

pub(crate) const SIDEBAR_FOOTER_HEIGHT: f32 = 36.;
pub(super) const SIDEBAR_FOOTER_PADDING_X: f32 =
    crate::app::sidebar::SIDEBAR_ROW_MARGIN_X - crate::ui_primitives::FOOTER_CONTROL_INSET;
pub(super) const SIDEBAR_FOOTER_GAP: f32 = 6.;
const SIDEBAR_FOOTER_PADDING_BOTTOM: f32 =
    crate::app::constants::PANEL_INSET + crate::app::constants::PANE_OUTER_GUTTER;

impl PaneFlowApp {
    pub(crate) fn render_sidebar_update_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.self_update.manual_check == Some(ManualUpdateCheck::Failed) {
            return Some(self.render_sidebar_check_failed_banner(cx));
        }
        None
    }

    fn render_sidebar_check_failed_banner(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let control_radius = px(7.);
        let retry = squircle_skin(
            div()
                .id("sidebar-update-check-retry")
                .flex_none()
                .h(DISMISS_BUTTON_SIZE)
                .px(px(8.))
                .flex()
                .items_center()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ui.text_color),
            "sidebar-update-check-retry-group",
            control_radius,
            Some(with_alpha(ui.text_color, 0.08)),
            Some(with_alpha(ui.text_color, 0.12)),
        )
        .role(gpui::accesskit::Role::Button)
        .aria_label("Retry update check")
        .child("Retry")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(cx.listener(|this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.request_update_check(cx);
        }));
        let dismiss = dismiss_button(
            "sidebar-update-check-dismiss",
            "Dismiss",
            ui.text_muted_color,
            ui.text_color,
        )
        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.handle_dismiss_update(&crate::DismissUpdate, window, cx);
        }));
        squircle_skin(
            div()
                .id("sidebar-update-check-failed")
                .mx(px(6.))
                .mb(px(2.))
                .h(px(30.))
                .pl(px(8.))
                .pr(px(3.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.)),
            "sidebar-update-check-failed-group",
            ROW_RADIUS,
            Some(crate::app::constants::sidebar_tab_active_background()),
            None,
        )
        .child(
            svg()
                .size(px(14.))
                .flex_none()
                .path("icons/triangle-alert.svg")
                .text_color(ui.deleted_color),
        )
        .child(render_update_plain_label("Update check failed", ui))
        .child(retry)
        .child(dismiss)
        .into_any_element()
    }

    fn hand_sidebar_filter_focus_to_workspace(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        if let Some(ws) = self.active_workspace() {
            ws.focus_first(window, cx);
        }
    }

    pub(crate) fn render_sidebar_footer(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let focus = self.sidebar_filter_input.read(cx).focus_handle.clone();
        let has_query = !self.sidebar_filter_input.read(cx).value().is_empty();
        let focused = focus.is_focused(window);
        let expanded = self.sidebar_filter_hovered || focused || has_query;
        let filter = crate::ui_primitives::filter_field(
            "sidebar-filter",
            "sidebar-filter-clear",
            "Filter workspaces",
            ui,
            crate::ui_primitives::FilterFieldStyle::sidebar(
                crate::ui_primitives::FilterFieldGlyph::Filter,
            ),
            focused,
            has_query,
            expanded,
            None,
            self.sidebar_filter_input.clone(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.sidebar_filter_input
                    .update(cx, |input, cx| input.clear(cx));
                let focus = this.sidebar_filter_input.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
            }),
        )
        .flex_1()
        .debug_selector(|| "sidebar-filter".into())
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            this.sidebar_filter_hovered = *hovered;
            cx.notify();
        }))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        })
        .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
            let focus = this.sidebar_filter_input.read(cx).focus_handle.clone();
            if focus.is_focused(window) {
                this.hand_sidebar_filter_focus_to_workspace(window, cx);
            }
        }))
        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.sidebar_filter_input
                    .update(cx, |input, cx| input.clear(cx));
                this.hand_sidebar_filter_focus_to_workspace(window, cx);
                cx.stop_propagation();
            } else if event.keystroke.key == "tab"
                && !event.keystroke.modifiers.shift
                && this.focus_usage_capsule(window, cx)
            {
                cx.stop_propagation();
            }
        }));
        let resting_ink = crate::ui_primitives::lerp_color(ui.surface_color, ui.text_color, 0.5)
            .opacity(ui.text_color.a);
        let tooltip = self.shortcut_for_action("new_session").map_or_else(
            || SIDEBAR_NEW_SESSION.to_owned(),
            |key| format!("{SIDEBAR_NEW_SESSION}  {key}"),
        );
        let new_session = div()
            .id("sidebar-new-session")
            .debug_selector(|| "sidebar-new-session".into())
            .relative()
            .flex_none()
            .size(px(SIDEBAR_FOOTER_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .role(gpui::accesskit::Role::Button)
            .aria_label(SIDEBAR_NEW_SESSION)
            .cursor_default()
            .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.start_session(window, cx);
            }))
            .animated_hover_element(move |button, hover| {
                button.extend([
                    footer_control_fill(false, hover),
                    svg()
                        .path(NEW_SESSION_ICON)
                        .size(px(SIDEBAR_HEADER_ICON_SIZE))
                        .text_color(crate::ui_primitives::lerp_color(
                            resting_ink,
                            ui.text_color,
                            hover,
                        ))
                        .into_any_element(),
                ]);
            });

        let usage = self.sidebar_usage_view();
        let capsule = usage
            .as_ref()
            .map(|view| self.render_usage_capsule(view, window, cx));
        let compact = crate::app::sidebar::sidebar_is_compact(self.sidebar_width());
        let footer_row: AnyElement = if compact {
            div()
                .id("sidebar-footer-row")
                .pb(px(SIDEBAR_FOOTER_PADDING_BOTTOM))
                .flex()
                .flex_col()
                .items_center()
                .children(capsule)
                .child(new_session)
                .into_any_element()
        } else {
            let controls = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(SIDEBAR_FOOTER_GAP))
                .children(capsule)
                .child(new_session);
            div()
                .id("sidebar-footer-row")
                .pb(px(SIDEBAR_FOOTER_PADDING_BOTTOM))
                .px(px(SIDEBAR_FOOTER_PADDING_X))
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap(px(SIDEBAR_FOOTER_GAP))
                .child(filter.min_w(px(88.)))
                .child(controls)
                .into_any_element()
        };

        let bubble_top = self.usage.bubble_top();
        bubble_top.set(None);
        let mut footer = div().relative().flex_none();
        let mut banners: Vec<AnyElement> = (!compact)
            .then(|| self.render_sidebar_update_banner(cx))
            .flatten()
            .into_iter()
            .collect();
        if banners.is_empty() && !compact {
            banners.extend(self.render_sidebar_star_banner(window, cx));
        }
        for banner in banners {
            footer = footer.child(crate::ui_primitives::clip_below_line(
                banner,
                bubble_top.clone(),
            ));
        }
        if self.usage.is_open()
            && let Some(view) = &usage
        {
            footer = footer.child(self.render_usage_bubble(view, window, cx));
        }
        footer.child(footer_row).into_any_element()
    }
}

fn render_update_plain_label(label: &str, ui: crate::theme::ColorPalette) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui.text_color)
        .truncate()
        .child(label.to_string())
        .into_any_element()
}
