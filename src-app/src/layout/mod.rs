mod edges;
mod frames;
mod presets;
mod queries;
mod render;
#[cfg(test)]
mod serde;
mod tree;

pub(crate) use edges::{
    CardFrame, flush_border, flush_corner_radii, flush_fill, flush_outline, grid_edges,
};
pub(crate) use queries::sync_unfocused_dim;
pub(crate) use render::SplitPreview;
#[cfg(test)]
pub(crate) use tree::DragState;
pub(crate) use tree::MIN_PANE_SIZE;
pub(crate) use tree::{LayoutChild, SplitCells};
pub use tree::{LayoutTree, SplitDirection};

pub(crate) use tree::DIVIDER_PX;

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
