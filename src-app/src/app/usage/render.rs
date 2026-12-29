use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseUpEvent, ParentElement, Role, StatefulInteractiveElement, Styled, Window, canvas,
    deferred, div, prelude::FluentBuilder, px, svg,
};
use paneflow_agent_config::runtime_catalog::runtime_by_slug;
use paneflow_agent_config::usage::model::UsageLevel;

use super::model::{
    AccountBlock, BlockBody, CapsuleView, UsageView, WindowRow, bubble_list_max_height,
    capsule_shows_percent,
};
use crate::PaneFlowApp;
use crate::agent_launcher::TerminalAgent;
use crate::app::sidebar_actions_menu::SIDEBAR_FOOTER_HEIGHT;

use crate::settings::components::{MENU_RADIUS, menu_padding, menu_surface_filled, with_alpha};
use crate::settings::kit::{self, Ink, MeterTone, Text};
use crate::theme::ColorPalette;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::TooltipDelayExt;
use crate::ui_primitives::ring::ring;
use crate::ui_primitives::squircle::squircle_border;
use crate::ui_primitives::{
    AnimatedHoverExt, FOOTER_CONTROL_INSET, FOOTER_CONTROL_RADIUS, footer_control_fill,
    text_tooltip,
};

const BUBBLE_WIDTH: f32 = 284.;
const BUBBLE_BOTTOM: f32 = 52.;
const CONTENT_INSET: f32 = 10.;
const HEADER_TOP: f32 = 8.;
const HEADER_BOTTOM: f32 = 2.;
const ROW_PADDING_Y: f32 = 8.;
const LOGO_SIZE: f32 = 16.;
const LEAD_GAP: f32 = 8.;
const BODY_TOP: f32 = 4.;
const METER_STACK_GAP: f32 = 4.;
const METER_NOTE_GAP: f32 = 2.;
const DIVIDER_MARGIN: f32 = 4.;
const CHEVRON_SIZE: f32 = 12.;
const OPEN_SETTINGS_GROUP: &str = "usage-open-settings-row";
const FOCUS_RING_ALPHA: f32 = 0.35;
const FOCUS_RING_WIDTH: f32 = 1.5;
const OPEN_SETTINGS_LABEL: &str = "Open usage settings";

impl PaneFlowApp {
    pub(crate) fn render_usage_capsule(
        &self,
        view: &UsageView,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let open = self.usage.bubble_open;
        let focused = self.usage.capsule_focus.is_focused(window);
        let footer_width =
            self.sidebar_width() - 2. * crate::app::sidebar_actions_menu::SIDEBAR_FOOTER_PADDING_X;
        let (value, level, percent) = match &view.capsule {
            CapsuleView::Binding {
                fraction,
                level,
                percent,
                ..
            } => (*fraction, *level, Some(percent.clone())),
            CapsuleView::NoData => (0., UsageLevel::Normal, None),
        };
        let percent = percent.filter(|_| capsule_shows_percent(footer_width));
        let ring_only = percent.is_none();
        div()
            .id("sidebar-usage-capsule")
            .debug_selector(|| "sidebar-usage-capsule".into())
            .relative()
            .flex_none()
            .h(px(SIDEBAR_FOOTER_HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.))
            .when(ring_only, |capsule| {
                capsule.w(px(SIDEBAR_FOOTER_HEIGHT)).justify_center()
            })
            .when(!ring_only, |capsule| capsule.px(px(11.)))
            .track_focus(&self.usage.capsule_focus)
            .role(Role::Button)
            .aria_label(view.capsule.accessible_name())
            .aria_expanded(open)
            .delayed_tooltip(text_tooltip(view.capsule.tooltip()))
            .cursor_default()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if open {
                    this.close_usage_bubble(window, cx);
                } else {
                    this.open_usage_bubble(window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" && event.keystroke.modifiers.shift {
                    let focus = this.sidebar_filter_input.read(cx).focus_handle.clone();
                    window.focus(&focus, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .id("footer-usage-fill")
                    .absolute()
                    .inset_0()
                    .animated_hover_element(move |button, hover| {
                        button.extend([footer_control_fill(open, hover)]);
                    }),
            )
            .child(ring(value, level, ui))
            .when(focused, |capsule| {
                capsule.child(div().absolute().inset(px(FOOTER_CONTROL_INSET)).child(
                    crate::ui_primitives::interface_style::with_rounded_shape(|| {
                        focus_ring(FOOTER_CONTROL_RADIUS, ui)
                    }),
                ))
            })
            .when_some(percent, |capsule, percent| {
                capsule.child(
                    div()
                        .font_family("Geist")
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .font_features(tabular_numerals())
                        .text_color(ui.text_color)
                        .child(percent),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_usage_bubble(
        &self,
        view: &UsageView,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::ui_primitives::interface_style::with_surface_shape(|| {
            self.render_styled_usage_bubble(view, window, cx)
        })
    }

    fn render_styled_usage_bubble(
        &self,
        view: &UsageView,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        let ink = Ink::of(ui);
        let cursor = self.usage.cursor;
        let settings_stop = view.blocks.len();
        let list_max_height = bubble_list_max_height(f32::from(window.viewport_size().height));
        let mut accounts = div()
            .id("usage-bubble-accounts")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(list_max_height))
            .overflow_y_scroll();
        for (index, block) in view.blocks.iter().enumerate() {
            if index > 0 {
                accounts = accounts.child(kit::rule(ink));
            }
            accounts = accounts.child(render_usage_account(
                index,
                block,
                cursor == Some(index),
                ink,
            ));
        }
        let inner_radius = nested_row_radius();
        let open_settings = div()
            .id("usage-open-settings")
            .group(OPEN_SETTINGS_GROUP)
            .relative()
            .flex_none()
            .h(crate::ui_primitives::action_menu::ROW_HEIGHT)
            .px(px(CONTENT_INSET))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .cursor_default()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(inner_radius)
                    .bg(ink.hover)
                    .invisible()
                    .group_hover(OPEN_SETTINGS_GROUP, |style| style.visible()),
            )
            .role(Role::Button)
            .aria_label(OPEN_SETTINGS_LABEL)
            .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.open_usage_settings(window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(kit::SIZE_MD))
                    .line_height(px(kit::LINE_MD))
                    .text_color(ink.primary)
                    .child(OPEN_SETTINGS_LABEL),
            )
            .child(
                svg()
                    .size(px(CHEVRON_SIZE))
                    .flex_none()
                    .path("icons/chevron-right.svg")
                    .text_color(ink.tertiary),
            )
            .when(cursor == Some(settings_stop), |row| {
                row.aria_active_descendant()
                    .child(nested_focus_ring(inner_radius, ui))
            });
        let header = div()
            .flex()
            .flex_row()
            .items_baseline()
            .justify_between()
            .gap(px(8.))
            .px(px(CONTENT_INSET))
            .pt(px(HEADER_TOP))
            .pb(px(HEADER_BOTTOM))
            .child(
                div()
                    .text_size(px(kit::SIZE_MD))
                    .line_height(px(kit::LINE_MD))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink.primary)
                    .child("Plan usage"),
            )
            .when_some(view.updated.clone(), |header, updated| {
                header.child(
                    kit::line(ink, updated)
                        .flex_none()
                        .whitespace_nowrap()
                        .font_features(tabular_numerals()),
                )
            });
        let fill = crate::app::constants::sidebar_menu_background(
            self.cached_config.resolved_background_style(),
            ui,
        );
        let margin = crate::app::sidebar::SIDEBAR_ROW_MARGIN_X;
        let bubble_left = (self.sidebar_width() - margin - BUBBLE_WIDTH).max(margin);
        let bubble_bottom = if crate::app::sidebar::sidebar_is_compact(self.sidebar_width()) {
            BUBBLE_BOTTOM + SIDEBAR_FOOTER_HEIGHT
        } else {
            BUBBLE_BOTTOM
        };
        let top = self.usage.bubble_top();
        let bubble = menu_surface_filled(div().id("usage-bubble"), fill, ui)
            .child(
                canvas(
                    move |bounds, _, _| top.set(Some(bounds.origin.y)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .font_family("Geist")
            .w(px(BUBBLE_WIDTH))
            .flex()
            .flex_col()
            .p(menu_padding())
            .track_focus(&self.usage.bubble_focus)
            .role(Role::Dialog)
            .aria_label("Plan usage")
            .on_key_down(cx.listener(Self::handle_usage_bubble_key))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.close_usage_bubble(window, cx);
                }),
            )
            .child(header)
            .child(accounts)
            .child(
                div()
                    .flex_none()
                    .py(px(DIVIDER_MARGIN))
                    .child(kit::rule(ink)),
            )
            .child(open_settings);
        deferred(crate::ui_primitives::menu_reveal(
            "usage-bubble-reveal",
            div()
                .absolute()
                .bottom(px(bubble_bottom))
                .left(px(bubble_left))
                .occlude()
                .child(bubble),
        ))
        .with_priority(3)
        .into_any_element()
    }
}

fn render_usage_account(index: usize, block: &AccountBlock, focused: bool, ink: Ink) -> AnyElement {
    let ui = crate::theme::active_palette();
    let heading = block.heading();
    let body = match &block.body {
        BlockBody::Message(message) => kit::line(ink, message.clone()).into_any_element(),
        BlockBody::Windows(rows) => {
            let mut meters = div().flex().flex_col().gap(px(METER_STACK_GAP));
            for (window, row) in rows.iter().enumerate() {
                meters = meters.child(render_meter(index, window, row, focused, ink));
            }
            meters.into_any_element()
        }
    };
    let title = div().truncate().child(heading.clone());
    let text = Text::new(heading.clone())
        .drawn_as(title.into_any_element())
        .line(div().pt(px(BODY_TOP)).child(body));
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(LEAD_GAP))
        .px(px(CONTENT_INSET))
        .py(px(ROW_PADDING_Y))
        .child(
            div()
                .flex_none()
                .h(px(kit::LINE_MD))
                .flex()
                .items_center()
                .child(runtime_logo(block.agent.runtime_slug(), LOGO_SIZE, ui)),
        )
        .child(text.render(ink))
        .id(("usage-account", index))
        .relative()
        .role(Role::Group)
        .aria_label(heading)
        .when(focused, |row| {
            row.aria_active_descendant()
                .child(nested_focus_ring(nested_row_radius(), ui))
        })
        .into_any_element()
}

fn nested_row_radius() -> gpui::Pixels {
    crate::ui_primitives::interface_style::frame_corner(MENU_RADIUS) - menu_padding()
}

fn nested_focus_ring(radius: gpui::Pixels, ui: ColorPalette) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .rounded(radius)
        .border(px(FOCUS_RING_WIDTH))
        .border_color(with_alpha(ui.outline_color, FOCUS_RING_ALPHA))
        .into_any_element()
}

fn render_meter(
    block: usize,
    window: usize,
    row: &WindowRow,
    focused: bool,
    ink: Ink,
) -> AnyElement {
    let meter = div()
        .id(("usage-meter", block * 4 + window))
        .font_features(tabular_numerals())
        .role(Role::Meter)
        .aria_label(format!("{} {}, {}", row.label, row.percent, row.reset))
        .delayed_tooltip(text_tooltip(row.reset.clone()))
        .child(kit::fluid_meter(
            ink,
            row.label,
            row.fraction,
            row.percent.clone(),
            MeterTone::of(row.level),
        ));
    div()
        .flex()
        .flex_col()
        .gap(px(METER_NOTE_GAP))
        .child(meter)
        .when(focused, |stack| {
            stack.child(kit::line(ink, row.reset.clone()))
        })
        .into_any_element()
}

pub(super) fn runtime_logo(slug: &str, size: f32, ui: ColorPalette) -> AnyElement {
    let Some(terminal) =
        runtime_by_slug(slug).and_then(|runtime| TerminalAgent::from_runtime_id(runtime.id))
    else {
        return div().size(px(size)).flex_none().into_any_element();
    };
    crate::pane_group::agent_round_icon(terminal, px(size), ui.background.l > 0.5)
}

pub(crate) fn focus_ring(radius: gpui::Pixels, ui: ColorPalette) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(squircle_border(
            radius,
            px(FOCUS_RING_WIDTH),
            with_alpha(ui.outline_color, FOCUS_RING_ALPHA),
        ))
        .into_any_element()
}

pub(super) fn tabular_numerals() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}
