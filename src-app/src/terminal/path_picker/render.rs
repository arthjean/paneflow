use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, Bounds, ClickEvent, Context, Focusable, InteractiveElement, IntoElement,
    MouseButton, MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollStrategy, Size,
    Styled, Window, anchored, deferred, div, point, px, uniform_list,
};

use super::folder::{Listing, Row};
use super::{PathPicker, PathPickerEvent};
use crate::ui_primitives::compact_pick::{
    self, CHROME_HEIGHT, FIELD_MARGIN, GLYPH_GAP, GLYPH_SIZE, LIST_PADDING, ROW_HEIGHT, ROW_INSET,
    field_style, whole_rows, width_within,
};
use crate::ui_primitives::quick_pick::{PickOption, list_box};
use crate::ui_primitives::{AccessibleControlExt as _, filter_field};

const WIDTH: f32 = 300.;
const MAX_ROWS: usize = 10;
const FIELD_TEXT_LEFT: f32 = FIELD_MARGIN + ROW_INSET + GLYPH_SIZE + GLYPH_GAP;
const CURSOR_GAP: f32 = 4.;
const WINDOW_MARGIN: f32 = 4.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    above: bool,
    position: Point<Pixels>,
    rows: usize,
    width: Pixels,
}

fn placement(cursor: Bounds<Pixels>, viewport: Size<Pixels>) -> Placement {
    let chrome = px(CHROME_HEIGHT);
    let reserved = px(CURSOR_GAP + WINDOW_MARGIN);
    let below = viewport.height - cursor.bottom() - reserved;
    let over = cursor.top() - reserved;
    let above = below < chrome + px(ROW_HEIGHT) * MAX_ROWS as f32 && over > below;
    let room = if above { over } else { below };
    let left = cursor.left() - px(FIELD_TEXT_LEFT);
    Placement {
        above,
        position: if above {
            point(left, cursor.top() - px(CURSOR_GAP))
        } else {
            point(left, cursor.bottom() + px(CURSOR_GAP))
        },
        rows: whole_rows(room, MAX_ROWS),
        width: width_within(WIDTH, viewport, WINDOW_MARGIN),
    }
}

impl PathPicker {
    fn visual_index(&self, row: usize) -> usize {
        if self.above {
            self.rows().len().saturating_sub(row + 1)
        } else {
            row
        }
    }

    fn render_field(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let focus = self.focus_handle(cx);
        filter_field(
            "path-picker-field",
            "path-picker-field-clear",
            "Path",
            ui,
            field_style(),
            focus.is_focused(window),
            !self.query.is_empty(),
            true,
            None,
            self.input.clone(),
            cx.listener(|picker, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                picker.input.update(cx, |input, cx| input.clear(cx));
                let focus = picker.focus_handle(cx);
                window.focus(&focus, cx);
            }),
        )
        .flex_none()
        .m(px(FIELD_MARGIN))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        })
        .into_any_element()
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        position: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = crate::theme::active_palette();
        compact_pick::row(
            ("path-picker-row", index),
            PickOption::new(row.label.clone(), position, count).selected(index == self.selected),
            ui,
        )
        .on_mouse_move(cx.listener(move |picker, event: &MouseMoveEvent, _, cx| {
            picker.point_at(index, event.position, cx);
        }))
        .on_activate(cx.listener(move |picker, _: &ClickEvent, _, cx| {
            picker.accept(index, cx);
            cx.stop_propagation();
        }))
        .child(compact_pick::label(row.label.clone(), &row.highlights, ui))
        .into_any_element()
    }

    fn render_body(&self, max_rows: usize, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let rows = match &self.listing {
            Listing::Status(status) => {
                return compact_pick::notice("path-picker-status", status.text(), ui)
                    .into_any_element();
            }
            Listing::Rows(rows) => Rc::new(rows.clone()),
        };
        let count = rows.len();
        let above = self.above;
        list_box("path-picker-options", "Paths")
            .child(
                uniform_list(
                    "path-picker-list",
                    count,
                    cx.processor(move |picker, visible: Range<usize>, _, cx| {
                        visible
                            .filter_map(|visual| {
                                let index = if above { count - 1 - visual } else { visual };
                                let row = rows.get(index)?;
                                Some(picker.render_row(index, row, visual, count, cx))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .w_full()
                .h(px(ROW_HEIGHT) * count.min(max_rows) as f32)
                .track_scroll(&self.scroll),
            )
            .into_any_element()
    }
}

impl Render for PathPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let layout = placement(self.anchor, window.viewport_size());
        self.above = layout.above;
        if std::mem::take(&mut self.reveal_selected) && !self.rows().is_empty() {
            self.scroll
                .scroll_to_item(self.visual_index(self.selected), ScrollStrategy::Nearest);
        }

        let field = self.render_field(window, cx);
        let body = div()
            .flex_none()
            .px(px(LIST_PADDING))
            .map(|body| {
                if layout.above {
                    body.pt(px(LIST_PADDING))
                } else {
                    body.pb(px(LIST_PADDING))
                }
            })
            .child(self.render_body(layout.rows, cx));
        let panel = compact_pick::panel("path-picker", layout.width, ui)
            .key_context("PathPicker")
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| {
                cx.emit(PathPickerEvent::Dismissed { refocus: false });
            }))
            .when(!self.opened, |panel| panel.opacity(0.));
        let panel = if layout.above {
            panel.child(body).child(field)
        } else {
            panel.child(field).child(body)
        };

        deferred(
            anchored()
                .anchor(if layout.above {
                    Anchor::BottomLeft
                } else {
                    Anchor::TopLeft
                })
                .position(layout.position)
                .snap_to_window_with_margin(px(WINDOW_MARGIN))
                .child(panel),
        )
        .with_priority(3)
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    fn cursor(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(8.), px(18.)))
    }

    fn window(height: f32) -> Size<Pixels> {
        size(px(1200.), px(height))
    }

    #[test]
    fn the_field_text_lines_up_with_the_cursor_below_it() {
        let placed = placement(cursor(200., 40.), window(800.));
        assert!(!placed.above);
        assert_eq!(placed.position, point(px(200. - FIELD_TEXT_LEFT), px(62.)));
        assert_eq!((placed.rows, placed.width), (MAX_ROWS, px(WIDTH)));
    }

    #[test]
    fn the_picker_goes_above_only_when_there_is_more_room_there() {
        let low = placement(cursor(200., 700.), window(800.));
        assert!(low.above);
        assert_eq!(low.position.y, px(696.));
        assert!(!placement(cursor(200., 60.), window(300.)).above);
    }

    #[test]
    fn a_short_window_shows_whole_rows_and_at_least_one() {
        let placed = placement(cursor(0., 0.), window(200.));
        assert_eq!(placed.rows, 4);
        assert_eq!(placement(cursor(0., 0.), window(40.)).rows, 1);
    }

    #[test]
    fn a_narrow_window_narrows_the_picker() {
        let placed = placement(cursor(0., 0.), size(px(220.), px(800.)));
        assert_eq!(placed.width, px(212.));
    }
}
