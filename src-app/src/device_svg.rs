use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Corners, IntoElement, Pixels, RenderImage, Size, Styled, Window, canvas,
    point, px, size,
};

type RasterKey = (&'static str, u32, u32);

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
                resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default())
                    .map(Arc::new)
                    .inspect_err(|error| log::warn!("device svg {path}: {error}"))
                    .ok()
            })
            .clone()
    })
}

pub(crate) fn rasterize_source(source: &str, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let options = resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_string: Box::new(|path, _| {
                let data = crate::assets::Assets::get(path)?.data.into_owned();
                if path.ends_with(".svg") {
                    let tree = resvg::usvg::Tree::from_data(&data, &Default::default());
                    return tree.ok().map(resvg::usvg::ImageKind::SVG);
                }
                Some(resvg::usvg::ImageKind::WEBP(Arc::new(data)))
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(source, &options)
        .inspect_err(|error| log::warn!("device svg: {error}"))
        .ok()?;
    rasterize(&tree, width, height)
}

fn rasterize(tree: &resvg::usvg::Tree, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    let intrinsic = tree.size();
    resvg::render(
        tree,
        resvg::tiny_skia::Transform::from_scale(
            width as f32 / intrinsic.width(),
            height as f32 / intrinsic.height(),
        ),
        &mut pixmap.as_mut(),
    );
    let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in pixmap.pixels() {
        let color = pixel.demultiply();
        bgra.extend_from_slice(&[color.blue(), color.green(), color.red(), color.alpha()]);
    }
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

    #[test]
    fn a_missing_asset_paints_nothing() {
        let area = Bounds::new(point(px(0.), px(0.)), size(px(28.), px(24.)));
        assert!(device_raster("icons/absent.svg", area, 1.0).is_none());
    }
}
