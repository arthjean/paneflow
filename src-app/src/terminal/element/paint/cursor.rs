use gpui::{
    App, BorderStyle, Bounds, ContentMask, Font, FontStyle, FontWeight, Hsla, PathBuilder, Pixels,
    Point, SharedString, TextRun, Window, fill, outline,
};

use super::super::LayoutState;
use super::super::geometry::CellGeometry;
use crate::terminal::types::CursorShape;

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
    let cols = if cursor.wide { 2 } else { 1 };
    let m = geom.metrics;
    let x0 = geom.x_device(cursor.col);
    let y0 = geom.y_device(cursor.line);
    let w = geom.x_device(cursor.col + cols) - x0;
    let h = geom.y_device(cursor.line + 1) - y0;
    let translated = |x, y, width, height| {
        let mut bounds = geom.device_rect(x, y, width, height);
        bounds.origin += shift;
        bounds
    };
    if w <= 0 || h <= 0 {
        return;
    }
    let t = m.cursor_thickness.max(1);
    let color = cursor.color;
    let moving = shift != Point::default();
    let fill_body = |window: &mut Window, bounds| paint_body(window, bounds, color, None, moving);

    #[cfg(test)]
    PAINTED_CURSOR.set(Some(translated(x0, y0, w, h).origin));

    match cursor.shape {
        CursorShape::Vintage => {
            let height = ((h as f32 * 0.28).round() as i32).max(t * 2).min(h);
            fill_body(window, translated(x0, y0 + h - height, w, height));
        }
        CursorShape::Block => {
            let block = translated(x0, y0, w, h);
            fill_body(window, block);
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
                let clip = moving.then_some(ContentMask { bounds: block });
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
        CursorShape::Beam => {
            let x = x0 - (t + 1) / 2;
            fill_body(window, translated(x, y0, t, h));
        }
        CursorShape::Underline => {
            let y = m.underline_position.min(h + h / 4 - t);
            fill_body(window, translated(x0, y0 + y, w, t));
        }
        CursorShape::DoubleUnderline => {
            let y = m.underline_position.min(h + h / 4 - 2 * t);
            fill_body(window, translated(x0, y0 + (y - t).max(0), w, t));
            fill_body(window, translated(x0, y0 + y + t, w, t));
        }
        CursorShape::HollowBlock => {
            paint_body(
                window,
                translated(x0, y0, w, h),
                color,
                Some(geom.logical(t)),
                moving,
            );
        }
        CursorShape::Hidden => {}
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
