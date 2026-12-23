use gpui::{Bounds, Edges, Pixels, Point, Size, point, px, size};
use paneflow_config::schema::TaskbarCorner;
use paneflow_layout::{Bounds as Share, Direction};

const WIDTH_SHARE: f32 = 0.55;
const HEIGHT_SHARE: f32 = 0.60;
const SMALLEST_SHARE: f32 = 0.01;
const CASCADE_STEP: f32 = 28.;
const CASCADE_TRIES: usize = 16;
const SAME_ORIGIN: f32 = 0.002;
const SETTLED: f32 = 0.001;
const SNAP: f32 = 10.;
const MIN_WIDTH: f32 = 240.;
const MIN_HEIGHT: f32 = 150.;

pub(super) const EDGE_GRIP: f32 = 6.;
pub(super) const CORNER_GRIP: f32 = 14.;

pub(super) const CAPSULE_HEIGHT: f32 = 36.;
const CAPSULE_GAP: f32 = 8.;
const CAPSULE_MIN_WIDTH: f32 = 88.;
const CAPSULE_MAX_WIDTH: f32 = 200.;
const TASKBAR_MARGIN: f32 = 12.;

fn whole(content: Size<Pixels>) -> (f32, f32) {
    (
        content.width.as_f32().max(1.),
        content.height.as_f32().max(1.),
    )
}

pub(super) fn frame_of(share: Share, content: Size<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: point(content.width * share.x, content.height * share.y),
        size: size(content.width * share.width, content.height * share.height),
    }
}

pub(super) fn share_of(frame: Bounds<Pixels>, content: Size<Pixels>) -> Share {
    let (width, height) = whole(content);
    inside(Share {
        x: frame.origin.x.as_f32() / width,
        y: frame.origin.y.as_f32() / height,
        width: frame.size.width.as_f32() / width,
        height: frame.size.height.as_f32() / height,
    })
}

fn inside(share: Share) -> Share {
    let width = share.width.clamp(SMALLEST_SHARE, 1.);
    let height = share.height.clamp(SMALLEST_SHARE, 1.);
    Share {
        x: share.x.clamp(0., 1. - width),
        y: share.y.clamp(0., 1. - height),
        width,
        height,
    }
}

pub(super) fn same_place(a: Share, b: Share) -> bool {
    (a.x - b.x).abs() <= SETTLED
        && (a.y - b.y).abs() <= SETTLED
        && (a.width - b.width).abs() <= SETTLED
        && (a.height - b.height).abs() <= SETTLED
}

pub(super) fn floated(
    pane: Bounds<Pixels>,
    content: Size<Pixels>,
    taken: impl Iterator<Item = Share>,
) -> Share {
    let (whole_width, whole_height) = whole(content);
    let center = pane.center();
    let width = (pane.size.width.as_f32() / whole_width).min(WIDTH_SHARE);
    let height = (pane.size.height.as_f32() / whole_height).min(HEIGHT_SHARE);
    let mut share = inside(Share {
        x: center.x.as_f32() / whole_width - width / 2.,
        y: center.y.as_f32() / whole_height - height / 2.,
        width,
        height,
    });
    let taken: Vec<Share> = taken.collect();
    for _ in 0..CASCADE_TRIES {
        let covers_another = taken.iter().any(|other| {
            (other.x - share.x).abs() <= SAME_ORIGIN && (other.y - share.y).abs() <= SAME_ORIGIN
        });
        if !covers_another {
            break;
        }
        share = inside(Share {
            x: share.x + CASCADE_STEP / whole_width,
            y: share.y + CASCADE_STEP / whole_height,
            ..share
        });
    }
    share
}

pub(super) fn dock_anchor<T>(
    floating: Bounds<Pixels>,
    tiled: &[(T, Bounds<Pixels>)],
) -> Option<(&T, Direction)> {
    let overlap = |frame: &Bounds<Pixels>| {
        let shared = frame.intersect(&floating).size;
        shared.width.as_f32().max(0.) * shared.height.as_f32().max(0.)
    };
    let mut best: Option<(&(T, Bounds<Pixels>), f32)> = None;
    for candidate in tiled {
        let area = overlap(&candidate.1);
        if best.is_none_or(|(_, known)| area > known) {
            best = Some((candidate, area));
        }
    }
    best.map(|((anchor, frame), _)| {
        let direction = if frame.size.width >= frame.size.height {
            Direction::Vertical
        } else {
            Direction::Horizontal
        };
        (anchor, direction)
    })
}

fn snapped(at: f32, free: f32) -> f32 {
    let free = free.max(0.);
    let at = at.clamp(0., free);
    let reach = SNAP.min(free / 2.);
    if at <= reach {
        0.
    } else if free - at <= reach {
        free
    } else {
        at
    }
}

pub(super) fn moved(
    start: Bounds<Pixels>,
    by: Point<Pixels>,
    content: Size<Pixels>,
) -> Bounds<Pixels> {
    Bounds {
        origin: point(
            px(snapped(
                (start.origin.x + by.x).as_f32(),
                (content.width - start.size.width).as_f32(),
            )),
            px(snapped(
                (start.origin.y + by.y).as_f32(),
                (content.height - start.size.height).as_f32(),
            )),
        ),
        size: start.size,
    }
}

fn resized_axis(
    start: (f32, f32),
    grips: (bool, bool),
    by: f32,
    whole: f32,
    smallest: f32,
) -> (f32, f32) {
    let (mut near, mut far) = (start.0, start.0 + start.1);
    let smallest = smallest.min(start.1);
    if grips.0 {
        near = (near + by).clamp(0., (far - smallest).max(0.));
        if near <= SNAP {
            near = 0.;
        }
    } else if grips.1 {
        far = (far + by).clamp((near + smallest).min(whole), whole);
        if whole - far <= SNAP {
            far = whole;
        }
    }
    (near, far - near)
}

pub(super) fn resized(
    start: Bounds<Pixels>,
    grips: Edges<bool>,
    by: Point<Pixels>,
    content: Size<Pixels>,
) -> Bounds<Pixels> {
    let (x, width) = resized_axis(
        (start.origin.x.as_f32(), start.size.width.as_f32()),
        (grips.left, grips.right),
        by.x.as_f32(),
        content.width.as_f32(),
        MIN_WIDTH,
    );
    let (y, height) = resized_axis(
        (start.origin.y.as_f32(), start.size.height.as_f32()),
        (grips.top, grips.bottom),
        by.y.as_f32(),
        content.height.as_f32(),
        MIN_HEIGHT,
    );
    Bounds {
        origin: point(px(x), px(y)),
        size: size(px(width), px(height)),
    }
}

pub(super) fn taskbar_slots(
    content: Size<Pixels>,
    count: usize,
    corner: TaskbarCorner,
    header_above: Option<f32>,
) -> Vec<Bounds<Pixels>> {
    if count == 0 {
        return Vec::new();
    }
    let (whole_width, whole_height) = whole(content);
    let available = (whole_width - 2. * TASKBAR_MARGIN).max(1.);
    let columns = ((available + CAPSULE_GAP) / (CAPSULE_MIN_WIDTH + CAPSULE_GAP))
        .floor()
        .clamp(1., count as f32);
    let shared = (available - (columns - 1.) * CAPSULE_GAP) / columns;
    let width = shared
        .max(CAPSULE_MIN_WIDTH.min(available))
        .min(CAPSULE_MAX_WIDTH);
    let columns = columns as usize;
    let rows = count.div_ceil(columns);
    let row_step = if rows > 1 {
        let room = (whole_height - 2. * TASKBAR_MARGIN - CAPSULE_HEIGHT).max(0.);
        (CAPSULE_HEIGHT + CAPSULE_GAP).min(room / (rows - 1) as f32)
    } else {
        0.
    };
    let top = header_above.map_or(TASKBAR_MARGIN, |header| header + CAPSULE_GAP);
    (0..count)
        .map(|index| {
            let inward_x = TASKBAR_MARGIN + (index % columns) as f32 * (width + CAPSULE_GAP);
            let inward_y = (index / columns) as f32 * row_step;
            let x = if corner.is_right() {
                whole_width - inward_x - width
            } else {
                inward_x
            };
            let y = if corner.is_bottom() {
                whole_height - TASKBAR_MARGIN - CAPSULE_HEIGHT - inward_y
            } else {
                top + inward_y
            };
            Bounds {
                origin: point(px(x), px(y)),
                size: size(px(width), px(CAPSULE_HEIGHT)),
            }
        })
        .collect()
}

pub(super) fn corner_at(at: Point<Pixels>, content: Size<Pixels>) -> TaskbarCorner {
    TaskbarCorner::at(at.x >= content.width / 2., at.y >= content.height / 2.)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: Size<Pixels> = Size {
        width: px(1000.),
        height: px(600.),
    };

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
    }

    fn near(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
        (a.origin.x - b.origin.x).abs() < px(0.01)
            && (a.origin.y - b.origin.y).abs() < px(0.01)
            && (a.size.width - b.size.width).abs() < px(0.01)
            && (a.size.height - b.size.height).abs() < px(0.01)
    }

    #[test]
    fn a_floated_pane_keeps_its_center_and_is_capped_at_a_share_of_the_tab() {
        let small = floated(frame(100., 100., 200., 200.), CONTENT, [].into_iter());
        assert!(near(
            frame_of(small, CONTENT),
            frame(100., 100., 200., 200.)
        ));
        let whole = floated(frame(0., 0., 1000., 600.), CONTENT, [].into_iter());
        assert!(near(
            frame_of(whole, CONTENT),
            frame(225., 120., 550., 360.)
        ));
        let left_half = floated(frame(0., 0., 500., 600.), CONTENT, [].into_iter());
        assert!(near(
            frame_of(left_half, CONTENT),
            frame(0., 120., 500., 360.)
        ));
    }

    #[test]
    fn a_floated_pane_steps_off_the_windows_already_at_its_origin() {
        let pane = frame(0., 0., 1000., 600.);
        let first = floated(pane, CONTENT, [].into_iter());
        let second = floated(pane, CONTENT, [first].into_iter());
        let third = floated(pane, CONTENT, [first, second].into_iter());
        assert!(near(
            frame_of(second, CONTENT),
            frame(253., 148., 550., 360.)
        ));
        assert!(near(
            frame_of(third, CONTENT),
            frame(281., 176., 550., 360.)
        ));
    }

    #[test]
    fn docking_lands_beside_the_tiled_pane_the_window_covers_most() {
        let tiled = [
            ("left", frame(0., 0., 496., 600.)),
            ("right", frame(504., 0., 496., 300.)),
        ];
        assert_eq!(
            dock_anchor(frame(300., 100., 500., 200.), &tiled),
            Some((&"right", Direction::Vertical))
        );
        assert_eq!(
            dock_anchor(frame(100., 100., 500., 200.), &tiled),
            Some((&"left", Direction::Horizontal))
        );
        assert_eq!(
            dock_anchor(frame(600., 400., 100., 100.), &tiled),
            Some((&"left", Direction::Horizontal)),
            "a window over no tiled pane still docks"
        );
        assert_eq!(dock_anchor::<()>(frame(0., 0., 1., 1.), &[]), None);
    }

    #[test]
    fn a_moved_window_keeps_its_size_stays_inside_and_snaps_to_the_edges() {
        let start = frame(200., 100., 400., 300.);
        assert_eq!(
            moved(start, point(px(50.), px(20.)), CONTENT),
            frame(250., 120., 400., 300.)
        );
        assert_eq!(
            moved(start, point(px(-192.), px(-95.)), CONTENT),
            frame(0., 0., 400., 300.)
        );
        assert_eq!(
            moved(start, point(px(900.), px(192.)), CONTENT),
            frame(600., 300., 400., 300.)
        );
        let almost_full = frame(4., 0., 992., 600.);
        assert_eq!(
            moved(almost_full, point(px(-1.), px(0.)), CONTENT).origin.x,
            px(0.)
        );
    }

    #[test]
    fn a_resized_window_moves_only_the_gripped_edges() {
        let start = frame(200., 100., 400., 300.);
        let right = Edges {
            right: true,
            ..Edges::default()
        };
        assert_eq!(
            resized(start, right, point(px(50.), px(50.)), CONTENT),
            frame(200., 100., 450., 300.)
        );
        assert_eq!(
            resized(start, right, point(px(-900.), px(0.)), CONTENT),
            frame(200., 100., 240., 300.)
        );
        assert_eq!(
            resized(start, right, point(px(393.), px(0.)), CONTENT),
            frame(200., 100., 800., 300.)
        );
        let top_left = Edges {
            top: true,
            left: true,
            ..Edges::default()
        };
        assert_eq!(
            resized(start, top_left, point(px(-50.), px(-95.)), CONTENT),
            frame(150., 0., 450., 400.)
        );
        assert_eq!(
            resized(start, top_left, point(px(900.), px(900.)), CONTENT),
            frame(360., 250., 240., 150.)
        );
    }

    #[test]
    fn minimized_windows_line_up_from_their_corner_and_wrap() {
        let slots = taskbar_slots(CONTENT, 2, TaskbarCorner::BottomRight, None);
        assert_eq!(slots[0], frame(788., 552., 200., 36.));
        assert_eq!(slots[1], frame(580., 552., 200., 36.));
        let slots = taskbar_slots(CONTENT, 1, TaskbarCorner::TopLeft, Some(38.));
        assert_eq!(slots[0], frame(12., 46., 200., 36.));
        let narrow = size(px(220.), px(600.));
        let slots = taskbar_slots(narrow, 3, TaskbarCorner::BottomLeft, None);
        assert_eq!(slots[0], frame(12., 552., 94., 36.));
        assert_eq!(slots[1], frame(114., 552., 94., 36.));
        assert_eq!(slots[2], frame(12., 508., 94., 36.));
    }

    #[test]
    fn a_dropped_taskbar_takes_the_corner_of_its_quadrant() {
        assert_eq!(
            corner_at(point(px(100.), px(100.)), CONTENT),
            TaskbarCorner::TopLeft
        );
        assert_eq!(
            corner_at(point(px(900.), px(100.)), CONTENT),
            TaskbarCorner::TopRight
        );
        assert_eq!(
            corner_at(point(px(100.), px(500.)), CONTENT),
            TaskbarCorner::BottomLeft
        );
        assert_eq!(
            corner_at(point(px(900.), px(500.)), CONTENT),
            TaskbarCorner::BottomRight
        );
    }
}
