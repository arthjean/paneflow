use crate::ui_primitives::TooltipDelayExt;
use crate::ui_primitives::squircle_skin;

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Styled, div, prelude::*, px, svg,
};

use crate::PaneFlowApp;
use crate::app::self_update_flow::ManualUpdateCheck;
use crate::settings::components::with_alpha;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{DISMISS_BUTTON_SIZE, ROW_RADIUS, dismiss_button};

pub(crate) const SIDEBAR_FOOTER_HEIGHT: f32 = 36.;
const SIDEBAR_FOOTER_PADDING_X: f32 = 9.;
const SIDEBAR_FOOTER_PADDING_BOTTOM: f32 =
    crate::app::constants::PANEL_INSET + crate::app::constants::PANE_OUTER_GUTTER;
pub(crate) const SIDEBAR_FOOTER_BUTTON_WIDTH: f32 = 36.;
const SIDEBAR_SETTINGS_GLYPH_SIZE: f32 = 18.;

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

    pub(crate) fn render_sidebar_settings_footer(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let settings_open = self.settings_section.is_some();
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
        let settings_row = div()
            .id("sidebar-settings-trigger")
            .debug_selector(|| "sidebar-settings-trigger".into())
            .group("sidebar-settings-trigger-group")
            .flex_none()
            .w(px(SIDEBAR_FOOTER_BUTTON_WIDTH))
            .h(px(SIDEBAR_FOOTER_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .cursor_default()
            .delayed_tooltip(crate::ui_primitives::text_tooltip("Settings"))
            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_settings_window(window, cx);
            }))
            .child(
                svg()
                    .debug_selector(|| "sidebar-settings-glyph".into())
                    .size(px(SIDEBAR_SETTINGS_GLYPH_SIZE))
                    .flex_none()
                    .path("icons/settings.svg")
                    .text_color(if settings_open {
                        ui.text_color
                    } else {
                        resting_ink
                    })
                    .group_hover("sidebar-settings-trigger-group", move |style| {
                        style.text_color(ui.text_color)
                    }),
            );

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
                .child(settings_row)
                .into_any_element()
        } else {
            div()
                .id("sidebar-footer-row")
                .h(px(SIDEBAR_FOOTER_HEIGHT + SIDEBAR_FOOTER_PADDING_BOTTOM))
                .pb(px(SIDEBAR_FOOTER_PADDING_BOTTOM))
                .px(px(SIDEBAR_FOOTER_PADDING_X))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(filter)
                .children(capsule)
                .child(settings_row)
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
