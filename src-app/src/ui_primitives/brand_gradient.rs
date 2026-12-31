use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Corners, IntoElement, Pixels, RenderImage, Styled, canvas, point, px, size,
};

use super::squircle::squircle_svg_path;

const TEXTURE: &str = "icons/brand-gradient.webp";

type RasterKey = (u32, u32, u32);

thread_local! {
    static RASTERS: RefCell<HashMap<RasterKey, Option<Arc<RenderImage>>>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn brand_gradient_fill(radius: Pixels) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scale = window.scale_factor();
            let (placed, width, height) = crate::device_svg::snap_to_device(bounds, scale);
            let Some(image) = raster(width, height, radius * scale) else {
                return;
            };
            if let Err(error) =
                window.paint_image(placed, placed, Corners::default(), image, 0, false)
            {
                log::warn!("brand gradient: {error:#}");
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn raster(width: u32, height: u32, radius: Pixels) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    RASTERS.with(|rasters| {
        rasters
            .borrow_mut()
            .entry((width, height, f32::from(radius).to_bits()))
            .or_insert_with(|| {
                crate::device_svg::rasterize_source(&scene(width, height, radius), width, height)
            })
            .clone()
    })
}

fn scene(width: u32, height: u32, radius: Pixels) -> String {
    let bounds = Bounds::new(
        point(px(0.), px(0.)),
        size(px(width as f32), px(height as f32)),
    );
    let contour = squircle_svg_path(bounds, radius);
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
        <clipPath id="contour"><path d="{contour}"/></clipPath>
        <g clip-path="url(#contour)">
            <image href="{TEXTURE}" width="{width}" height="{height}" preserveAspectRatio="none"/>
        </g>
    </svg>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_colors_fill_the_button_inside_its_rounded_corners() {
        let (width, height) = (180, 28);
        let image = raster(width, height, px(14.)).expect("the gradient texture is bundled");
        let bytes = image.as_bytes(0).unwrap();
        let bgra = |x: u32, y: u32| {
            let start = ((y * width + x) * 4) as usize;
            <[u8; 4]>::try_from(&bytes[start..start + 4]).unwrap()
        };
        for (x, y) in [
            (0, 0),
            (width - 1, 0),
            (0, height - 1),
            (width - 1, height - 1),
        ] {
            assert_eq!(bgra(x, y)[3], 0, "corner {x},{y} stays clear");
        }
        let [blue, _, red, alpha] = bgra(4, height / 2);
        assert_eq!(alpha, 255);
        assert!(blue > red, "the leading edge is the blue of the logo");
        let [blue, _, red, alpha] = bgra(width - 5, height / 2);
        assert_eq!(alpha, 255);
        assert!(red > blue, "the trailing edge is the orange of the logo");
    }
}
