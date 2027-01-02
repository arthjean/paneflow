use std::sync::OnceLock;

use paneflow_tray::{Bar, Glyph, Pixels};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Resolvers, Tree};

const WHITE: &[u8] = include_bytes!("../../assets/icons/tray/white.svg");
const BLACK: &[u8] = include_bytes!("../../assets/icons/tray/black.svg");
const STOPPED_OPACITY: f32 = 0.45;
const DOT: [u8; 3] = [0xf5, 0xa5, 0x24];
const DOT_RADIUS: f32 = 0.22;
const DOT_GAP: f32 = 0.09;

fn logo(bar: Bar) -> Option<&'static Tree> {
    static TREES: OnceLock<[Option<Tree>; 2]> = OnceLock::new();
    let trees = TREES.get_or_init(|| {
        [WHITE, BLACK]
            .map(|svg| Tree::from_data(svg, &Options::default(), &Resolvers::default()).ok())
    });
    match bar {
        Bar::Dark => trees[0].as_ref(),
        Bar::Light => trees[1].as_ref(),
    }
}

pub(super) fn paint(glyph: Glyph, bar: Bar, side: u32) -> Option<Pixels> {
    let tree = logo(bar)?;
    let drawn = tree.root().abs_bounding_box()?;
    let room = side as f32;
    let scale = room / drawn.width().max(drawn.height());
    let place = |start: f32, length: f32| (room - length * scale) / 2. - start * scale;
    let mut pixmap = Pixmap::new(side, side)?;
    resvg::render(
        tree,
        Transform::from_row(
            scale,
            0.,
            0.,
            scale,
            place(drawn.x(), drawn.width()),
            place(drawn.y(), drawn.height()),
        ),
        &mut pixmap.as_mut(),
    );
    let mut rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    match glyph {
        Glyph::Running => {}
        Glyph::Stopped => {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel[3] = scaled(pixel[3], STOPPED_OPACITY);
            }
        }
        Glyph::Attention => mark(&mut rgba, side),
    }
    Some(Pixels { side, rgba })
}

fn scaled(value: u8, by: f32) -> u8 {
    (f32::from(value) * by).round() as u8
}

fn mark(rgba: &mut [u8], side: u32) {
    let room = side as f32;
    let radius = room * DOT_RADIUS;
    let center = room - radius;
    for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32 % side) as f32 + 0.5;
        let y = (index as u32 / side) as f32 + 0.5;
        let distance = (x - center).hypot(y - center);
        let covered = |radius: f32| (radius - distance + 0.5).clamp(0., 1.);
        let dot = covered(radius);
        if dot > 0. {
            *pixel = [DOT[0], DOT[1], DOT[2], scaled(u8::MAX, dot)];
        } else {
            pixel[3] = scaled(pixel[3], 1. - covered(radius + room * DOT_GAP));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strongest(pixels: &Pixels) -> [u8; 4] {
        *pixels
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .max_by_key(|pixel| pixel[3])
            .unwrap()
    }

    #[test]
    fn the_logo_is_white_on_a_dark_bar_and_black_on_a_light_one() {
        for side in [16, 20, 24, 32, 36, 48] {
            let on_dark = paint(Glyph::Running, Bar::Dark, side).unwrap();
            let on_light = paint(Glyph::Running, Bar::Light, side).unwrap();
            assert_eq!(on_dark.rgba.len(), (side * side * 4) as usize);
            assert_eq!(strongest(&on_dark), [255, 255, 255, 255], "{side}");
            assert_eq!(strongest(&on_light), [18, 18, 20, 255], "{side}");
        }
    }

    #[test]
    fn a_stopped_server_dims_the_logo_and_an_issue_adds_a_dot() {
        let stopped = paint(Glyph::Stopped, Bar::Dark, 32).unwrap();
        assert_eq!(strongest(&stopped), [255, 255, 255, 115]);
        let attention = paint(Glyph::Attention, Bar::Dark, 32).unwrap();
        let dot = 4 * (25 * 32 + 25);
        assert_eq!(attention.rgba[dot..dot + 4], [DOT[0], DOT[1], DOT[2], 255]);
    }
}
