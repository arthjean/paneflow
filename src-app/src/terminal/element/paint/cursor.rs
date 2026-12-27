use gpui::{
    App, BorderStyle, Bounds, ContentMask, Font, FontStyle, FontWeight, Hsla, PathBuilder, Pixels,
    Point, SharedString, TextRun, Window, fill, outline,
};

use super::super::geometry::CellGeometry;
use super::super::{CursorInfo, LayoutState};
use crate::terminal::types::CursorShape;

struct CursorBody {
    main: Bounds<Pixels>,
    second: Option<Bounds<Pixels>>,
}

fn cursor_body(cursor: &CursorInfo, geom: &CellGeometry) -> Option<CursorBody> {
    let cols = if cursor.wide { 2 } else { 1 };
    let x = geom.x_device(cursor.col);
    let y = geom.y_device(cursor.line);
    let w = geom.x_device(cursor.col + cols) - x;
    let h = geom.y_device(cursor.line + 1) - y;
    if w <= 0 || h <= 0 {
        return None;
    }

    let metrics = geom.metrics;
    let thickness = metrics.cursor_thickness.max(1);
    let rect = |x, y, w, h| geom.device_rect(x, y, w, h);
    let (main, second) = match cursor.shape {
        CursorShape::Vintage => {
            let height = ((h as f32 * 0.28).round() as i32).max(thickness * 2).min(h);
            (rect(x, y + h - height, w, height), None)
        }
        CursorShape::Block | CursorShape::HollowBlock => (rect(x, y, w, h), None),
        CursorShape::Beam => (rect(x - (thickness + 1) / 2, y, thickness, h), None),
        CursorShape::Underline => {
            let baseline = metrics.underline_position.min(h + h / 4 - thickness);
            (rect(x, y + baseline, w, thickness), None)
        }
        CursorShape::DoubleUnderline => {
            let baseline = metrics.underline_position.min(h + h / 4 - 2 * thickness);
            (
                rect(x, y + (baseline - thickness).max(0), w, thickness),
                Some(rect(x, y + baseline + thickness, w, thickness)),
            )
        }
        CursorShape::Hidden => return None,
    };
    Some(CursorBody { main, second })
}

pub(in crate::terminal::element) fn effect_bounds(
    layout: &LayoutState,
    geom: &CellGeometry,
) -> Option<Bounds<Pixels>> {
    let body = cursor_body(layout.cursor.as_ref()?, geom)?;
    Some(
        body.second
            .map_or(body.main, |second| body.main.union(&second)),
    )
}

pub fn paint_cursor(
    layout: &LayoutState,
    geom: &CellGeometry,
    base_font: &Font,
    font_size: Pixels,
    shift: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(cursor) = &layout.cursor else {
        return;
    };
    let Some(body) = cursor_body(cursor, geom) else {
        return;
    };
    let translated = |mut bounds: Bounds<Pixels>| {
        bounds.origin += shift;
        bounds
    };
    let color = cursor.color;
    let moving = shift != Point::default();
    let fill_body = |window: &mut Window, bounds| paint_body(window, bounds, color, None, moving);
    let main = translated(body.main);

    #[cfg(test)]
    PAINTED_CURSOR.set(Some(geom.cell_origin(cursor.line, cursor.col) + shift));

    match cursor.shape {
        CursorShape::Block => {
            fill_body(window, main);
            if let Some(ch) = cursor.text {
                let mut cursor_font = base_font.clone();
                if cursor.bold {
                    cursor_font.weight = FontWeight::BOLD;
                }
                if cursor.italic {
                    cursor_font.style = FontStyle::Italic;
                }
                let cursor_font = super::display_font_for_intensity(&cursor_font, base_font.weight);
                let text = SharedString::from(ch.to_string());
                let text_color = cursor.text_color;
                let shaped = window.text_system().shape_line(
                    text.clone(),
                    font_size,
                    &[TextRun {
                        len: text.len(),
                        font: cursor_font,
                        color: text_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    Some(geom.cell_width),
                );
                let clip = moving.then_some(ContentMask { bounds: main });
                window.with_content_mask(clip, |window| {
                    super::text::paint_shaped_line(
                        &shaped,
                        geom.cell_origin(cursor.line, cursor.col),
                        text_color,
                        geom,
                        layout.color_emoji_enabled,
                        window,
                        cx,
                    );
                });
            }
        }
        CursorShape::HollowBlock => {
            paint_body(
                window,
                main,
                color,
                Some(geom.logical(geom.metrics.cursor_thickness.max(1))),
                moving,
            );
        }
        _ => {
            fill_body(window, main);
            if let Some(second) = body.second {
                fill_body(window, translated(second));
            }
        }
    }
}

fn paint_body(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    color: Hsla,
    stroke: Option<Pixels>,
    moving: bool,
) {
    if !moving {
        window.paint_quad(match stroke {
            Some(thickness) => outline(bounds, color, BorderStyle::Solid).border_widths(thickness),
            None => fill(bounds, color),
        });
        return;
    }

    let (mut path, rect) = match stroke {
        Some(thickness) => (
            PathBuilder::stroke(thickness),
            bounds.inset(thickness / 2.0),
        ),
        None => (PathBuilder::fill(), bounds),
    };
    path.add_polygon(
        &[
            rect.origin,
            rect.top_right(),
            rect.bottom_right(),
            rect.bottom_left(),
        ],
        true,
    );
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
thread_local! {
    static PAINTED_CURSOR: std::cell::Cell<Option<gpui::Point<Pixels>>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn take_painted_cursor() -> Option<gpui::Point<Pixels>> {
    PAINTED_CURSOR.take()
}
