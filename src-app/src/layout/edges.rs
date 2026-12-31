use super::tree::SplitDirection;
use gpui::{Corners, Div, Edges, Hsla, Pixels, Styled, div, px};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CardFrame {
    Floating,
    Rounded { gap: Pixels },
    Flush(Edges<bool>),
}

impl CardFrame {
    pub(crate) fn rounded(scale: f32) -> Self {
        let spacing = (6. * scale).round();
        let inset = (spacing * 0.5).round();
        Self::Rounded {
            gap: px(2. * inset / scale),
        }
    }

    pub(crate) fn panel_edges(self) -> Option<Edges<bool>> {
        match self {
            Self::Rounded { .. } => Some(grid_edges(true)),
            Self::Flush(edges) => Some(edges),
            Self::Floating => None,
        }
    }

    pub(crate) fn divider_px(self) -> f32 {
        match self {
            Self::Rounded { gap } => gap.as_f32(),
            Self::Floating | Self::Flush(_) => super::tree::DIVIDER_PX,
        }
    }

    pub(crate) fn dock_gap_px(self) -> f32 {
        match self {
            Self::Rounded { gap } => gap.as_f32(),
            Self::Floating | Self::Flush(_) => 0.,
        }
    }
}

pub(crate) fn flush_corner_radii(outer: Edges<bool>) -> Corners<Pixels> {
    let window_corners = crate::window_chrome::title_band::active()
        .map(|band| band.window_corners)
        .unwrap_or_default();
    let inside_window_corner =
        crate::app::constants::WINDOW_CORNER_RADIUS - crate::app::constants::WINDOW_BORDER_SIZE;
    let corner = |a: bool, b: bool, at_window_corner: bool| {
        if !(a && b) {
            return px(0.);
        }
        let classic = if at_window_corner {
            inside_window_corner
        } else {
            px(0.)
        };
        crate::ui_primitives::interface_style::pick(
            crate::app::constants::PANEL_CORNER_RADIUS,
            classic,
        )
    };
    Corners {
        top_left: corner(outer.top, outer.left, window_corners.top_left),
        top_right: corner(outer.top, outer.right, window_corners.top_right),
        bottom_right: corner(outer.bottom, outer.right, window_corners.bottom_right),
        bottom_left: corner(outer.bottom, outer.left, window_corners.bottom_left),
    }
}

pub(crate) fn grid_edges(right_is_outer: bool) -> Edges<bool> {
    Edges {
        top: true,
        right: right_is_outer,
        bottom: true,
        left: true,
    }
}

pub(crate) fn child_edges(
    parent: Edges<bool>,
    direction: SplitDirection,
    first: bool,
    last: bool,
) -> Edges<bool> {
    match direction {
        SplitDirection::Vertical => Edges {
            left: parent.left && first,
            right: parent.right && last,
            ..parent
        },
        SplitDirection::Horizontal => Edges {
            top: parent.top && first,
            bottom: parent.bottom && last,
            ..parent
        },
    }
}

pub(crate) fn flush_corners(div: Div, outer: Edges<bool>) -> Div {
    let radii = flush_corner_radii(outer);
    div.rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_br(radii.bottom_right)
        .rounded_bl(radii.bottom_left)
}

pub(crate) fn flush_fill(outer: Edges<bool>, color: Hsla) -> Div {
    flush_corners(div().absolute().inset_0(), outer).bg(color)
}

pub(crate) fn flush_border(outer: Edges<bool>, color: Hsla) -> Div {
    let edge_to_edge = crate::ui_primitives::interface_style::classic();
    let width = |outer: bool| {
        if outer && !edge_to_edge {
            px(1.)
        } else {
            px(0.)
        }
    };
    flush_corners(div().absolute().inset_0(), outer)
        .border_t(width(outer.top))
        .border_r(width(outer.right))
        .border_b(width(outer.bottom))
        .border_l(width(outer.left))
        .border_color(color)
}

pub(crate) fn flush_outline(outer: Edges<bool>, color: Hsla) -> Div {
    flush_corners(div().absolute().inset_0(), outer)
        .border_1()
        .border_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_panes_snap_each_half_gap_to_device_pixels() {
        for (scale, gap) in [(1., 6.), (1.25, 8.), (1.5, 10.), (2., 12.)] {
            let frame = CardFrame::rounded(scale);
            assert_eq!(frame.divider_px(), gap / scale);
            assert_eq!(frame.dock_gap_px(), gap / scale);
        }
    }

    fn all() -> Edges<bool> {
        grid_edges(true)
    }

    fn radii_under_band(
        shape: crate::ui_primitives::interface_style::Shape,
        window_corners: Option<Corners<bool>>,
        outer: Edges<bool>,
    ) -> Corners<Pixels> {
        let band =
            window_corners.map(
                |window_corners| crate::window_chrome::title_band::TitleBand {
                    holds_headers: true,
                    height: Some(40.),
                    leading_inset: 0.,
                    trailing_inset: 0.,
                    trailing_controls_left: 0.,
                    window_corners,
                },
            );
        crate::window_chrome::title_band::set(band);
        let radii =
            crate::ui_primitives::interface_style::scoped(shape, || flush_corner_radii(outer));
        crate::window_chrome::title_band::set(None);
        radii
    }

    const RIGHT_WINDOW_CORNERS: Corners<bool> = Corners {
        top_left: false,
        top_right: true,
        bottom_right: true,
        bottom_left: false,
    };

    #[test]
    fn a_classic_flush_card_rounds_only_the_corners_it_shares_with_a_rounded_window() {
        let radii = radii_under_band(
            crate::ui_primitives::interface_style::Shape::Classic,
            Some(RIGHT_WINDOW_CORNERS),
            all(),
        );
        let inside =
            crate::app::constants::WINDOW_CORNER_RADIUS - crate::app::constants::WINDOW_BORDER_SIZE;
        assert_eq!(radii.top_right, inside);
        assert_eq!(radii.bottom_right, inside);
        assert_eq!(radii.top_left, px(0.));
        assert_eq!(radii.bottom_left, px(0.));
    }

    #[test]
    fn a_classic_card_off_the_window_edge_stays_square_at_a_rounded_window_corner() {
        let left_of_the_dock = Edges {
            right: false,
            ..all()
        };
        let radii = radii_under_band(
            crate::ui_primitives::interface_style::Shape::Classic,
            Some(RIGHT_WINDOW_CORNERS),
            left_of_the_dock,
        );
        assert_eq!(radii, Corners::all(px(0.)));
    }

    #[test]
    fn a_classic_card_without_a_title_band_stays_square() {
        let radii = radii_under_band(
            crate::ui_primitives::interface_style::Shape::Classic,
            None,
            all(),
        );
        assert_eq!(radii, Corners::all(px(0.)));
    }

    #[test]
    fn the_rounded_style_keeps_the_panel_radius_whatever_the_window_corners() {
        let radii = radii_under_band(
            crate::ui_primitives::interface_style::Shape::Rounded,
            Some(RIGHT_WINDOW_CORNERS),
            all(),
        );
        assert_eq!(
            radii,
            Corners::all(crate::app::constants::PANEL_CORNER_RADIUS)
        );
    }

    #[test]
    fn an_edge_to_edge_shell_squares_the_outer_corners() {
        let corners = crate::ui_primitives::interface_style::scoped(
            crate::ui_primitives::interface_style::Shape::Classic,
            || flush_corner_radii(all()),
        );
        assert_eq!(corners, Corners::all(px(0.)));
    }

    #[test]
    fn a_row_split_hands_the_left_edge_to_the_first_child_and_the_right_to_the_last() {
        let first = child_edges(all(), SplitDirection::Vertical, true, false);
        let middle = child_edges(all(), SplitDirection::Vertical, false, false);
        let last = child_edges(all(), SplitDirection::Vertical, false, true);
        assert!(first.left && !first.right && first.top && first.bottom);
        assert!(!middle.left && !middle.right && middle.top && middle.bottom);
        assert!(!last.left && last.right && last.top && last.bottom);
    }

    #[test]
    fn a_column_split_hands_the_top_edge_to_the_first_child_and_the_bottom_to_the_last() {
        let first = child_edges(all(), SplitDirection::Horizontal, true, false);
        let last = child_edges(all(), SplitDirection::Horizontal, false, true);
        assert!(first.top && !first.bottom && first.left && first.right);
        assert!(!last.top && last.bottom && last.left && last.right);
    }

    #[test]
    fn an_inner_edge_never_becomes_outer_again_deeper_in_the_tree() {
        let right_column = child_edges(all(), SplitDirection::Vertical, false, true);
        let bottom_right = child_edges(right_column, SplitDirection::Horizontal, false, true);
        assert_eq!(
            bottom_right,
            Edges {
                top: false,
                right: true,
                bottom: true,
                left: false,
            }
        );
    }

    #[test]
    fn a_grid_beside_the_dock_has_no_outer_right_edge() {
        let edges = grid_edges(false);
        assert!(edges.top && edges.bottom && edges.left && !edges.right);
    }
}
