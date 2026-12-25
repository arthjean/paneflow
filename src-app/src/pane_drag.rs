use gpui::{
    Context, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px,
    svg,
};

use crate::agent_sessions::SessionAgent;

const DRAG_ICON_SIZE: f32 = 12.;

pub struct SessionDrag {
    pub agent: SessionAgent,
    pub session_id: String,
    pub cwd: String,
    pub title: SharedString,
}

#[derive(Clone)]
pub struct PaneDrag {
    pub pane_id: u64,
}

pub struct PaneDragCarrier;

impl Render for PaneDragCarrier {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

#[derive(Clone)]
pub struct SurfaceDrag {
    pub pane_id: u64,
    pub surface_id: u64,
    pub title: SharedString,
    pub icon: SharedString,
}

pub enum DragIcon {
    Path(SharedString),
    Agent(crate::agent_launcher::TerminalAgent),
}

pub struct DragPreview {
    pub title: SharedString,
    pub icon: DragIcon,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let icon = match &self.icon {
            DragIcon::Path(path) => svg()
                .size(px(DRAG_ICON_SIZE))
                .flex_none()
                .path(path.clone())
                .text_color(ui.text_muted_color)
                .into_any_element(),
            DragIcon::Agent(agent) => crate::pane_group::agent_round_icon(
                *agent,
                px(DRAG_ICON_SIZE),
                ui.background.l > 0.5,
            ),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(ui.chrome_color)
            .border_1()
            .border_color(ui.divider_color)
            .shadow_lg()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ui.text_color)
            .child(icon)
            .child(self.title.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEdge {
    Up,
    Down,
    Left,
    Right,
}

impl DropEdge {
    pub fn to_split(self) -> (crate::layout::SplitDirection, bool) {
        match self {
            DropEdge::Up => (crate::layout::SplitDirection::Horizontal, true),
            DropEdge::Down => (crate::layout::SplitDirection::Horizontal, false),
            DropEdge::Left => (crate::layout::SplitDirection::Vertical, true),
            DropEdge::Right => (crate::layout::SplitDirection::Vertical, false),
        }
    }
}

pub const SPLIT_EDGE_BAND: f32 = 0.20;

pub fn compute_drop_edge(width: f32, height: f32, x: f32, y: f32, band: f32) -> Option<DropEdge> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let size = width.min(height) * band;
    let in_band = x < size || x > width - size || y < size || y > height - size;
    if !in_band {
        return None;
    }
    let candidates = [
        (DropEdge::Up, y),
        (DropEdge::Right, width - x),
        (DropEdge::Down, height - y),
        (DropEdge::Left, x),
    ];
    candidates
        .into_iter()
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(edge, _)| edge)
}

pub(crate) const PANE_DROP_MIN_BAND: f32 = 80.0;

pub(crate) fn pane_drop_edge(width: f32, height: f32, x: f32, y: f32) -> Option<DropEdge> {
    let band = |extent: f32| (0.25 * extent).max(PANE_DROP_MIN_BAND).min(extent / 3.0);
    let (band_x, band_y) = (band(width), band(height));
    if x < band_x {
        Some(DropEdge::Left)
    } else if x > width - band_x {
        Some(DropEdge::Right)
    } else if y < band_y {
        Some(DropEdge::Up)
    } else if y > height - band_y {
        Some(DropEdge::Down)
    } else {
        None
    }
}

pub fn split_rect(dir: Option<DropEdge>, width: f32, height: f32) -> (f32, f32, f32, f32) {
    let (hw, hh) = (width * 0.5, height * 0.5);
    match dir {
        None => (0.0, 0.0, width, height),
        Some(DropEdge::Up) => (0.0, 0.0, width, hh),
        Some(DropEdge::Down) => (0.0, hh, width, hh),
        Some(DropEdge::Left) => (0.0, 0.0, hw, height),
        Some(DropEdge::Right) => (hw, 0.0, hw, height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_edge_center_is_none() {
        assert_eq!(compute_drop_edge(1000., 800., 500., 400., 0.20), None);
    }

    #[test]
    fn drop_edge_picks_nearest_edge() {
        assert_eq!(
            compute_drop_edge(1000., 800., 40., 400., 0.20),
            Some(DropEdge::Left)
        );
        assert_eq!(
            compute_drop_edge(1000., 800., 960., 400., 0.20),
            Some(DropEdge::Right)
        );
        assert_eq!(
            compute_drop_edge(1000., 800., 500., 30., 0.20),
            Some(DropEdge::Up)
        );
        assert_eq!(
            compute_drop_edge(1000., 800., 500., 770., 0.20),
            Some(DropEdge::Down)
        );
    }

    #[test]
    fn drop_edge_non_square_uses_smaller_dimension() {
        assert_eq!(
            compute_drop_edge(200., 1000., 180., 500., 0.20),
            Some(DropEdge::Right)
        );
    }

    #[test]
    fn drop_edge_degenerate_bounds_is_none() {
        assert_eq!(compute_drop_edge(0., 0., 0., 0., 0.20), None);
    }

    #[test]
    fn pane_drop_edge_tests_the_sides_before_the_top_and_bottom() {
        assert_eq!(pane_drop_edge(1000., 800., 40., 30.), Some(DropEdge::Left));
        assert_eq!(
            pane_drop_edge(1000., 800., 960., 770.),
            Some(DropEdge::Right)
        );
        assert_eq!(pane_drop_edge(1000., 800., 500., 30.), Some(DropEdge::Up));
        assert_eq!(
            pane_drop_edge(1000., 800., 500., 770.),
            Some(DropEdge::Down)
        );
        assert_eq!(pane_drop_edge(1000., 800., 500., 400.), None);
    }

    #[test]
    fn pane_drop_edge_band_is_a_quarter_floored_at_80_px_and_capped_at_a_third() {
        assert_eq!(
            pane_drop_edge(1000., 800., 249., 400.),
            Some(DropEdge::Left)
        );
        assert_eq!(pane_drop_edge(1000., 800., 251., 400.), None);
        assert_eq!(pane_drop_edge(300., 800., 79., 400.), Some(DropEdge::Left));
        assert_eq!(pane_drop_edge(300., 800., 81., 400.), None);
        assert_eq!(pane_drop_edge(180., 800., 59., 400.), Some(DropEdge::Left));
        assert_eq!(pane_drop_edge(180., 800., 61., 400.), None);
    }

    #[test]
    fn split_rect_center_fills_pane() {
        assert_eq!(split_rect(None, 800., 600.), (0., 0., 800., 600.));
    }

    #[test]
    fn split_rect_edges_cover_correct_half() {
        assert_eq!(
            split_rect(Some(DropEdge::Up), 800., 600.),
            (0., 0., 800., 300.)
        );
        assert_eq!(
            split_rect(Some(DropEdge::Down), 800., 600.),
            (0., 300., 800., 300.)
        );
        assert_eq!(
            split_rect(Some(DropEdge::Left), 800., 600.),
            (0., 0., 400., 600.)
        );
        assert_eq!(
            split_rect(Some(DropEdge::Right), 800., 600.),
            (400., 0., 400., 600.)
        );
    }
}
