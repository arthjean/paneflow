use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Corners, IntoElement, Pixels, RenderImage, Size, Styled, Window, canvas,
    point, px, size,
};

type RasterKey = (&'static str, u32, u32);

const MAX_OVERSAMPLING: u32 = 8;

thread_local! {
    static TREES: RefCell<HashMap<&'static str, Option<Arc<resvg::usvg::Tree>>>> =
        RefCell::new(HashMap::new());
    static RASTERS: RefCell<HashMap<RasterKey, Option<Arc<RenderImage>>>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn stretched_device_svg(path: &'static str, stretch: Size<f32>) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_device_svg(path, bounds, stretch, window),
    )
    .size_full()
    .into_any_element()
}

fn paint_device_svg(
    path: &'static str,
    bounds: Bounds<Pixels>,
    stretch: Size<f32>,
    window: &mut Window,
) {
    let Some((placed, image)) =
        stretched_device_raster(path, bounds, stretch, window.scale_factor())
    else {
        return;
    };
    if let Err(error) = window.paint_image(placed, placed, Corners::default(), image, 0, false) {
        log::warn!("device svg {path}: {error:#}");
    }
}

pub(crate) fn stretched_device_raster(
    path: &'static str,
    area: Bounds<Pixels>,
    stretch: Size<f32>,
    scale_factor: f32,
) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
    let tree = parsed_tree(path)?;
    let intrinsic = tree.size();
    let wide = intrinsic.width() * stretch.width;
    let tall = intrinsic.height() * stretch.height;
    let fit = (f32::from(area.size.width) / wide).min(f32::from(area.size.height) / tall);
    let shown = size(px(wide * fit), px(tall * fit));
    let origin = area.origin
        + point(
            (area.size.width - shown.width) / 2.,
            (area.size.height - shown.height) / 2.,
        );
    let (placed, width, height) = snap_to_device(Bounds::new(origin, shown), scale_factor);
    if width == 0 || height == 0 {
        return None;
    }
    let image = RASTERS.with(|rasters| {
        rasters
            .borrow_mut()
            .entry((path, width, height))
            .or_insert_with(|| rasterize(&tree, width, height))
            .clone()
    })?;
    Some((placed, image))
}

pub(crate) fn snap_to_device(
    bounds: Bounds<Pixels>,
    scale_factor: f32,
) -> (Bounds<Pixels>, u32, u32) {
    let device = |logical: Pixels| (f32::from(logical) * scale_factor).round();
    let left = device(bounds.left());
    let top = device(bounds.top());
    let right = device(bounds.right()).max(left);
    let bottom = device(bounds.bottom()).max(top);
    let logical = |value: f32| px(value / scale_factor);
    (
        Bounds::from_corners(
            point(logical(left), logical(top)),
            point(logical(right), logical(bottom)),
        ),
        (right - left) as u32,
        (bottom - top) as u32,
    )
}

fn parsed_tree(path: &'static str) -> Option<Arc<resvg::usvg::Tree>> {
    TREES.with(|trees| {
        trees
            .borrow_mut()
            .entry(path)
            .or_insert_with(|| {
                let data = crate::assets::Assets::get(path)?.data;
                resvg::usvg::Tree::from_data(&data, &Default::default(), &Default::default())
                    .map(Arc::new)
                    .inspect_err(|error| log::warn!("device svg {path}: {error}"))
                    .ok()
            })
            .clone()
    })
}

pub(crate) fn rasterize_source(source: &str, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let resolvers = resvg::usvg::Resolvers {
        image_href: resvg::usvg::ImageHrefResolver {
            resolve_string: Box::new(|path, options, _| {
                let data = crate::assets::Assets::get(path)?.data.into_owned();
                if path.ends_with(".svg") {
                    let tree = resvg::usvg::Tree::from_data(&data, options, &Default::default());
                    return tree.ok().map(resvg::usvg::ImageKind::SVG);
                }
                Some(resvg::usvg::ImageKind::WEBP(Arc::new(data)))
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(source, &Default::default(), &resolvers)
        .inspect_err(|error| log::warn!("device svg: {error}"))
        .ok()?;
    rasterize(&tree, width, height)
}

fn bitmap_texels_per_pixel(
    group: &resvg::usvg::Group,
    to_device: resvg::tiny_skia::Transform,
) -> f32 {
    use resvg::usvg::{ImageKind, Node};

    group
        .children()
        .iter()
        .map(|node| match node {
            Node::Group(group) => bitmap_texels_per_pixel(group, to_device),
            Node::Image(image) => {
                let placed = to_device.pre_concat(image.abs_transform());
                if let ImageKind::SVG(nested) = image.kind() {
                    return bitmap_texels_per_pixel(nested.root(), placed);
                }
                let (across, down) = placed.get_scale();
                1. / across.min(down).max(f32::EPSILON)
            }
            Node::Path(_) | Node::Text(_) => 1.,
        })
        .fold(1., f32::max)
}

fn averaged_bgra(pixmap: &resvg::tiny_skia::Pixmap, block: u32) -> Vec<u8> {
    let block = block as usize;
    let stride = pixmap.width() as usize * 4;
    let samples = (block * block) as u32;
    let mut bgra = Vec::with_capacity(pixmap.data().len() / (block * block));
    for rows in pixmap.data().chunks_exact(stride * block) {
        for left in (0..stride).step_by(block * 4) {
            let mut sum = [0_u32; 4];
            for row in rows.chunks_exact(stride) {
                for pixel in row[left..left + block * 4].as_chunks::<4>().0 {
                    for (total, channel) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*channel);
                    }
                }
            }
            let [red, green, blue, alpha] = sum;
            let straight = |channel: u32| {
                (channel * 255 + alpha / 2)
                    .checked_div(alpha)
                    .map_or(0, |value| value.min(255) as u8)
            };
            bgra.extend_from_slice(&[
                straight(blue),
                straight(green),
                straight(red),
                ((alpha + samples / 2) / samples) as u8,
            ]);
        }
    }
    bgra
}

fn rasterize(tree: &resvg::usvg::Tree, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let intrinsic = tree.size();
    let fit = resvg::tiny_skia::Transform::from_scale(
        width as f32 / intrinsic.width(),
        height as f32 / intrinsic.height(),
    );
    let detail = bitmap_texels_per_pixel(tree.root(), fit);
    let oversampling = ((detail - 0.01).ceil() as u32).clamp(1, MAX_OVERSAMPLING);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width * oversampling, height * oversampling)?;
    resvg::render(
        tree,
        fit.post_scale(oversampling as f32, oversampling as f32),
        &mut pixmap.as_mut(),
    );
    let bgra = averaged_bgra(&pixmap, oversampling);
    let buffer = ::image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new([::image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device_raster(
        path: &'static str,
        area: Bounds<Pixels>,
        scale_factor: f32,
    ) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
        stretched_device_raster(path, area, size(1., 1.), scale_factor)
    }

    #[test]
    fn a_badge_tile_is_rasterized_at_the_exact_device_size_it_is_painted_at() {
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            for offset in [0.0_f32, 0.3, 0.5, 0.71] {
                let area = Bounds::new(
                    point(px(40. + offset), px(7. + offset)),
                    size(px(28.), px(24.)),
                );
                for path in [
                    "icons/tiles/claude-code.svg",
                    "icons/tiles/claude-code-dark.svg",
                ] {
                    let (placed, image) = device_raster(path, area, scale).expect(path);
                    let device = placed.scale(scale);
                    for edge in [
                        device.origin.x.0,
                        device.origin.y.0,
                        device.size.width.0,
                        device.size.height.0,
                    ] {
                        assert!(
                            (edge - edge.round()).abs() < 1e-3,
                            "{path} at {scale}x, offset {offset}: edge {edge} is off the pixel grid"
                        );
                    }
                    let texture = image.size(0);
                    assert_eq!(
                        (texture.width.0, texture.height.0),
                        (
                            device.size.width.0.round() as i32,
                            device.size.height.0.round() as i32
                        ),
                        "{path} at {scale}x, offset {offset}: one texel per device pixel"
                    );
                    let aspect = texture.width.0 as f32 / texture.height.0 as f32;
                    assert!(
                        (aspect - 120. / 94.).abs() < 0.06,
                        "{path} at {scale}x keeps its aspect: {aspect}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_stretched_tile_keeps_its_base_fit_and_scales_each_axis_on_its_own() {
        let area = Bounds::new(point(px(0.), px(0.)), size(px(120.), px(94.)));
        let path = "icons/tiles/claude-code.svg";
        let (plain, _) = device_raster(path, area, 1.).expect(path);
        assert_eq!(plain.size, size(px(120.), px(94.)));
        let squashed_area = Bounds::new(point(px(0.), px(0.)), size(px(132.), px(84.6)));
        let (squashed, image) =
            stretched_device_raster(path, squashed_area, size(1.1, 0.9), 1.).expect(path);
        assert_eq!(squashed.size, size(px(132.), px(85.)));
        let texture = image.size(0);
        assert_eq!((texture.width.0, texture.height.0), (132, 85));
    }

    fn alpha(image: &RenderImage) -> ::image::GrayImage {
        let side = image.size(0);
        let opacity = image
            .as_bytes(0)
            .expect("one frame")
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect();
        ::image::GrayImage::from_raw(side.width.0 as u32, side.height.0 as u32, opacity)
            .expect("one alpha byte per pixel")
    }

    #[test]
    fn the_app_icon_keeps_smooth_edges_at_every_size_it_is_drawn_at() {
        use crate::window_chrome::title_bar::{APP_ICON, APP_ICON_LARGE};

        let square = |side: u32| {
            Bounds::new(
                point(px(0.), px(0.)),
                size(px(side as f32), px(side as f32)),
            )
        };
        for (path, artwork, sides) in [
            (APP_ICON, 96, [16, 20, 24, 32]),
            (APP_ICON_LARGE, 512, [44, 80, 120, 192]),
        ] {
            let (_, full) = device_raster(path, square(artwork), 1.).expect(path);
            let full = alpha(&full);
            for side in sides {
                let (_, drawn) = device_raster(path, square(side), 1.).expect(path);
                let smooth = ::image::imageops::resize(
                    &full,
                    side,
                    side,
                    ::image::imageops::FilterType::Triangle,
                );
                let roughest = alpha(&drawn)
                    .iter()
                    .zip(smooth.iter())
                    .map(|(drawn, smooth)| drawn.abs_diff(*smooth))
                    .max()
                    .unwrap_or(0);
                assert!(
                    roughest <= 48,
                    "{path} at {side} px strays from its smooth edge by {roughest}"
                );
            }
        }
    }

    #[test]
    fn a_missing_asset_paints_nothing() {
        let area = Bounds::new(point(px(0.), px(0.)), size(px(28.), px(24.)));
        assert!(device_raster("icons/absent.svg", area, 1.0).is_none());
    }
}
