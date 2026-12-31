use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Point, StatefulInteractiveElement, Styled, div, px,
};

use super::drop::GroupKey;
use super::tab_drag::{LIFTED_ROW_LAYER, RowRect};
use super::{PaneFlowApp, SIDEBAR_ROW_SPACING, TabDrag, WorkspaceDrag};
use gpui::AppContext as _;

#[derive(Clone, Copy)]
pub(super) struct DragSpot {
    pub(super) key: GroupKey,
    pub(super) tab: Option<u64>,
    pub(super) first: bool,
    pub(super) last: bool,
    pub(super) takes_drops: bool,
}

pub(super) fn extends_its_group(
    workspace: Option<u64>,
    cx: &Context<PaneFlowApp>,
) -> impl IntoElement + use<> {
    let app = cx.weak_entity();
    gpui::canvas(
        move |bounds, _, cx| {
            if let Some(id) = workspace {
                let _ = app.update(cx, |this, _| {
                    this.sidebar_tab_drag.drops.extend_group(id, bounds)
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub(super) fn drags_a_tab(
    element: gpui::Stateful<gpui::Div>,
    drag: TabDrag,
    along: fn(Point<Pixels>) -> Point<Pixels>,
    cx: &Context<PaneFlowApp>,
) -> gpui::Stateful<gpui::Div> {
    let tab = drag.tab_id;
    element
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &gpui::MouseDownEvent, _, _| {
                this.sidebar_tab_drag.press(tab, along(e.position));
            }),
        )
        .on_drag(drag, |_, _, _, cx| cx.new(|_| gpui::EmptyView))
}

pub(super) fn drags_a_workspace(
    element: gpui::Stateful<gpui::Div>,
    id: u64,
    cx: &Context<PaneFlowApp>,
) -> gpui::Stateful<gpui::Div> {
    element
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &gpui::MouseDownEvent, _, _| {
                this.sidebar_tab_drag.drops.press(id, e.position);
            }),
        )
        .on_drag(WorkspaceDrag { id }, |_, _, _, cx| {
            cx.new(|_| gpui::EmptyView)
        })
}

impl PaneFlowApp {
    pub(super) fn draggable_row(
        &self,
        content: AnyElement,
        spot: DragSpot,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let now = std::time::Instant::now();
        let DragSpot { key, tab, .. } = spot;
        let drag = &self.sidebar_tab_drag;
        let (offset, lifted) = tab.map_or((0., false), |id| {
            drag.row_offset(id, cx.has_active_drag(), now)
        });
        let (shift, moving) = drag.drops.workspace_offset(key.workspace, now);
        let heading = if tab.is_none() {
            drag.drops.heading_correction(key.workspace, now)
        } else {
            0.
        };
        let offset = offset + shift + heading;
        let content = if lifted || moving {
            gpui::deferred(content)
                .with_priority(LIFTED_ROW_LAYER)
                .into_any_element()
        } else {
            content
        };
        let app = cx.weak_entity();
        div()
            .relative()
            .top(px(offset))
            .flex_none()
            .w_full()
            .child(content)
            .child(
                gpui::canvas(
                    move |bounds, _, cx| {
                        let _ = app.update(cx, |this, _| {
                            this.note_draggable_row(spot, bounds, offset);
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    fn note_draggable_row(
        &mut self,
        spot: DragSpot,
        mut bounds: gpui::Bounds<Pixels>,
        offset: f32,
    ) {
        bounds.origin.y -= px(offset);
        let drops = &mut self.sidebar_tab_drag.drops;
        if spot.first {
            drops.clear_machine(spot.key.machine);
        }
        if spot.takes_drops {
            drops.record(spot.key, spot.tab, bounds, spot.last);
        }
        if let Some(id) = spot.tab {
            let rect = RowRect {
                top: f32::from(bounds.origin.y),
                height: f32::from(bounds.size.height),
            };
            self.sidebar_tab_drag.record_rect(id, rect);
        }
    }

    pub(super) fn space_above_a_tab(&self, workspace: u64, tab: Option<u64>) -> gpui::Div {
        let gap = self.sidebar_tab_drag.drops.gap_before(workspace, tab);
        let spacing = if tab.is_some() {
            SIDEBAR_ROW_SPACING
        } else {
            0.
        };
        let space = div().flex_none().h(px(spacing + gap.unwrap_or(0.)));
        if gap.is_some() {
            space.debug_selector(|| "sidebar-tab-gap".into())
        } else {
            space
        }
    }
}
