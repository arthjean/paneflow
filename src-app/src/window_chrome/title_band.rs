use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TitleBand {
    pub(crate) holds_headers: bool,
    pub(crate) height: Option<f32>,
    pub(crate) leading_inset: f32,
    pub(crate) trailing_inset: f32,
    pub(crate) trailing_controls_left: f32,
    pub(crate) window_corners: gpui::Corners<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenWindowEdges {
    pub(crate) top: bool,
    pub(crate) left: bool,
    pub(crate) right: bool,
    pub(crate) bottom: bool,
}

pub(crate) fn window_corners_under_the_panel(
    rounded: gpui::Corners<bool>,
    open: OpenWindowEdges,
) -> gpui::Corners<bool> {
    gpui::Corners {
        top_left: rounded.top_left && open.top && open.left,
        top_right: rounded.top_right && open.top && open.right,
        bottom_right: rounded.bottom_right && open.bottom && open.right,
        bottom_left: rounded.bottom_left && open.bottom && open.left,
    }
}

pub(crate) fn trailing_strip_top_right_radius(rounded: gpui::Corners<bool>) -> gpui::Pixels {
    if rounded.top_right {
        crate::app::constants::WINDOW_CORNER_RADIUS - crate::app::constants::WINDOW_BORDER_SIZE
    } else {
        gpui::px(0.)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeaderSlot {
    pub(crate) height: Option<f32>,
    pub(crate) leading: f32,
    pub(crate) trailing: f32,
    pub(crate) trailing_controls_left: f32,
    pub(crate) in_band: bool,
}

impl TitleBand {
    pub(crate) fn header_slot(self, outer: gpui::Edges<bool>) -> HeaderSlot {
        HeaderSlot {
            height: self.height,
            leading: if outer.top && outer.left {
                self.leading_inset
            } else {
                0.
            },
            trailing: if outer.top && outer.right {
                self.trailing_inset
            } else {
                0.
            },
            trailing_controls_left: if outer.top && outer.right {
                self.trailing_controls_left
            } else {
                0.
            },
            in_band: self.holds_headers && outer.top,
        }
    }

    pub(crate) fn floating_header_slot(
        self,
        frame: gpui::Bounds<gpui::Pixels>,
        content_width: gpui::Pixels,
        outer: gpui::Edges<bool>,
    ) -> Option<HeaderSlot> {
        let height = self
            .height
            .unwrap_or_else(crate::app::constants::pane_header_height);
        if !self.holds_headers || !outer.top || frame.top() >= gpui::px(height) {
            return None;
        }
        let covered = |inset: f32, room: gpui::Pixels| (inset - f32::from(room)).max(0.);
        let leading = if outer.left {
            covered(self.leading_inset, frame.left())
        } else {
            0.
        };
        let trailing = if outer.right {
            covered(self.trailing_inset, content_width - frame.right())
        } else {
            0.
        };
        Some(HeaderSlot {
            height: None,
            leading,
            trailing,
            trailing_controls_left: if trailing > 0. {
                self.trailing_controls_left
            } else {
                0.
            },
            in_band: false,
        })
    }
}

thread_local! {
    static ACTIVE: Cell<Option<TitleBand>> = const { Cell::new(None) };
}

pub(crate) fn set(band: Option<TitleBand>) -> bool {
    ACTIVE.replace(band) != band
}

pub(crate) fn active() -> Option<TitleBand> {
    ACTIVE.get()
}

pub(crate) fn leading_inset(reserved_until: f32, content_left: f32) -> f32 {
    if reserved_until <= 0. {
        return 0.;
    }
    (reserved_until - content_left).max(0.)
}

pub(crate) fn trailing_inset(reserved_from: f32, content_right: f32) -> f32 {
    if reserved_from <= 0. {
        return 0.;
    }
    (content_right - reserved_from + CONTROL_GAP).max(0.)
}

pub(crate) fn actions_trailing_inset(
    controls_left: f32,
    bar_right: f32,
    action_size: f32,
    action_gap: f32,
) -> f32 {
    if controls_left <= 0. || bar_right <= 0. {
        return 0.;
    }
    let toggle_center = controls_left + crate::app::constants::HEADER_BUTTON_WIDTH / 2.;
    let last_action_center = toggle_center - (action_size + action_gap);
    (bar_right - last_action_center - action_size / 2.).max(0.)
}

pub(crate) fn band_trailing_inset(
    reserved_from: f32,
    content_right: f32,
    dock_left: Option<f32>,
) -> f32 {
    let panes_right = dock_left.map_or(content_right, |left| left.min(content_right));
    trailing_inset(reserved_from, panes_right)
}

const CONTROL_GAP: f32 = 8.;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_clear_of_the_window_controls_reserves_nothing() {
        assert_eq!(leading_inset(120., 280.), 0.);
        assert_eq!(trailing_inset(1700., 1300.), 0.);
    }

    #[test]
    fn content_under_the_window_controls_starts_where_they_end() {
        assert_eq!(leading_inset(120., 6.), 114.);
        assert_eq!(trailing_inset(1700., 1849.), 157.);
    }

    #[test]
    fn only_a_header_in_the_top_row_makes_room_for_the_window_controls() {
        let band = TitleBand {
            holds_headers: true,
            height: Some(40.),
            leading_inset: 128.,
            trailing_inset: 157.,
            trailing_controls_left: 0.,
            window_corners: gpui::Corners::default(),
        };
        let top_left = band.header_slot(gpui::Edges {
            top: true,
            right: false,
            bottom: false,
            left: true,
        });
        assert_eq!(
            top_left,
            HeaderSlot {
                height: Some(40.),
                leading: 128.,
                trailing: 0.,
                trailing_controls_left: 0.,
                in_band: true
            }
        );
        let bottom_right = band.header_slot(gpui::Edges {
            top: false,
            right: true,
            bottom: true,
            left: false,
        });
        assert_eq!(
            bottom_right,
            HeaderSlot {
                height: Some(40.),
                leading: 0.,
                trailing: 0.,
                trailing_controls_left: 0.,
                in_band: false
            }
        );
    }

    #[test]
    fn a_floating_header_clears_only_the_window_controls_it_slides_under() {
        let band = TitleBand {
            holds_headers: true,
            height: Some(40.),
            leading_inset: 128.,
            trailing_inset: 157.,
            trailing_controls_left: 1700.,
            window_corners: gpui::Corners::default(),
        };
        let everywhere = gpui::Edges::all(true);
        let slot = |left: f32, top: f32, outer: gpui::Edges<bool>| {
            band.floating_header_slot(
                gpui::Bounds {
                    origin: gpui::point(gpui::px(left), gpui::px(top)),
                    size: gpui::size(gpui::px(400.), gpui::px(300.)),
                },
                gpui::px(1000.),
                outer,
            )
        };
        let insets = |slot: Option<HeaderSlot>| slot.map(|slot| (slot.leading, slot.trailing));
        assert_eq!(insets(slot(600., 0., everywhere)), Some((0., 157.)));
        assert_eq!(insets(slot(500., 20., everywhere)), Some((0., 57.)));
        assert_eq!(insets(slot(300., 0., everywhere)), Some((0., 0.)));
        assert_eq!(insets(slot(28., 0., everywhere)), Some((100., 0.)));
        assert_eq!(slot(600., 40., everywhere), None);
        let left_pane = gpui::Edges {
            right: false,
            ..everywhere
        };
        assert_eq!(insets(slot(600., 0., left_pane)), Some((0., 0.)));
    }

    #[test]
    fn a_dock_narrower_than_the_window_controls_leaves_the_panes_clear_of_them() {
        assert_eq!(band_trailing_inset(1700., 1849., Some(1800.)), 108.);
    }

    #[test]
    fn a_dock_column_that_covers_the_window_controls_reserves_nothing() {
        assert_eq!(band_trailing_inset(1700., 1849., Some(1300.)), 0.);
    }

    #[test]
    fn unmeasured_controls_reserve_nothing() {
        assert_eq!(leading_inset(0., 0.), 0.);
        assert_eq!(trailing_inset(0., 1849.), 0.);
    }

    const ROUNDED: gpui::Corners<bool> = gpui::Corners {
        top_left: true,
        top_right: true,
        bottom_right: true,
        bottom_left: true,
    };

    #[test]
    fn the_panel_reaches_the_right_window_corners_beside_a_primary_sidebar() {
        let corners = window_corners_under_the_panel(
            ROUNDED,
            OpenWindowEdges {
                top: true,
                left: false,
                right: true,
                bottom: true,
            },
        );
        assert!(corners.top_right && corners.bottom_right);
        assert!(!corners.top_left && !corners.bottom_left);
    }

    #[test]
    fn a_side_rail_or_a_title_bar_row_keeps_the_panel_off_those_window_corners() {
        let corners = window_corners_under_the_panel(
            ROUNDED,
            OpenWindowEdges {
                top: false,
                left: true,
                right: false,
                bottom: true,
            },
        );
        assert!(!corners.top_left && !corners.top_right && !corners.bottom_right);
        assert!(corners.bottom_left);
    }

    #[test]
    fn a_square_window_corner_is_never_reached() {
        let tiled_right = gpui::Corners {
            top_right: false,
            bottom_right: false,
            ..ROUNDED
        };
        let corners = window_corners_under_the_panel(
            tiled_right,
            OpenWindowEdges {
                top: true,
                left: true,
                right: true,
                bottom: true,
            },
        );
        assert!(corners.top_left && corners.bottom_left);
        assert!(!corners.top_right && !corners.bottom_right);
    }

    #[test]
    fn a_strip_at_the_end_of_the_title_band_follows_the_top_right_window_corner() {
        assert_eq!(
            trailing_strip_top_right_radius(ROUNDED),
            crate::app::constants::WINDOW_CORNER_RADIUS - crate::app::constants::WINDOW_BORDER_SIZE
        );
        let tiled_right = gpui::Corners {
            top_right: false,
            bottom_right: false,
            ..ROUNDED
        };
        assert_eq!(trailing_strip_top_right_radius(tiled_right), gpui::px(0.));
        assert_eq!(
            trailing_strip_top_right_radius(gpui::Corners::default()),
            gpui::px(0.)
        );
    }
}
