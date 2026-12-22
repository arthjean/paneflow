use gpui::{LineCap, LineJoin, PathBuilder, PathStyle, Pixels, StrokeOptions};

pub(crate) fn round_stroke_options(width: Pixels) -> StrokeOptions {
    StrokeOptions {
        line_width: f32::from(width),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..StrokeOptions::default()
    }
}

pub(crate) fn stroke_with(options: StrokeOptions) -> PathBuilder {
    PathBuilder::stroke(gpui::px(options.line_width)).with_style(PathStyle::Stroke(options))
}
