use gpui::{
    Bounds, ContentMask, Hsla, Pixels, Window, fill, linear_color_stop, linear_gradient, point,
    size,
};

use super::super::LayoutState;
use super::super::geometry::CellGeometry;

const COPY_FLASH_PEAK_ALPHA: f32 = 0.6;
const COPY_FLASH_BAND_SHARE: f32 = 0.18;
const COPY_FLASH_MIN_HALF_CELLS: f32 = 3.0;
const COPY_FLASH_MAX_HALF_CELLS: f32 = 12.0;

pub fn paint_selection(layout: &LayoutState, geom: &CellGeometry, window: &mut Window) {
    for rect in &layout.selection_rects {
        let rect_bounds = geom.cell_span_bounds(rect.line, rect.col, rect.num_cols);
        window.paint_quad(fill(rect_bounds, rect.color));
    }
}

fn ease_out_cubic(progress: f32) -> f32 {
    1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3)
}

fn copy_flash_band(span_left: f32, span_right: f32, cell_width: f32, progress: f32) -> (f32, f32) {
    let half = ((span_right - span_left) * COPY_FLASH_BAND_SHARE).clamp(
        cell_width * COPY_FLASH_MIN_HALF_CELLS,
        cell_width * COPY_FLASH_MAX_HALF_CELLS,
    );
    let travel = span_right - span_left + 2.0 * half;
    let center = span_left - half + ease_out_cubic(progress) * travel;
    (center, half)
}

pub fn paint_copy_flash(
    layout: &LayoutState,
    geom: &CellGeometry,
    progress: f32,
    window: &mut Window,
) {
    let Some(first_col) = layout.selection_rects.iter().map(|rect| rect.col).min() else {
        return;
    };
    let last_col = layout
        .selection_rects
        .iter()
        .map(|rect| rect.col + rect.num_cols)
        .max()
        .unwrap_or(first_col);
    let span = geom.cell_span_bounds(0, first_col, last_col.saturating_sub(first_col));
    let (center, half) = copy_flash_band(
        f32::from(span.left()),
        f32::from(span.right()),
        f32::from(geom.cell_width),
        progress,
    );
    let glint = Hsla {
        a: COPY_FLASH_PEAK_ALPHA,
        ..gpui::white()
    };
    let clear = Hsla { a: 0.0, ..glint };
    for rect in &layout.selection_rects {
        let row = geom.cell_span_bounds(rect.line, rect.col, rect.num_cols);
        let rise = band_half(row, center - half, half);
        let fall = band_half(row, center, half);
        window.with_content_mask(Some(ContentMask { bounds: row }), |window| {
            window.paint_quad(fill(
                rise,
                linear_gradient(
                    90.,
                    linear_color_stop(clear, 0.),
                    linear_color_stop(glint, 1.),
                ),
            ));
            window.paint_quad(fill(
                fall,
                linear_gradient(
                    90.,
                    linear_color_stop(glint, 0.),
                    linear_color_stop(clear, 1.),
                ),
            ));
        });
    }
}

fn band_half(row: Bounds<Pixels>, left: f32, width: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(gpui::px(left), row.origin.y),
        size: size(gpui::px(width), row.size.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_flash_band_enters_from_the_left_and_leaves_past_the_right() {
        let (start, half) = copy_flash_band(100.0, 500.0, 8.0, 0.0);
        assert_eq!(start + half, 100.0);
        let (end, half) = copy_flash_band(100.0, 500.0, 8.0, 1.0);
        assert_eq!(end - half, 500.0);
        let (middle, _) = copy_flash_band(100.0, 500.0, 8.0, 0.5);
        assert!(start < middle && middle < end);
    }

    #[test]
    fn the_copy_flash_band_stays_a_few_cells_wide_on_short_and_long_spans() {
        let (_, short) = copy_flash_band(0.0, 16.0, 8.0, 0.5);
        assert_eq!(short, 8.0 * COPY_FLASH_MIN_HALF_CELLS);
        let (_, long) = copy_flash_band(0.0, 8.0 * 220.0, 8.0, 0.5);
        assert_eq!(long, 8.0 * COPY_FLASH_MAX_HALF_CELLS);
    }
}
