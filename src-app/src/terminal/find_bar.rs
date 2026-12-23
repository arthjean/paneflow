use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, BoxShadow, Context, CursorStyle, Div, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Stateful, StatefulInteractiveElement, Styled, div, px, svg,
};

use super::TerminalView;
use crate::theme::ColorPalette;
use crate::ui_primitives::compact_pick::{GLYPH_SIZE, LINE_HEIGHT, TEXT_SIZE};
use crate::ui_primitives::squircle::{squircle_border, squircle_fill_beneath_border};
use crate::ui_primitives::{
    AccessibleControlExt, TooltipDelayExt, icon_button_frame, text_tooltip,
};

const WIDTH: Pixels = px(320.);
const HEIGHT: Pixels = px(36.);
const RADIUS: Pixels = px(8.);
const BORDER: Pixels = px(1.);
const INSET_TOP: Pixels = px(10.);
const INSET_SIDE: Pixels = px(16.);
const PADDING_LEFT: Pixels = px(12.);
const PADDING_RIGHT: Pixels = px(6.);
const GAP: Pixels = px(4.);
const DIVIDER_HEIGHT: Pixels = px(18.);
const BUTTON_SIZE: Pixels = px(24.);
const FIELD_MIN_WIDTH: Pixels = px(48.);
const COUNT_TEXT_SIZE: Pixels = px(12.);
const DISABLED_ALPHA: f32 = 0.45;
const SHADOW_OFFSET: Pixels = px(4.);
const SHADOW_BLUR: Pixels = px(12.);
const SHADOW_ALPHA: f32 = 0.5;

pub(super) struct FindBarParts {
    pub(super) input: AnyElement,
    pub(super) count: Option<AnyElement>,
    pub(super) buttons: [AnyElement; 3],
}

pub(super) fn find_bar_shell(parts: FindBarParts, ui: ColorPalette) -> Stateful<Div> {
    div()
        .id("find-bar")
        .relative()
        .occlude()
        .cursor(CursorStyle::Arrow)
        .flex()
        .items_center()
        .gap(GAP)
        .w(WIDTH)
        .min_w_0()
        .flex_shrink_1()
        .h(HEIGHT)
        .pl(PADDING_LEFT)
        .pr(PADDING_RIGHT)
        .rounded(RADIUS)
        .shadow(vec![
            BoxShadow::new(px(0.), SHADOW_OFFSET, gpui::black().opacity(SHADOW_ALPHA))
                .blur_radius(SHADOW_BLUR),
        ])
        .text_size(px(TEXT_SIZE))
        .line_height(px(LINE_HEIGHT))
        .text_color(ui.text_color)
        .child(squircle_fill_beneath_border(
            RADIUS,
            ui.surface_color,
            BORDER,
            ui.divider_color,
        ))
        .child(squircle_border(RADIUS, BORDER, ui.divider_color))
        .child(
            svg()
                .path("icons/tool_search.svg")
                .size(px(GLYPH_SIZE))
                .flex_none()
                .text_color(ui.text_muted_color),
        )
        .child(
            div()
                .key_context("SearchField")
                .flex_1()
                .min_w(FIELD_MIN_WIDTH)
                .child(parts.input),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(GAP)
                .h(BUTTON_SIZE)
                .min_w_0()
                .flex_shrink_1()
                .overflow_hidden()
                .child(div().flex_none().w_0().h(BUTTON_SIZE))
                .children(parts.count)
                .child(
                    div()
                        .flex_none()
                        .mx(GAP)
                        .w(px(1.))
                        .h(DIVIDER_HEIGHT)
                        .bg(ui.divider_color),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(GAP)
                .children(parts.buttons),
        )
}

pub(super) fn find_bar_placement(bar: impl IntoElement) -> AnyElement {
    div()
        .absolute()
        .top(INSET_TOP)
        .left(INSET_SIDE)
        .right(INSET_SIDE)
        .flex()
        .justify_end()
        .child(bar)
        .into_any_element()
}

fn find_button(
    id: &'static str,
    label: &'static str,
    keys: &'static str,
    icon: &'static str,
    enabled: bool,
    ui: ColorPalette,
) -> Stateful<Div> {
    icon_button_frame(
        div().id(id).role(gpui::Role::Button).aria_label(label),
        gpui::size(BUTTON_SIZE, BUTTON_SIZE),
        crate::app::constants::icon_button_background(),
        false,
    )
    .cursor(CursorStyle::Arrow)
    .when(!enabled, |button| button.opacity(DISABLED_ALPHA))
    .delayed_tooltip(text_tooltip(format!("{label} ({keys})")))
    .child(
        svg()
            .path(icon)
            .size(px(GLYPH_SIZE))
            .flex_none()
            .text_color(ui.text_muted_color),
    )
}

impl TerminalView {
    pub(super) fn search_count_text(&self) -> Option<String> {
        if self.search_query.is_empty() {
            return None;
        }
        Some(if self.search_error.is_some() {
            "Search failed".to_owned()
        } else {
            format!("{}/{}", self.search_position(), self.search_match_count())
        })
    }

    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let found = self.search_match_count() > 0;
        let count = self.search_count_text().map(|text| {
            div()
                .id("find-count")
                .flex_none()
                .text_size(COUNT_TEXT_SIZE)
                .text_color(if self.search_error.is_some() {
                    ui.danger_color
                } else {
                    ui.text_muted_color
                })
                .child(text)
                .into_any_element()
        });
        let older = find_button(
            "find-older",
            "Previous Match",
            "Enter",
            "icons/chevron_up.svg",
            found,
            ui,
        )
        .on_pointer_press(cx.listener(|this, _, window, cx| {
            this.focus_search_field(window, cx);
            this.search_older(cx);
        }));
        let newer = find_button(
            "find-newer",
            "Next Match",
            "Shift+Enter",
            "icons/chevron_down.svg",
            found,
            ui,
        )
        .on_pointer_press(cx.listener(|this, _, window, cx| {
            this.focus_search_field(window, cx);
            this.search_newer(cx);
        }));
        let close = find_button("find-close", "Close", "Escape", "icons/close.svg", true, ui)
            .on_pointer_press(cx.listener(|this, _, window, cx| this.close_search(window, cx)));

        let bar = find_bar_shell(
            FindBarParts {
                input: self.search_input.clone().into_any_element(),
                count,
                buttons: [
                    older.into_any_element(),
                    newer.into_any_element(),
                    close.into_any_element(),
                ],
            },
            ui,
        )
        .role(gpui::Role::Search)
        .aria_label("Find")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_search_field(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }),
        );
        find_bar_placement(bar)
    }
}
