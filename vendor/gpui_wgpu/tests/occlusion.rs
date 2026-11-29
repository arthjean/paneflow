#![cfg(target_os = "linux")]
#![cfg(feature = "test-support")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use gpui::{
    AtlasKey, Background, BorderStyle, Bounds, ContentMask, Corners, Edges, Hsla, ImageId,
    PlatformAtlas, Point, PolychromeSprite, Quad, RenderImageParams, ScaledPixels, Scene, Size,
};
use gpui_wgpu::WgpuHeadlessRenderer;
use gpui_wgpu::external_texture::ExternalImage;
use gpui_wgpu::external_texture::occlusion::{FramePages, Occlusion};
use gpui_wgpu::wgpu;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations_during(run: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|count| count.set(0));
    COUNTING.with(|counting| counting.set(true));
    run();
    COUNTING.with(|counting| counting.set(false));
    ALLOCATIONS.with(Cell::get)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: Point {
            x: ScaledPixels(x),
            y: ScaledPixels(y),
        },
        size: Size {
            width: ScaledPixels(width),
            height: ScaledPixels(height),
        },
    }
}

fn quad(order: u32, bounds: Bounds<ScaledPixels>, fill: bool, border: f32) -> Quad {
    Quad {
        order,
        border_style: BorderStyle::default(),
        bounds,
        content_mask: ContentMask { bounds },
        background: if fill {
            Background::from(Hsla::green())
        } else {
            Background::from(Hsla::transparent_black())
        },
        border_color: Hsla::red(),
        corner_radii: Corners::default(),
        border_widths: Edges::all(ScaledPixels(border)),
    }
}

fn scene(page: gpui::AtlasTile, extra: &[Quad]) -> Scene {
    let bounds = rect(100., 100., 400., 300.);
    let mut scene = Scene::default();
    scene.insert_primitive(quad(0, rect(0., 0., 800., 600.), true, 0.));
    scene.insert_primitive(PolychromeSprite {
        order: 1,
        pad: 0,
        tile: page,
        grayscale: false.into(),
        opacity: 1.0,
        bounds,
        content_mask: ContentMask { bounds },
        corner_radii: Corners::default(),
    });
    for quad in extra {
        scene.insert_primitive(quad.clone());
    }
    scene.finish();
    scene
}

fn texture(renderer: &WgpuHeadlessRenderer) -> wgpu::Texture {
    renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("occlusion test"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

#[test]
fn the_page_report_names_what_is_drawn_over_a_page_and_allocates_only_on_the_first_frame() {
    let renderer = WgpuHeadlessRenderer::new().unwrap();
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 20);
    let external = ExternalImage::register(id);
    external.insert_texture(1, texture(&renderer));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = atlas
        .get_or_insert_with(
            AtlasKey::Image(RenderImageParams {
                image_id: id,
                frame_index: 0,
            }),
            &mut || panic!("an external page was uploaded"),
        )
        .unwrap()
        .unwrap();

    let border_around = quad(2, rect(99., 99., 402., 302.), false, 1.);
    let beside = quad(3, rect(520., 100., 100., 100.), true, 0.);
    let menu = quad(4, rect(450., 380., 120., 80.), true, 0.);
    let transparent_over = quad(5, rect(150., 150., 50., 50.), false, 0.);

    let mut occlusion = Occlusion::default();
    let quiet = scene(tile.clone(), &[border_around.clone(), beside.clone()]);
    let pages = occlusion.compute(&quiet, |texture| atlas.is_external_texture(texture));
    assert_eq!(pages.len(), 1);
    assert!(!pages[0].covered, "a border around the page or a quad beside it covered it");

    let crossed = scene(tile.clone(), &[beside, menu, transparent_over.clone()]);
    let pages = occlusion.compute(&crossed, |texture| atlas.is_external_texture(texture));
    assert!(pages[0].covered, "a menu crossing the page did not cover it");

    let only_transparent = scene(tile.clone(), &[transparent_over]);
    let pages = occlusion.compute(&only_transparent, |texture| {
        atlas.is_external_texture(texture)
    });
    assert!(!pages[0].covered, "a quad that draws nothing covered the page");

    let mut pages = FramePages::default();
    pages.begin(&crossed, &atlas);
    let allocated = allocations_during(|| {
        pages.begin(&crossed, &atlas);
        pages.begin(&quiet, &atlas);
        pages.begin(&crossed, &atlas);
    });
    assert_eq!(allocated, 0, "computing the page report allocated after the first frame");
    assert!(external.report().covered);
}
