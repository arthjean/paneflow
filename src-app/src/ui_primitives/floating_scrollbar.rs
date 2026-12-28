use gpui::{Bounds, Hsla, ScrollHandle, Styled, canvas, prelude::*, px};

use crate::widgets::scrollbar::geometry::{
    PADDING as THUMB_EDGE_INSET, RADIUS as THUMB_RADIUS, VERTICAL_MIN as THUMB_MIN_HEIGHT,
    WIDTH as THUMB_WIDTH,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ThumbSpan {
    pub(crate) top: f32,
    pub(crate) height: f32,
}

pub(crate) fn thumb_span(viewport: f32, max_offset: f32, offset: f32) -> Option<ThumbSpan> {
    let track = viewport - 2. * THUMB_EDGE_INSET;
    if max_offset < 1. || track <= 0. {
        return None;
    }
    let height = (track * viewport / (viewport + max_offset))
        .max(THUMB_MIN_HEIGHT)
        .min(track);
    let progress = (offset / max_offset).clamp(0., 1.);
    Some(ThumbSpan {
        top: THUMB_EDGE_INSET + (track - height) * progress,
        height,
    })
}

pub(crate) fn floating_scrollbar(scroll: ScrollHandle, color: Hsla) -> impl IntoElement {
    canvas(
        move |bounds, _, _| {
            thumb_span(
                f32::from(bounds.size.height),
                f32::from(scroll.max_offset().y),
                f32::from(-scroll.offset().y),
            )
        },
        move |bounds, span, window, _| {
            let Some(span) = span else {
                return;
            };
            let thumb = Bounds {
                origin: gpui::point(
                    bounds.right() - px(THUMB_EDGE_INSET + THUMB_WIDTH),
                    bounds.top() + px(span.top),
                ),
                size: gpui::size(px(THUMB_WIDTH), px(span.height)),
            };
            window.paint_quad(gpui::fill(thumb, color).corner_radii(px(THUMB_RADIUS)));
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_fits_shows_no_thumb() {
        assert_eq!(thumb_span(400., 0., 0.), None);
    }

    #[test]
    fn the_thumb_spans_the_visible_share_between_four_pixel_insets() {
        let top = thumb_span(408., 408., 0.).expect("a thumb");
        assert_eq!(
            top,
            ThumbSpan {
                top: 4.,
                height: 200.
            }
        );
        let bottom = thumb_span(408., 408., 408.).expect("a thumb");
        assert_eq!(bottom.top + bottom.height, 404.);
    }

    #[test]
    fn a_long_list_keeps_a_thumb_of_the_minimum_height() {
        let span = thumb_span(208., 100_000., 0.).expect("a thumb");
        assert_eq!(span.height, THUMB_MIN_HEIGHT);
    }
}
