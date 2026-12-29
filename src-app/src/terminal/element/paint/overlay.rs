#[cfg(debug_assertions)]
use gpui::hsla;
use gpui::{
    App, BorderStyle, Bounds, Font, Pixels, Point, SharedString, TextAlign, TextRun, Window, fill,
    outline, px,
};
use paneflow_api::methods::facts::exit_code_text;

use super::super::LayoutState;
use super::super::TerminalElement;
use super::super::geometry::CellGeometry;

const SEARCH_DIM_ALPHA: f32 = 0.25;

pub fn paint_search_highlights(layout: &LayoutState, geom: &CellGeometry, window: &mut Window) {
    for rect in &layout.search_rects {
        let rect_bounds = geom.cell_span_bounds(rect.line, rect.col, rect.num_cols);
        window.paint_quad(fill(rect_bounds, rect.color));
    }
}

pub fn paint_search_dim(
    layout: &LayoutState,
    geom: &CellGeometry,
    pane: Bounds<Pixels>,
    window: &mut Window,
) {
    let mut matches: Vec<_> = layout
        .search_rects
        .iter()
        .chain(&layout.search_outlines)
        .map(|rect| geom.cell_span_bounds(rect.line, rect.col, rect.num_cols))
        .collect();
    let dim = gpui::black().opacity(SEARCH_DIM_ALPHA);
    for area in around_matches(pane, &mut matches) {
        window.paint_quad(fill(area, dim));
    }
}

fn around_matches(pane: Bounds<Pixels>, matches: &mut [Bounds<Pixels>]) -> Vec<Bounds<Pixels>> {
    matches.sort_by(|a, b| {
        let key = |found: &Bounds<Pixels>| (found.top(), found.left());
        key(a)
            .partial_cmp(&key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut areas = Vec::new();
    let mut push = |left: Pixels, top: Pixels, right: Pixels, bottom: Pixels| {
        if right > left && bottom > top {
            areas.push(Bounds::from_corners(
                gpui::point(left, top),
                gpui::point(right, bottom),
            ));
        }
    };
    let mut below = pane.top();
    for row in matches.chunk_by(|a, b| a.top() == b.top()) {
        let top = row[0].top().max(pane.top());
        let bottom = row[0].bottom().min(pane.bottom());
        push(pane.left(), below, pane.right(), top.min(pane.bottom()));
        let mut after = pane.left();
        for found in row {
            push(after, top, found.left().min(pane.right()), bottom);
            after = after.max(found.right());
        }
        push(after, top, pane.right(), bottom);
        below = below.max(bottom);
    }
    push(pane.left(), below, pane.right(), pane.bottom());
    areas
}

pub fn paint_search_outlines(layout: &LayoutState, geom: &CellGeometry, window: &mut Window) {
    for rect in &layout.search_outlines {
        let rect_bounds = geom.cell_span_bounds(rect.line, rect.col, rect.num_cols);
        window.paint_quad(
            outline(rect_bounds, rect.color, BorderStyle::Solid)
                .border_widths(px(1.))
                .corner_radii(px(2.)),
        );
    }
}

pub fn paint_hyperlink_underline(
    element: &TerminalElement,
    layout: &LayoutState,
    geom: &CellGeometry,
    window: &mut Window,
) {
    let Some((link_line, col_start, col_end)) = element.hovered_link_range else {
        return;
    };

    let display_offset = layout.display_offset as i32;
    let screen_line = link_line + display_offset;
    if screen_line < 0 || (screen_line as usize) >= layout.desired_rows {
        return;
    }

    let m = geom.metrics;
    let t = m.underline_thickness.max(1);
    let y = m
        .underline_position
        .min(m.cell_height + m.cell_height / 4 - t);
    let x0 = geom.x_device(col_start);
    let x1 = geom.x_device(col_end + 1);
    let y0 = geom.y_device(screen_line);
    window.paint_quad(fill(
        geom.device_rect(x0, y0 + y, x1 - x0, t),
        layout.link_text_color,
    ));
}

#[allow(clippy::too_many_arguments)]
pub fn paint_ime_preedit<H, F>(
    element: &TerminalElement,
    layout: &LayoutState,
    geom: &CellGeometry,
    font_size: Pixels,
    base_font: &Font,
    window: &mut Window,
    cx: &mut App,
    make_handler: F,
) where
    H: gpui::InputHandler,
    F: FnOnce(Option<Bounds<Pixels>>) -> H,
{
    if !element.focused {
        element
            .terminal_view
            .update(cx, |view, _| view.ime_caret.follow(None));
        return;
    }

    let CellGeometry {
        origin,
        cell_width,
        line_height,
        ..
    } = *geom;

    let cursor_bounds = layout.ime_cursor_bounds.map(|b| {
        Bounds::new(
            Point {
                x: b.origin.x + origin.x,
                y: b.origin.y + origin.y,
            },
            b.size,
        )
    });
    let handler = make_handler(cursor_bounds);
    window.handle_input(&element.focus_handle, handler, cx);
    if element
        .terminal_view
        .update(cx, |view, _| view.ime_caret.follow(cursor_bounds))
    {
        window.invalidate_character_coordinates();
    }

    if !element.ime_marked_text.is_empty()
        && let Some(cb) = cursor_bounds
    {
        let ime_run = TextRun {
            len: element.ime_marked_text.len(),
            font: base_font.clone(),
            color: layout.ime_text_color,
            background_color: None,
            underline: Some(gpui::UnderlineStyle {
                color: None,
                thickness: px(1.0),
                wavy: false,
            }),
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(element.ime_marked_text.clone()),
            font_size,
            &[ime_run],
            Some(cell_width),
        );
        let preedit_width = shaped.width();
        let preedit_bg = Bounds::new(
            cb.origin,
            gpui::Size {
                width: preedit_width,
                height: line_height,
            },
        );
        window.paint_quad(fill(preedit_bg, layout.ime_background));
        let _ = shaped.paint(cb.origin, line_height, TextAlign::Left, None, window, cx);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint_exit_overlay(
    layout: &LayoutState,
    geom: &CellGeometry,
    bounds: Bounds<Pixels>,
    font_size: Pixels,
    base_font: &Font,
    exit_fg: gpui::Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(code) = layout.exited else {
        return;
    };

    let CellGeometry {
        origin,
        line_height,
        ..
    } = *geom;

    let msg = match &layout.exit_signal {
        Some(sig) => format!("[Process terminated by signal: {sig}]"),
        None => format!(
            "[Process exited with code {}]",
            exit_code_text(i64::from(code))
        ),
    };
    let run = TextRun {
        len: msg.len(),
        font: base_font.clone(),
        color: exit_fg,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(msg), font_size, &[run], None);
    let text_width = shaped.width();
    let x = origin.x + (bounds.size.width - text_width) * 0.5;
    let y = origin.y + (bounds.size.height - line_height) * 0.5;
    let _ = shaped.paint(
        Point { x, y },
        line_height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

#[cfg(debug_assertions)]
pub fn paint_pixel_probe_overlay(layout: &LayoutState, geom: &CellGeometry, window: &mut Window) {
    let rows = layout.desired_rows;
    let cols = layout.desired_cols;
    if rows == 0 || cols == 0 {
        return;
    }

    let border_color = hsla(0.0, 1.0, 0.5, 0.3);
    let physical_one_px = 1.0 / window.scale_factor().max(1.0);
    let border_width = px(physical_one_px);

    for row in 0..rows {
        for col in 0..cols {
            let bounds = geom.cell_span_bounds(row as i32, col, 1);
            window.paint_quad(
                outline(bounds, border_color, BorderStyle::Solid).border_widths(border_width),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn area(left: f32, top: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
    }

    #[test]
    fn the_search_dim_covers_the_whole_pane_without_a_match() {
        let pane = area(5., 7., 200., 100.);
        assert_eq!(around_matches(pane, &mut []), [pane]);
    }

    #[test]
    fn the_search_dim_covers_every_point_once_except_the_matches() {
        let pane = area(0., 0., 100., 60.);
        let mut matches = [
            area(60., 20., 20., 10.),
            area(10., 20., 20., 10.),
            area(0., 30., 100., 10.),
            area(40., -5., 10., 10.),
            area(90., 55., 20., 10.),
        ];
        let areas = around_matches(pane, &mut matches);
        for x in 0..100 {
            for y in 0..60 {
                let at = point(px(x as f32 + 0.5), px(y as f32 + 0.5));
                let covers = areas.iter().filter(|area| area.contains(&at)).count();
                let found = matches.iter().any(|found| found.contains(&at));
                assert_eq!(covers, usize::from(!found), "at {at:?}");
            }
        }
    }
}
