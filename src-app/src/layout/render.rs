use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled,
    Window, canvas, deferred, div, px, relative,
};

use super::density::{COMPACT_DIVIDER_HIT_PX, PaneDensity};
use super::tree::{
    DIVIDER_HIT_PX, DragState, LayoutTree, MIN_PANE_SIZE, SplitDirection, resize_adjacent_ratios,
};

pub(crate) type ResizeEndCallback = Rc<dyn Fn(usize, &mut App)>;

pub(crate) struct SplitPreview {
    pub(crate) target: Entity<crate::pane_group::PaneGroup>,
    pub(crate) direction: SplitDirection,
    pub(crate) element: std::cell::RefCell<Option<AnyElement>>,
}

fn finish_drag(
    drag: &Rc<Cell<Option<DragState>>>,
    on_resize_end: Option<&ResizeEndCallback>,
    cx: &mut App,
) {
    if drag.take().is_some()
        && let Some(on_resize_end) = on_resize_end
    {
        on_resize_end(Rc::as_ptr(drag) as usize, cx);
    }
}

fn available_main_axis_px(container_px: f32, child_count: usize, divider_px: f32) -> f32 {
    let dividers_px = divider_px * child_count.saturating_sub(1) as f32;
    (container_px - dividers_px).max(0.0)
}

fn divider_hit_area(dir: SplitDirection, density: PaneDensity) -> gpui::Div {
    match density.is_compact() {
        false => {
            let margin = (density.divider_px() - DIVIDER_HIT_PX) / 2.0;
            match dir {
                SplitDirection::Horizontal => div()
                    .h(px(DIVIDER_HIT_PX))
                    .w_full()
                    .my(px(margin))
                    .flex_shrink_0(),
                SplitDirection::Vertical => div()
                    .w(px(DIVIDER_HIT_PX))
                    .h_full()
                    .mx(px(margin))
                    .flex_shrink_0(),
            }
        }
        true => {
            let overhang = (COMPACT_DIVIDER_HIT_PX - density.divider_px()) / 2.0;
            match dir {
                SplitDirection::Horizontal => div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-overhang))
                    .h(px(COMPACT_DIVIDER_HIT_PX)),
                SplitDirection::Vertical => div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-overhang))
                    .w(px(COMPACT_DIVIDER_HIT_PX)),
            }
        }
    }
}

fn compact_divider_line(dir: SplitDirection, density: PaneDensity) -> gpui::Div {
    let theme = crate::theme::active_palette();
    let line = div()
        .relative()
        .flex_shrink_0()
        .bg(crate::pane_group::pane_edge_color(&theme).opacity(density.divider_line_alpha()));
    match dir {
        SplitDirection::Horizontal => line.h(px(density.divider_px())).w_full(),
        SplitDirection::Vertical => line.w(px(density.divider_px())).h_full(),
    }
}

#[cfg(test)]
fn with_debug_selector_for_test(div: gpui::Div, selector: String) -> gpui::Div {
    div.debug_selector(move || selector.clone())
}

impl LayoutTree {
    #[allow(clippy::only_used_in_recursion)]
    pub(crate) fn render_with_preview(
        &self,
        window: &Window,
        cx: &App,
        on_resize_end: Option<ResizeEndCallback>,
        preview: Option<&SplitPreview>,
        density: PaneDensity,
    ) -> AnyElement {
        match self {
            LayoutTree::Leaf(pane) => {
                if let Some(preview) = preview.filter(|preview| preview.target == *pane)
                    && let Some(element) = preview.element.borrow_mut().take()
                {
                    let dir = preview.direction;
                    let half = || {
                        div()
                            .flex()
                            .flex_basis(relative(0.5))
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .size_full()
                            .min_w(px(MIN_PANE_SIZE))
                            .min_h(px(MIN_PANE_SIZE))
                            .overflow_hidden()
                    };
                    let gap = if density.is_compact() {
                        compact_divider_line(dir, density)
                    } else {
                        match dir {
                            SplitDirection::Horizontal => {
                                div().h(px(density.divider_px())).w_full().flex_shrink_0()
                            }
                            SplitDirection::Vertical => {
                                div().w(px(density.divider_px())).h_full().flex_shrink_0()
                            }
                        }
                    };
                    let container = div().flex().size_full().overflow_hidden();
                    let container = match dir {
                        SplitDirection::Horizontal => container.flex_col(),
                        SplitDirection::Vertical => container.flex_row(),
                    };
                    return container
                        .child(half().child(pane.clone()))
                        .child(gap)
                        .child(half().child(element))
                        .into_any_element();
                }
                div().size_full().child(pane.clone()).into_any_element()
            }

            LayoutTree::Container {
                direction,
                children,
                drag,
                container_size,
            } => {
                let ratio_sum: f32 = children.iter().map(|child| child.ratio.get()).sum();
                let dir = *direction;

                let drag_move = drag.clone();
                let size_for_drag = container_size.clone();
                let child_ratios: Vec<Rc<Cell<f32>>> =
                    children.iter().map(|c| c.ratio.clone()).collect();
                let child_count = children.len();
                let child_minimums: Vec<f32> = children
                    .iter()
                    .map(|child| child.node.min_main_axis_px(dir, density.divider_px()))
                    .collect();
                let resize_end_for_move = on_resize_end.clone();
                let child_leaves: Vec<Vec<Entity<crate::pane_group::PaneGroup>>> = children
                    .iter()
                    .map(|child| child.node.collect_leaves())
                    .collect();

                let mut container = div().flex().size_full().overflow_hidden().on_mouse_move(
                    move |e, window, cx| {
                        if let Some(ds) = drag_move.get() {
                            if e.pressed_button != Some(MouseButton::Left) {
                                finish_drag(&drag_move, resize_end_for_move.as_ref(), cx);
                                window.refresh();
                                return;
                            }
                            let csize = available_main_axis_px(
                                size_for_drag.get(),
                                child_count,
                                density.divider_px(),
                            );
                            if csize <= 0.0 {
                                return;
                            }
                            let current_pos = match dir {
                                SplitDirection::Horizontal => e.position.y.as_f32(),
                                SplitDirection::Vertical => e.position.x.as_f32(),
                            };
                            let delta = current_pos - ds.start_pos;

                            let min_before = child_minimums
                                .get(ds.divider_idx)
                                .copied()
                                .unwrap_or(MIN_PANE_SIZE);
                            let min_after = child_minimums
                                .get(ds.divider_idx + 1)
                                .copied()
                                .unwrap_or(MIN_PANE_SIZE);
                            let Some((new_before, new_after)) = resize_adjacent_ratios(
                                ds.start_ratio_before / ratio_sum,
                                ds.start_ratio_after / ratio_sum,
                                delta,
                                csize,
                                min_before,
                                min_after,
                            ) else {
                                return;
                            };

                            if let Some(r) = child_ratios.get(ds.divider_idx) {
                                r.set(new_before * ratio_sum);
                            }
                            if let Some(r) = child_ratios.get(ds.divider_idx + 1) {
                                r.set(new_after * ratio_sum);
                            }
                            if !ds.claimed {
                                drag_move.set(Some(DragState {
                                    claimed: true,
                                    ..ds
                                }));
                                let resized = child_leaves
                                    .get(ds.divider_idx..=ds.divider_idx + 1)
                                    .unwrap_or_default();
                                for pane in resized.iter().flatten() {
                                    if let Some(terminal) = pane.read(cx).active_terminal_opt() {
                                        terminal.read(cx).claim_terminal();
                                    }
                                }
                            }

                            window.refresh();
                        }
                    },
                );

                let drag_up = drag.clone();
                let resize_end_for_up = on_resize_end.clone();
                container = container
                    .on_mouse_up(MouseButton::Left, {
                        let d = drag_up.clone();
                        let on_resize_end = resize_end_for_up.clone();
                        move |_e, _window, cx| {
                            finish_drag(&d, on_resize_end.as_ref(), cx);
                        }
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_e, _window, cx| {
                        finish_drag(&drag_up, resize_end_for_up.as_ref(), cx);
                    });

                container = match dir {
                    SplitDirection::Horizontal => container.flex_col(),
                    SplitDirection::Vertical => container.flex_row(),
                };

                let size_capture = container_size.clone();
                let drag_cancel = drag.clone();
                let resize_end_for_cancel = on_resize_end.clone();
                container = container.child(
                    canvas(
                        move |bounds, _window, cx| {
                            let main_axis: f32 = match dir {
                                SplitDirection::Horizontal => bounds.size.height.into(),
                                SplitDirection::Vertical => bounds.size.width.into(),
                            };
                            let prev = size_capture.get();
                            size_capture.set(main_axis);
                            if prev > 0.0 && (prev - main_axis).abs() > 1.0 {
                                finish_drag(&drag_cancel, resize_end_for_cancel.as_ref(), cx);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );

                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        let drag_for_div = drag.clone();
                        let divider_idx = i - 1;
                        let ratio_before = children[divider_idx].ratio.clone();
                        let ratio_after = child.ratio.clone();

                        let divider = match dir {
                            SplitDirection::Horizontal => {
                                divider_hit_area(dir, density).cursor_row_resize()
                            }
                            SplitDirection::Vertical => {
                                divider_hit_area(dir, density).cursor_col_resize()
                            }
                        };

                        #[cfg(test)]
                        let divider = with_debug_selector_for_test(
                            divider,
                            format!("layout-divider-{divider_idx}"),
                        );

                        let divider =
                            divider.on_mouse_down(MouseButton::Left, move |e, _window, cx| {
                                let pos = match dir {
                                    SplitDirection::Horizontal => e.position.y.as_f32(),
                                    SplitDirection::Vertical => e.position.x.as_f32(),
                                };
                                drag_for_div.set(Some(DragState {
                                    divider_idx,
                                    start_pos: pos,
                                    start_ratio_before: ratio_before.get(),
                                    start_ratio_after: ratio_after.get(),
                                    claimed: false,
                                }));
                                if density.is_compact() {
                                    cx.stop_propagation();
                                }
                            });

                        container = if density.is_compact() {
                            container
                                .child(compact_divider_line(dir, density).child(deferred(divider)))
                        } else {
                            container.child(divider)
                        };
                    }

                    let elem = child.node.render_with_preview(
                        window,
                        cx,
                        on_resize_end.clone(),
                        preview,
                        density,
                    );
                    let child_wrapper = div()
                        .flex_basis(gpui::relative(child.ratio.get() / ratio_sum))
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .size_full()
                        .min_w(px(80.))
                        .min_h(px(80.))
                        .overflow_hidden();
                    #[cfg(test)]
                    let child_wrapper =
                        with_debug_selector_for_test(child_wrapper, format!("layout-child-{i}"));
                    container = container.child(child_wrapper.child(elem));
                }

                container.into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui::{
        AppContext, Entity, Focusable, Modifiers, Render, ScrollDelta, ScrollEvent, TestAppContext,
        TouchPhase, point, px, size,
    };

    use super::super::tree::{DIVIDER_PX, LayoutChild};
    use crate::app::diff_dock::code::view::CodeView;
    use crate::pane_group::PaneGroup;
    use crate::terminal::{
        TerminalView, start_render_content_timing_probe, take_render_content_lock_durations,
    };

    use super::*;

    const TOLERANCE: f32 = 2.0;

    fn test_pane(cx: &mut impl AppContext, workspace_id: u64) -> Entity<PaneGroup> {
        let terminal = cx.new(|cx| TerminalView::display_only_for_test(workspace_id, cx));
        cx.new(|cx| PaneGroup::new(terminal, workspace_id, cx))
    }

    fn assert_px_eq(actual: gpui::Pixels, expected: f32, label: &str) {
        let diff = (actual.as_f32() - expected).abs();
        assert!(
            diff < TOLERANCE,
            "{label}: expected ~{expected:.1}px, got {:.1}px (diff {diff:.1}px)",
            actual.as_f32()
        );
    }

    fn equal_container(direction: SplitDirection, nodes: Vec<LayoutTree>) -> LayoutTree {
        let ratio = 1.0 / nodes.len() as f32;
        LayoutTree::Container {
            direction,
            children: nodes
                .into_iter()
                .map(|node| LayoutChild {
                    node,
                    ratio: Rc::new(Cell::new(ratio)),
                })
                .collect(),
            drag: Rc::new(Cell::new(None)),
            container_size: Rc::new(Cell::new(0.0)),
        }
    }

    struct RenderHarness {
        tree: LayoutTree,
        density: PaneDensity,
    }

    impl Render for RenderHarness {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            self.tree
                .render_with_preview(window, cx, None, None, self.density)
        }
    }

    #[gpui::test]
    fn two_panes_fill_the_grid_and_resize_preserves_total_ratio(cx: &mut TestAppContext) {
        let ratios = [2. / 7., 5. / 7.].map(|ratio| Rc::new(Cell::new(ratio)));
        let ratios_for_tree = ratios.clone();
        let drag = Rc::new(Cell::new(None));
        let drag_for_tree = drag.clone();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let panes = [test_pane(cx, 1), test_pane(cx, 1)];
            RenderHarness {
                density: PaneDensity::COMFORTABLE,
                tree: LayoutTree::Container {
                    direction: SplitDirection::Vertical,
                    children: panes
                        .into_iter()
                        .zip(ratios_for_tree)
                        .map(|(pane, ratio)| LayoutChild {
                            node: LayoutTree::Leaf(pane),
                            ratio,
                        })
                        .collect(),
                    drag: drag_for_tree,
                    container_size: Rc::new(Cell::new(0.0)),
                },
            }
        });
        cx.simulate_resize(size(px(1000.0), px(600.0)));
        cx.run_until_parked();
        let first = cx
            .debug_bounds("layout-child-0")
            .expect("first placed pane");
        let second = cx
            .debug_bounds("layout-child-1")
            .expect("second placed pane");
        assert_px_eq(
            first.size.width + second.size.width,
            1000.0 - DIVIDER_PX,
            "placed width",
        );
        assert!(second.size.width > first.size.width);
        assert!(cx.debug_bounds("layout-child-2").is_none());
        assert!(cx.debug_bounds("layout-divider-1").is_none());
        let position = point(px(400.0), px(300.0));
        drag.set(Some(DragState {
            divider_idx: 0,
            start_pos: position.x.as_f32() - 50.0,
            start_ratio_before: 2. / 7.,
            start_ratio_after: 5. / 7.,
            claimed: false,
        }));
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        let expected = 2. / 7. + 50.0 / (1000.0 - DIVIDER_PX);
        assert!((ratios[0].get() - expected).abs() < 0.0001);
        assert!((ratios.iter().map(|ratio| ratio.get()).sum::<f32>() - 1.0).abs() < 0.0001);
    }

    #[gpui::test]
    fn pane_frames_land_where_the_flex_layout_draws_each_pane(cx: &mut TestAppContext) {
        for density in [PaneDensity::COMFORTABLE, PaneDensity::COMPACT] {
            let ratios = [0.8, 0.15, 0.05];
            let panes_cell = Rc::new(std::cell::RefCell::new(Vec::new()));
            let panes_for_window = panes_cell.clone();
            let (view, cx) = cx.add_window_view(move |_, cx| {
                let panes: Vec<_> = ratios.iter().map(|_| test_pane(cx, 1)).collect();
                panes_for_window.borrow_mut().clone_from(&panes);
                RenderHarness {
                    tree: equal_container(
                        SplitDirection::Vertical,
                        panes.into_iter().map(LayoutTree::Leaf).collect(),
                    ),
                    density,
                }
            });
            let panes = panes_cell.borrow().clone();
            let tree = LayoutTree::Container {
                direction: SplitDirection::Vertical,
                children: panes
                    .into_iter()
                    .zip(ratios)
                    .map(|(pane, ratio)| LayoutChild {
                        node: LayoutTree::Leaf(pane),
                        ratio: Rc::new(Cell::new(ratio)),
                    })
                    .collect(),
                drag: Rc::new(Cell::new(None)),
                container_size: Rc::new(Cell::new(0.0)),
            };
            cx.update(|_, cx| {
                view.update(cx, |harness, _| {
                    harness.tree = LayoutTree::Container {
                        direction: SplitDirection::Vertical,
                        children: tree
                            .collect_leaves()
                            .into_iter()
                            .zip(ratios)
                            .map(|(pane, ratio)| LayoutChild {
                                node: LayoutTree::Leaf(pane),
                                ratio: Rc::new(Cell::new(ratio)),
                            })
                            .collect(),
                        drag: Rc::new(Cell::new(None)),
                        container_size: Rc::new(Cell::new(0.0)),
                    };
                })
            });
            cx.simulate_resize(size(px(1000.0), px(600.0)));
            cx.run_until_parked();
            let window = gpui::Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(1000.), px(600.)),
            };
            let frames = tree.pane_frames(window, density.divider_px());
            assert_eq!(frames.len(), 3);
            let selectors = ["layout-child-0", "layout-child-1", "layout-child-2"];
            for ((_, frame), selector) in frames.iter().zip(selectors) {
                let drawn = cx.debug_bounds(selector).expect("a drawn child");
                assert_px_eq(drawn.origin.x, frame.origin.x.as_f32(), "child left");
                assert_px_eq(drawn.size.width, frame.size.width.as_f32(), "child width");
                assert_px_eq(
                    drawn.size.height,
                    frame.size.height.as_f32(),
                    "child height",
                );
            }
            assert_px_eq(frames[2].1.size.width, MIN_PANE_SIZE, "clamped child");
        }
    }

    #[gpui::test]
    fn render_three_child_tree_uses_production_dividers(cx: &mut TestAppContext) {
        let container_w = 900.0_f32;
        let container_h = 600.0_f32;
        let captured_container_size = Rc::new(Cell::new(0.0));
        let captured_for_tree = captured_container_size.clone();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let panes = vec![test_pane(cx, 1), test_pane(cx, 1), test_pane(cx, 1)];
            let ratio = 1.0 / panes.len() as f32;
            let children = panes
                .into_iter()
                .map(|pane| LayoutChild {
                    node: LayoutTree::Leaf(pane),
                    ratio: Rc::new(Cell::new(ratio)),
                })
                .collect();

            RenderHarness {
                density: PaneDensity::COMFORTABLE,
                tree: LayoutTree::Container {
                    direction: SplitDirection::Vertical,
                    children,
                    drag: Rc::new(Cell::new(None)),
                    container_size: captured_for_tree,
                },
            }
        });
        cx.simulate_resize(size(px(container_w), px(container_h)));
        cx.run_until_parked();

        let b0 = cx
            .debug_bounds("layout-child-0")
            .expect("child-0 not painted");
        let b1 = cx
            .debug_bounds("layout-child-1")
            .expect("child-1 not painted");
        let b2 = cx
            .debug_bounds("layout-child-2")
            .expect("child-2 not painted");
        let divider0 = cx
            .debug_bounds("layout-divider-0")
            .expect("divider-0 not painted");
        let divider1 = cx
            .debug_bounds("layout-divider-1")
            .expect("divider-1 not painted");

        assert!(b0.size.width > px(80.), "child-0 below visible minimum");
        assert!(b1.size.width > px(80.), "child-1 below visible minimum");
        assert!(b2.size.width > px(80.), "child-2 below visible minimum");
        assert_px_eq(divider0.size.width, DIVIDER_HIT_PX, "divider-0 hit width");
        assert_px_eq(divider1.size.width, DIVIDER_HIT_PX, "divider-1 hit width");
        assert_px_eq(
            b0.size.width + b1.size.width + b2.size.width,
            container_w - 2.0 * DIVIDER_PX,
            "total pane width",
        );
        assert_px_eq(
            px(captured_container_size.get()),
            container_w,
            "captured main-axis container size",
        );
    }

    #[gpui::test]
    fn compact_density_joins_panes_with_a_hairline_and_a_wide_grip(cx: &mut TestAppContext) {
        let container_w = 900.0_f32;
        let ratios = [0.5, 0.5].map(|ratio| Rc::new(Cell::new(ratio)));
        let ratios_for_tree = ratios.clone();
        let drag = Rc::new(Cell::new(None));
        let drag_for_tree = drag.clone();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let panes = [test_pane(cx, 1), test_pane(cx, 1)];
            RenderHarness {
                density: PaneDensity::COMPACT,
                tree: LayoutTree::Container {
                    direction: SplitDirection::Vertical,
                    children: panes
                        .into_iter()
                        .zip(ratios_for_tree)
                        .map(|(pane, ratio)| LayoutChild {
                            node: LayoutTree::Leaf(pane),
                            ratio,
                        })
                        .collect(),
                    drag: drag_for_tree,
                    container_size: Rc::new(Cell::new(0.0)),
                },
            }
        });
        cx.simulate_resize(size(px(container_w), px(600.0)));
        cx.run_until_parked();

        let b0 = cx.debug_bounds("layout-child-0").expect("child-0");
        let b1 = cx.debug_bounds("layout-child-1").expect("child-1");
        let grip = cx.debug_bounds("layout-divider-0").expect("divider-0");
        assert_px_eq(
            b0.size.width + b1.size.width,
            container_w - 1.0,
            "panes share all but the hairline",
        );
        assert_px_eq(
            b1.origin.x - (b0.origin.x + b0.size.width),
            1.0,
            "hairline width",
        );
        assert_px_eq(grip.size.width, COMPACT_DIVIDER_HIT_PX, "grip width");
        assert!(
            grip.origin.x < b0.origin.x + b0.size.width
                && grip.origin.x + grip.size.width > b1.origin.x,
            "the grip straddles both panes"
        );

        let inside_next_pane = point(b1.origin.x + px(2.0), px(300.0));
        cx.simulate_mouse_down(inside_next_pane, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(
            drag.get().is_some(),
            "the grip overhang wins over the pane it covers"
        );
        cx.simulate_mouse_move(
            point(inside_next_pane.x + px(90.0), px(300.0)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.run_until_parked();
        let expected = 0.5 + 90.0 / (container_w - 1.0);
        assert!(
            (ratios[0].get() - expected).abs() < 0.0001,
            "ratio {} expected {expected}",
            ratios[0].get()
        );
    }

    const SCROLL_LINES_PER_NOTCH: f32 = 3.0;
    const SCROLL_WINDOW_W: f32 = 1600.0;
    const SCROLL_WINDOW_H: f32 = 1000.0;
    const EDITOR_DOCK_WIDTH_PX: f32 = 720.0;

    struct ScrollHarness {
        panes: Option<LayoutTree>,
        code: Entity<CodeView>,
    }

    impl Render for ScrollHarness {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let panes = self.panes.as_ref().map(|tree| {
                tree.render_with_preview(window, cx, None, None, PaneDensity::COMFORTABLE)
            });
            div()
                .flex()
                .flex_row()
                .size_full()
                .child(div().flex_1().min_w_0().h_full().children(panes))
                .child(
                    div()
                        .flex_none()
                        .w(px(EDITOR_DOCK_WIDTH_PX))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(self.code.clone()),
                )
        }
    }

    const CACHE_PROBE_NOTCHES: usize = 12;
    const CACHE_PROBE_ROWS: usize = 400;

    fn cached_pane_harness(
        cx: &mut TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Entity<CodeView>,
        &mut gpui::VisualTestContext,
    ) {
        let source = (0..CACHE_PROBE_ROWS)
            .map(|row| format!("fn row_{row}() -> usize {{ {row} }}\n"))
            .collect::<String>();
        let terminal_for_test = Rc::new(std::cell::RefCell::new(None));
        let code_for_test = Rc::new(std::cell::RefCell::new(None));
        let terminal_for_window = terminal_for_test.clone();
        let code_for_window = code_for_test.clone();
        let (_view, cx) = cx.add_window_view(move |_window, cx| {
            let terminal = cx.new(|cx| TerminalView::display_only_for_test(1, cx));
            *terminal_for_window.borrow_mut() = Some(terminal.clone());
            let pane = cx.new(|cx| PaneGroup::new(terminal, 1, cx));
            let code =
                cx.new(|cx| CodeView::ready_for_test(PathBuf::from("cached-pane.rs"), &source, cx));
            *code_for_window.borrow_mut() = Some(code.clone());
            ScrollHarness {
                panes: Some(LayoutTree::Leaf(pane)),
                code,
            }
        });
        cx.executor().allow_parking();
        cx.update(|window, _cx| window.activate_window());
        cx.simulate_resize(size(px(SCROLL_WINDOW_W), px(SCROLL_WINDOW_H)));
        cx.run_until_parked();

        let terminal = terminal_for_test
            .borrow()
            .clone()
            .expect("the harness must build its terminal view");
        let code = code_for_test
            .borrow()
            .clone()
            .expect("the harness must build its code view");
        (terminal, code, cx)
    }

    #[gpui::test]
    fn a_cached_terminal_pane_is_not_snapshotted_while_the_editor_scrolls(cx: &mut TestAppContext) {
        let (terminal, code, cx) = cached_pane_harness(cx);
        code.update(cx, |view, cx| view.set_cursor_row(0, cx));
        cx.run_until_parked();

        let wheel_at = point(
            px(SCROLL_WINDOW_W - EDITOR_DOCK_WIDTH_PX / 2.0),
            px(SCROLL_WINDOW_H / 2.0),
        );
        cx.simulate_mouse_move(wheel_at, None, Modifiers::default());
        cx.run_until_parked();

        start_render_content_timing_probe();
        for _ in 0..CACHE_PROBE_NOTCHES {
            cx.simulate_event(ScrollEvent {
                position: wheel_at,
                delta: ScrollDelta::Lines(point(0.0, -SCROLL_LINES_PER_NOTCH)),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            });
            cx.run_until_parked();
        }
        let scroll_snapshots = take_render_content_lock_durations().len();

        assert!(
            code.read_with(cx, |view, _| view.visible_row_range().start) > 0,
            "the wheel must scroll the editor past its first row"
        );
        assert_eq!(
            scroll_snapshots, 0,
            "an idle cached terminal pane must not snapshot its grid while the editor scrolls"
        );

        start_render_content_timing_probe();
        terminal.update(cx, |view, cx| {
            view.terminal.write_output(b"agent output\n");
            view.apply_backend_wakeup(cx);
        });
        cx.run_until_parked();
        let mutation_snapshots = take_render_content_lock_durations().len();

        assert_eq!(
            mutation_snapshots, 1,
            "a notified terminal must snapshot its grid exactly once on the next frame"
        );

        start_render_content_timing_probe();
        cx.simulate_resize(size(px(SCROLL_WINDOW_W - 160.0), px(SCROLL_WINDOW_H)));
        cx.run_until_parked();
        let resize_snapshots = take_render_content_lock_durations().len();

        assert!(
            resize_snapshots >= 1,
            "a resize must invalidate the cached bounds and redraw the terminal pane"
        );
    }

    #[gpui::test]
    fn focus_gained_repaints_the_cached_terminal_pane(cx: &mut TestAppContext) {
        let (terminal, _code, cx) = cached_pane_harness(cx);
        let handle = terminal.read_with(cx, |view, cx| view.focus_handle(cx));

        start_render_content_timing_probe();
        cx.update(|window, cx| handle.focus(window, cx));
        cx.run_until_parked();
        let snapshots = take_render_content_lock_durations().len();

        assert!(
            cx.update(|window, _cx| handle.is_focused(window)),
            "focus gained: the terminal must hold the window focus"
        );
        assert!(
            snapshots >= 1,
            "focus gained: the cached terminal pane must repaint on the next frame"
        );
    }

    #[gpui::test]
    fn focus_lost_repaints_the_cached_terminal_pane(cx: &mut TestAppContext) {
        let (terminal, _code, cx) = cached_pane_harness(cx);
        let handle = terminal.read_with(cx, |view, cx| view.focus_handle(cx));
        cx.update(|window, cx| handle.focus(window, cx));
        cx.run_until_parked();

        start_render_content_timing_probe();
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        let snapshots = take_render_content_lock_durations().len();

        assert!(
            !cx.update(|window, _cx| handle.is_focused(window)),
            "focus lost: the terminal must release the window focus"
        );
        assert!(
            snapshots >= 1,
            "focus lost: the cached terminal pane must repaint on the next frame"
        );
    }

    #[gpui::test]
    fn a_theme_change_repaints_the_cached_terminal_pane(cx: &mut TestAppContext) {
        cx.update(crate::theme::install_theme_signal);
        let (_terminal, _code, cx) = cached_pane_harness(cx);

        start_render_content_timing_probe();
        cx.update(|_window, cx| {
            crate::theme::invalidate_theme_cache();
            crate::theme::publish_theme_generation(cx);
        });
        cx.run_until_parked();
        let snapshots = take_render_content_lock_durations().len();

        assert_eq!(
            snapshots, 1,
            "theme change: the cached terminal pane must repaint exactly once on the next frame"
        );
    }

    #[test]
    fn available_main_axis_excludes_fixed_dividers() {
        assert!(
            (available_main_axis_px(500.0, 3, DIVIDER_PX) - (500.0 - 2.0 * DIVIDER_PX)).abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn available_main_axis_never_goes_negative() {
        assert_eq!(available_main_axis_px(4.0, 3, DIVIDER_PX), 0.0);
    }
}
