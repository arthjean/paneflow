use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    BoxShadow, CursorStyle, Div, ElementId, FontWeight, HighlightStyle, InteractiveElement,
    MouseButton, ParentElement, Pixels, SharedString, Size, Stateful, Styled, StyledText, div, px,
};

use super::quick_pick::{PickOption, expose_option};
use super::squircle::{squircle_border, squircle_fill, squircle_fill_beneath_border};
use super::{FilterFieldShape, FilterFieldStyle};
use crate::settings::components::{select_menu_surface, with_alpha};
use crate::theme::ColorPalette;

pub(crate) const ROW_HEIGHT: f32 = 28.;
pub(crate) const ROW_INSET: f32 = 10.;
pub(crate) const FIELD_HEIGHT: f32 = 30.;
pub(crate) const FIELD_MARGIN: f32 = 4.;
pub(crate) const GLYPH_GAP: f32 = 8.;
pub(crate) const GLYPH_SIZE: f32 = 13.;
pub(crate) const LIST_PADDING: f32 = 4.;
pub(crate) const CHROME_HEIGHT: f32 = FIELD_HEIGHT + 2. * FIELD_MARGIN + LIST_PADDING;
pub(crate) const PAGE: usize = 10;

pub(crate) const TEXT_SIZE: f32 = 13.;
pub(crate) const LINE_HEIGHT: f32 = 18.;
pub(crate) const PANEL_RADIUS: Pixels = px(10.);
const PANEL_BORDER: Pixels = px(1.);
pub(crate) const ROW_RADIUS: Pixels = px(6.);
pub(crate) const SELECTED_ALPHA: f32 = 0.12;
const SHADOW_OFFSET: Pixels = px(6.);
const SHADOW_BLUR: Pixels = px(18.);
const SHADOW_ALPHA: f32 = 0.3;

pub(crate) fn field_style() -> FilterFieldStyle {
    FilterFieldStyle {
        shape: FilterFieldShape::Well(ROW_RADIUS),
        glyph_size: px(GLYPH_SIZE),
        height: px(FIELD_HEIGHT),
        padding: px(ROW_INSET),
        text_size: px(TEXT_SIZE),
        ..FilterFieldStyle::palette()
    }
}

pub(crate) fn whole_rows(room: Pixels, most: usize) -> usize {
    let rows = ((room - px(CHROME_HEIGHT)) / px(ROW_HEIGHT)).floor();
    (rows.max(1.) as usize).min(most)
}

pub(crate) fn width_within(width: f32, viewport: Size<Pixels>, margin: f32) -> Pixels {
    px(width).min(viewport.width - px(2. * margin))
}

pub(crate) fn panel(id: &'static str, width: Pixels, ui: ColorPalette) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w(width)
        .flex()
        .flex_col()
        .rounded(PANEL_RADIUS)
        .shadow(vec![
            BoxShadow::new(px(0.), SHADOW_OFFSET, gpui::black().opacity(SHADOW_ALPHA))
                .blur_radius(SHADOW_BLUR),
        ])
        .text_size(px(TEXT_SIZE))
        .line_height(px(LINE_HEIGHT))
        .cursor(CursorStyle::Arrow)
        .occlude()
        .child(squircle_fill_beneath_border(
            PANEL_RADIUS,
            select_menu_surface(ui),
            PANEL_BORDER,
            ui.divider_color,
        ))
        .child(squircle_border(
            PANEL_RADIUS,
            PANEL_BORDER,
            ui.divider_color,
        ))
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

pub(crate) fn row(id: impl Into<ElementId>, option: PickOption, ui: ColorPalette) -> Stateful<Div> {
    let selected = option.selected;
    expose_option(div().id(id), option)
        .relative()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_INSET))
        .flex()
        .items_center()
        .gap(px(GLYPH_GAP))
        .cursor(CursorStyle::Arrow)
        .when(selected, |element| {
            element.child(squircle_fill(
                ROW_RADIUS,
                with_alpha(ui.overlay_tint_color, SELECTED_ALPHA),
            ))
        })
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
}

pub(crate) fn label(
    text: impl Into<SharedString>,
    highlights: &[Range<usize>],
    ui: ColorPalette,
) -> Div {
    let resting = if highlights.is_empty() {
        ui.text_color
    } else {
        ui.text_muted_color
    };
    let text = StyledText::new(text.into()).with_highlights(highlights.iter().map(|range| {
        (
            range.clone(),
            HighlightStyle {
                color: Some(ui.text_color),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            },
        )
    }));
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .overflow_x_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(resting)
        .child(text)
}

pub(crate) fn notice(
    id: &'static str,
    text: impl Into<SharedString>,
    ui: ColorPalette,
) -> Stateful<Div> {
    use gpui::StatefulInteractiveElement as _;

    let text: SharedString = text.into();
    div()
        .id(id)
        .role(gpui::Role::Label)
        .aria_label(text.clone())
        .h(px(ROW_HEIGHT))
        .px(px(ROW_INSET))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .overflow_x_hidden()
        .text_color(ui.text_muted_color)
        .child(text)
}
