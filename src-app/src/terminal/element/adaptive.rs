use gpui::{Hsla, Rgba};

use super::oklab::{Oklab, oklab_to_linear_srgb};
use crate::theme::ColorPalette;

fn linear(color: Rgba) -> [f32; 3] {
    [color.r, color.g, color.b].map(|v| libm::powf(v.clamp(0., 1.), 2.2))
}

fn luminance(color: Rgba) -> f32 {
    let [r, g, b] = linear(color);
    r * 0.2126 + g * 0.7152 + b * 0.0722
}

fn perceptual(color: Rgba) -> Oklab {
    let [r, g, b] = linear(color);
    let [l, m, s] = [
        r * 0.412_221_46 + g * 0.536_332_55 + b * 0.051_445_995,
        r * 0.211_903_5 + g * 0.680_699_5 + b * 0.107_396_96,
        r * 0.088_302_46 + g * 0.281_718_85 + b * 0.629_978_7,
    ]
    .map(|v| libm::powf(v, 1. / 3.));
    Oklab {
        l: l * 0.210_454_26 + m * 0.793_617_8 - s * 0.004_072_047,
        a: l * 1.977_998_5 - m * 2.428_592_2 + s * 0.450_593_7,
        b: l * 0.025_904_037 + m * 0.782_771_77 - s * 0.808_675_77,
    }
}

fn candidate(lightness: f32, chroma: f32, hue: f32, alpha: f32) -> Rgba {
    let (sin, cos) = libm::sincosf(hue);
    let convert = |c: f32| {
        let (r, g, b) = oklab_to_linear_srgb(Oklab {
            l: lightness,
            a: c * cos,
            b: c * sin,
        });
        let valid = [r, g, b].iter().all(|v| (-0.0001..=1.0001).contains(v));
        let [r, g, b] = [r, g, b].map(|v| libm::powf(v.clamp(0., 1.), 1. / 2.2));
        (Rgba { r, g, b, a: alpha }, valid)
    };
    let (mut best, valid) = convert(chroma);
    if !valid {
        let (mut low, mut high) = (0., chroma);
        for _ in 0..16 {
            let mid = (low + high) * 0.5;
            let (rgb, valid) = convert(mid);
            if valid {
                low = mid;
                best = rgb;
            } else {
                high = mid;
            }
        }
    }
    best
}

fn adjust(source: Hsla, background: f32, ratio: f32) -> Hsla {
    let readable = |rgb| {
        let y = luminance(rgb);
        (y.max(background) + 0.05) / (y.min(background) + 0.05) >= ratio
    };
    let rgb = Rgba::from(source);
    if readable(rgb) {
        return source;
    }
    let lab = perceptual(rgb);
    let chroma = (lab.a * lab.a + lab.b * lab.b).sqrt();
    let hue = if chroma < 1e-5 {
        0.
    } else {
        libm::atan2f(lab.b, lab.a)
    };
    let target = if background < 0.21 { 1. } else { 0. };
    for step in 1..=100 {
        let t = step as f32 / 100.;
        let color = candidate(
            lab.l + (target - lab.l) * t,
            chroma * (1. - 0.35 * t),
            hue,
            rgb.a,
        );
        if readable(color) {
            return color.into();
        }
    }
    candidate(target, 0., hue, rgb.a).into()
}

pub(crate) fn legible_on(color: Hsla, background: Hsla) -> Hsla {
    adjust(color, luminance(background.into()), 4.5)
}

pub(crate) fn adapt_colors(theme: &mut ColorPalette) {
    let background = luminance(theme.background.into());
    theme.foreground = adjust(theme.foreground, background, 4.5);
    for (index, color) in theme.colors.iter_mut().enumerate() {
        let preserve = if background < 0.21 {
            index == 0
        } else {
            matches!(index, 7 | 15)
        };
        if !preserve {
            *color = adjust(*color, background, 3.);
        }
    }
}
