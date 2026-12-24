mod density;
mod frames;
mod navigation;
mod presets;
mod queries;
mod render;
#[cfg(test)]
mod serde;
mod tree;

pub(crate) use density::{
    CardFrame, PaneDensity, flush_border, flush_fill, flush_outline, grid_edges, morph_corners,
};
pub(crate) use navigation::focus_in_direction;
pub use navigation::{FocusDirection, FocusNav};
pub(crate) use queries::sync_unfocused_dim;
pub(crate) use render::SplitPreview;
#[cfg(test)]
pub(crate) use tree::DragState;
pub(crate) use tree::MIN_PANE_SIZE;
pub(crate) use tree::{LayoutChild, SplitCells};
pub use tree::{LayoutTree, SplitDirection};

pub(crate) const PANE_GUTTER_PX: f32 = tree::DIVIDER_PX;

thread_local! {
    static LIMITS: std::cell::Cell<Limits> = std::cell::Cell::default();
}

pub(crate) use paneflow_layout::Limits;

pub(crate) fn limits() -> Limits {
    LIMITS.get()
}

pub(crate) fn follow_limits(limits: Limits) {
    LIMITS.set(limits);
}

pub(crate) fn pane_limit_message(limit: usize) -> String {
    format!("Maximum pane count reached ({limit})")
}

pub(crate) fn group_limit_message(limit: usize) -> String {
    format!("Maximum tab count reached ({limit})")
}
