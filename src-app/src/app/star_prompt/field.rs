use std::sync::LazyLock;

use gpui::{
    AnyElement, Bounds, IntoElement, Styled, TransformationMatrix, canvas, point, px, size,
};

use crate::ui_primitives::reduce_motion;

struct Layer {
    name: &'static str,
    mask: String,
    opacity: f32,
    duration: f32,
    phase: f32,
    dots: [(u8, u8); 6],
}

static LAYERS: LazyLock<[Layer; 3]> = LazyLock::new(|| {
    [
        Layer {
            name: "star-field-far",
            mask: dot_mask(0.6),
            opacity: 0.6,
            duration: 2.9,
            phase: 0.7,
            dots: [(8, 55), (23, 65), (29, 45), (50, 37), (72, 75), (87, 69)],
        },
        Layer {
            name: "star-field-middle",
            mask: dot_mask(0.8),
            opacity: 0.8,
            duration: 2.2,
            phase: 3.2,
            dots: [(18, 25), (42, 63), (56, 68), (60, 32), (82, 28), (90, 76)],
        },
        Layer {
            name: "star-field-near",
            mask: dot_mask(1.0),
            opacity: 0.9,
            duration: 1.7,
            phase: 1.2,
            dots: [(4, 37), (13, 72), (36, 28), (48, 43), (66, 49), (78, 62)],
        },
    ]
});

fn dot_mask(radius: f32) -> String {
    let core = radius / 3.;
    let edge = (radius + 0.4) / 3.;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="6">
        <defs><radialGradient id="dot">
            <stop offset="{core}" stop-opacity="0.721569"/>
            <stop offset="{edge}" stop-opacity="0.058824"/>
            <stop offset="1" stop-opacity="0"/>
        </radialGradient></defs>
        <circle cx="3" cy="3" r="3" fill="url(#dot)"/>
    </svg>"#
    )
}

fn css_ease_in_out(progress: f32) -> f32 {
    let mut t = progress;
    for _ in 0..4 {
        let x = t * (1.26 + t * (-0.78 + 0.52 * t));
        let derivative = 1.26 - 1.56 * t * (1. - t);
        t -= (x - progress) / derivative;
    }
    t * t * (3. - 2. * t)
}

impl Layer {
    fn offset(&self, seconds: f32) -> f32 {
        let cycle = ((seconds + self.phase) / self.duration).rem_euclid(2.);
        6. * css_ease_in_out(1. - (1. - cycle).abs()) - 3.
    }
}

pub(crate) fn stars(
    id: &'static str,
    label: gpui::TextLayout,
    glyph_width: gpui::Pixels,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> AnyElement {
    let start = *window
        .use_keyed_state(id, cx, |_, _| std::time::Instant::now())
        .read(cx);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let (seconds, reveal) = if reduce_motion() {
                (0., 1.)
            } else {
                if window.is_window_active() {
                    window.request_animation_frame();
                }
                let elapsed = start.elapsed().as_secs_f32();
                (
                    elapsed,
                    css_ease_in_out(((elapsed - 0.15) / 0.35).clamp(0., 1.)),
                )
            };
            let mut text = label.bounds();
            text.origin.x -= glyph_width;
            text.size.width += glyph_width;
            for layer in LAYERS.iter() {
                let dy = layer.offset(seconds);
                let transform = TransformationMatrix::unit()
                    .translate(point(px(0.), px(dy)).scale(window.scale_factor()));
                for (x, y) in layer.dots {
                    let center = bounds.origin
                        + point(
                            bounds.size.width * (f32::from(x) / 100.),
                            bounds.size.height * (f32::from(y) / 100.),
                        );
                    let distance_x = (center.x - text.center().x).abs() - text.size.width / 2.;
                    let distance_y = (center.y + px(dy) - text.center().y).abs() - px(6.);
                    let visibility = (distance_x.max(distance_y) / px(4.)).clamp(0., 1.);
                    if visibility == 0. {
                        continue;
                    }
                    let _ = window.paint_svg(
                        Bounds::new(center - point(px(3.), px(3.)), size(px(6.), px(6.))),
                        layer.name.into(),
                        Some(layer.mask.as_bytes()),
                        transform,
                        gpui::white().opacity(layer.opacity * reveal * visibility),
                        cx,
                    );
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_start_out_of_phase_and_reverse_at_both_ends() {
        for (layer, initial) in LAYERS.iter().zip([-2.278854, 0.467753, 1.919936]) {
            assert!((layer.offset(0.) - initial).abs() < 0.0001);
            let start = 2. * layer.duration - layer.phase;
            for (step, expected) in [(0., -3.), (0.5, 0.), (1., 3.), (1.5, 0.), (2., -3.)] {
                let offset = layer.offset(start + step * layer.duration);
                assert!((offset - expected).abs() < 0.0001);
            }
        }
    }
}
