#![cfg(target_os = "linux")]
#![cfg(feature = "test-support")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_wgpu::wgpu;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

use gpui::{
    AtlasKey, AtlasTile, ContentMask, Corners, DevicePixels, ImageId, PlatformAtlas,
    PlatformHeadlessRenderer, Point, PolychromeSprite, RenderImageParams, Scene, Size,
};

use gpui::Bounds;
use gpui_wgpu::external_texture::{DRM_FORMAT_ARGB8888, DmabufPlane, DmabufTexture, ExternalImage};
use gpui_wgpu::{WgpuAtlas, WgpuHeadlessRenderer};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLUE_AS_BGRA: [u8; 4] = [255, 0, 0, 255];
const EDGE: u32 = 8;

fn key(id: ImageId) -> AtlasKey {
    AtlasKey::Image(RenderImageParams {
        image_id: id,
        frame_index: 0,
    })
}

fn filled(renderer: &WgpuHeadlessRenderer, rgba: [u8; 4]) -> wgpu::Texture {
    let device = renderer.device();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("external texture test"),
        size: wgpu::Extent3d {
            width: EDGE,
            height: EDGE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let pixels: Vec<u8> = (0..EDGE * EDGE).flat_map(|_| rgba).collect();
    renderer.queue().write_texture(
        texture.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(EDGE * 4),
            rows_per_image: None,
        },
        texture.size(),
    );
    texture
}

fn draw(renderer: &mut WgpuHeadlessRenderer, tile: AtlasTile) -> anyhow::Result<[u8; 4]> {
    let scene = sprite_scene(tile);
    let size = Size {
        width: DevicePixels(EDGE as i32),
        height: DevicePixels(EDGE as i32),
    };
    let image = renderer.render_scene_to_image(&scene, size)?;
    Ok(image.get_pixel(EDGE / 2, EDGE / 2).0)
}

fn sprite_scene(tile: AtlasTile) -> Scene {
    let bounds = Bounds {
        origin: Point::default(),
        size: Size {
            width: (EDGE as f32).into(),
            height: (EDGE as f32).into(),
        },
    };
    let mut scene = Scene::default();
    scene.insert_primitive(PolychromeSprite {
        order: 0,
        pad: 0,
        tile,
        grayscale: false.into(),
        opacity: 1.0,
        bounds,
        content_mask: ContentMask { bounds },
        corner_radii: Corners::default(),
    });
    scene.finish();
    scene
}

fn external_tile(atlas: &WgpuAtlas, id: ImageId) -> anyhow::Result<AtlasTile> {
    let built = AtomicBool::new(false);
    let tile = atlas.get_or_insert_with(key(id), &mut || {
        built.store(true, Ordering::SeqCst);
        Ok(None)
    });
    assert!(
        !built.load(Ordering::SeqCst),
        "the build closure ran for an external image"
    );
    tile?.ok_or_else(|| anyhow::anyhow!("no tile"))
}

fn close(actual: [u8; 4], expected: [u8; 4]) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| actual.abs_diff(expected) <= 3)
}

#[test]
fn a_registered_image_draws_its_texture_and_after_unregistering_uploads_again()
-> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 1);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());

    let tile = external_tile(&atlas, id)?;
    assert_eq!(
        tile.bounds.size,
        Size {
            width: DevicePixels(EDGE as i32),
            height: DevicePixels(EDGE as i32),
        }
    );
    assert!(close(draw(&mut renderer, tile.clone())?, RED));
    assert!(atlas.get_texture_info(tile.texture_id).is_some());

    drop(external);
    let _ = draw(&mut renderer, tile.clone())?;
    assert!(atlas.get_texture_info(tile.texture_id).is_none());

    let built = AtomicUsize::new(0);
    let uploaded = atlas
        .get_or_insert_with(key(id), &mut || {
            built.fetch_add(1, Ordering::SeqCst);
            let pixels: Vec<u8> = (0..EDGE * EDGE).flat_map(|_| BLUE_AS_BGRA).collect();
            Ok(Some((
                Size {
                    width: DevicePixels(EDGE as i32),
                    height: DevicePixels(EDGE as i32),
                },
                Cow::Owned(pixels),
            )))
        })?
        .ok_or_else(|| anyhow::anyhow!("no uploaded tile"))?;
    assert_eq!(built.load(Ordering::SeqCst), 1);
    assert_ne!(uploaded.texture_id, tile.texture_id);
    let drawn = draw(&mut renderer, uploaded)?;
    assert!(close(drawn, BLUE), "the uploaded tile drew {drawn:?}");
    Ok(())
}

#[test]
fn a_shown_texture_is_released_once_another_is_shown_and_the_gpu_is_done()
-> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 2);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    external.insert_texture(2, filled(&renderer, BLUE));
    let (released, releases) = mpsc::channel();
    let first = released.clone();
    assert!(external.show(1, Box::new(move || {
        let _ = first.send(1);
    })).is_ok());
    let tile = external_tile(&atlas, id)?;
    assert!(close(draw(&mut renderer, tile.clone())?, RED));
    assert!(releases.try_recv().is_err());

    let second = released.clone();
    assert!(external.show(2, Box::new(move || {
        let _ = second.send(2);
    })).is_ok());
    let tile = external_tile(&atlas, id)?;
    let drawn = draw(&mut renderer, tile.clone())?;
    assert!(close(drawn, BLUE), "the second texture drew {drawn:?}");
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    assert_eq!(releases.try_recv().ok(), Some(1));
    assert!(releases.try_recv().is_err());
    assert!(external.show(7, Box::new(|| {})).is_err());
    Ok(())
}

#[test]
fn textures_registered_from_another_thread_reach_the_renderer_thread() -> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 3);
    let source = filled(&renderer, RED);
    let (ready, registered) = mpsc::channel();
    let registering = std::thread::spawn(move || {
        let external = ExternalImage::register(id);
        external.insert_texture(1, source);
        assert!(external.show(1, Box::new(|| {})).is_ok());
        let _ = ready.send(());
        external
    });
    let mut drawn = None;
    for _ in 0..10_000 {
        atlas.before_frame();
        if let Some(Ok(tile)) = atlas
            .get_or_insert_with(key(id), &mut || Ok(None))
            .transpose()
            && registered.try_recv().is_ok()
        {
            drawn = Some(tile);
            break;
        }
        std::thread::yield_now();
    }
    let external = registering
        .join()
        .map_err(|_| anyhow::anyhow!("the registering thread panicked"))?;
    let tile = match drawn {
        Some(tile) => tile,
        None => external_tile(&atlas, id)?,
    };
    assert!(close(draw(&mut renderer, tile)?, RED));
    drop(external);
    Ok(())
}

#[test]
fn a_frame_the_device_cannot_import_fails_with_a_reason_and_draws_nothing()
-> anyhow::Result<()> {
    let renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 4);
    let external = ExternalImage::register(id);
    let file = tempfile_fd()?;
    external.insert(
        1,
        DmabufTexture {
            width: EDGE,
            height: EDGE,
            fourcc: DRM_FORMAT_ARGB8888,
            modifier: 0x00ff_ffff_ffff_fffe,
            planes: vec![DmabufPlane {
                fd: file,
                offset: 0,
                stride: EDGE * 4,
            }],
        },
    );
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let built = AtomicBool::new(false);
    let result = atlas.get_or_insert_with(key(id), &mut || {
        built.store(true, Ordering::SeqCst);
        Ok(None)
    });
    assert!(result.is_err());
    assert!(!built.load(Ordering::SeqCst));
    let reason = external.failure().unwrap_or_default();
    assert!(!reason.is_empty(), "no failure reason was recorded");
    Ok(())
}

#[test]
fn after_device_loss_the_registered_texture_is_imported_again() -> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 5);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = external_tile(&atlas, id)?;
    assert!(close(draw(&mut renderer, tile.clone())?, RED));
    atlas.handle_device_lost(renderer.context());
    assert!(atlas.get_texture_info(tile.texture_id).is_none());
    let tile = external_tile(&atlas, id)?;
    assert!(close(draw(&mut renderer, tile)?, RED));
    Ok(())
}

fn tempfile_fd() -> anyhow::Result<std::os::fd::OwnedFd> {
    let file = std::fs::File::open("/dev/null")?;
    Ok(file.into())
}

fn draw_page(
    renderer: &mut WgpuHeadlessRenderer,
    tile: AtlasTile,
    menu: bool,
) -> anyhow::Result<image::RgbaImage> {
    use gpui::{Background, BorderStyle, Edges, Hsla, Quad, ScaledPixels};
    let bounds = Bounds {
        origin: Point::default(),
        size: Size {
            width: (EDGE as f32).into(),
            height: (EDGE as f32).into(),
        },
    };
    let mut scene = Scene::default();
    scene.insert_primitive(PolychromeSprite {
        order: 0,
        pad: 0,
        tile,
        grayscale: false.into(),
        opacity: 1.0,
        bounds,
        content_mask: ContentMask { bounds },
        corner_radii: Corners::default(),
    });
    if menu {
        let menu_bounds = Bounds {
            origin: Point::default(),
            size: Size {
                width: ScaledPixels(2.),
                height: ScaledPixels(2.),
            },
        };
        scene.insert_primitive(Quad {
            order: 1,
            border_style: BorderStyle::default(),
            bounds: menu_bounds,
            content_mask: ContentMask {
                bounds: menu_bounds,
            },
            background: Background::from(Hsla::green()),
            border_color: Hsla::transparent_black(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
        });
    }
    scene.finish();
    let size = Size {
        width: DevicePixels(EDGE as i32),
        height: DevicePixels(EDGE as i32),
    };
    renderer.render_scene_to_image(&scene, size)
}

#[test]
fn a_delegated_page_is_left_to_the_compositor_until_something_is_drawn_over_it()
-> anyhow::Result<()> {
    use gpui_wgpu::external_texture::{Report, set_report_hook};
    use std::sync::Mutex;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 6);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = external_tile(&atlas, id)?;
    let seen: Arc<Mutex<Vec<Report>>> = Arc::default();
    let hooked = Arc::clone(&seen);
    set_report_hook(Some(Arc::new(move |image, report| {
        if image == id {
            hooked.lock().unwrap().push(report);
        }
    })));

    external.set_delegated(true);
    let alone = draw_page(&mut renderer, tile.clone(), false)?;
    let report = external.report();
    assert!(report.in_scene && !report.covered && !report.drawn, "{report:?}");
    assert!(
        !close(alone.get_pixel(6, 6).0, RED),
        "a delegated page was drawn by the window"
    );

    let crossed = draw_page(&mut renderer, tile.clone(), true)?;
    let report = external.report();
    assert!(report.in_scene && report.covered && report.drawn, "{report:?}");
    assert!(close(crossed.get_pixel(6, 6).0, RED));

    external.set_delegated(false);
    let kept = draw_page(&mut renderer, tile.clone(), false)?;
    let report = external.report();
    assert!(report.in_scene && !report.covered && report.drawn, "{report:?}");
    assert!(close(kept.get_pixel(6, 6).0, RED));

    set_report_hook(None);
    let reports = seen.lock().unwrap().clone();
    assert_eq!(
        reports
            .iter()
            .map(|report| (report.covered, report.drawn))
            .collect::<Vec<_>>(),
        [(false, false), (true, true), (false, true)]
    );
    assert!(reports.windows(2).all(|pair| pair[1].frame > pair[0].frame));
    Ok(())
}

#[test]
fn a_frame_the_window_never_sampled_is_released_as_soon_as_the_next_is_shown()
-> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 7);
    let external = ExternalImage::register(id);
    for (key, color) in [(1, RED), (2, BLUE), (3, RED)] {
        external.insert_texture(key, filled(&renderer, color));
    }
    let (released, releases) = mpsc::channel();
    let send = |slot: u64| {
        let released = released.clone();
        Box::new(move || {
            let _ = released.send(slot);
        }) as Box<dyn FnOnce() + Send>
    };
    assert!(external.show(1, send(1)).is_ok());
    assert!(external.show(2, send(2)).is_ok());
    assert_eq!(releases.try_recv().ok(), Some(1));

    let tile = external_tile(&atlas, id)?;
    assert!(close(draw(&mut renderer, tile)?, BLUE));
    assert!(external.show(3, send(3)).is_ok());
    assert!(
        releases.try_recv().is_err(),
        "a sampled frame was released before the GPU was done with it"
    );
    let tile = external_tile(&atlas, id)?;
    let _ = draw(&mut renderer, tile)?;
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    assert_eq!(releases.try_recv().ok(), Some(2));
    drop(external);
    assert!(releases.try_recv().is_err());
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    Ok(())
}

fn quad(order: u32, x: f32, y: f32, edge: f32, color: gpui::Hsla) -> gpui::Quad {
    use gpui::{Background, BorderStyle, Edges, Hsla, ScaledPixels};
    let bounds = Bounds {
        origin: Point {
            x: ScaledPixels(x),
            y: ScaledPixels(y),
        },
        size: Size {
            width: ScaledPixels(edge),
            height: ScaledPixels(edge),
        },
    };
    gpui::Quad {
        order,
        border_style: BorderStyle::default(),
        bounds,
        content_mask: ContentMask { bounds },
        background: Background::from(color),
        border_color: Hsla::transparent_black(),
        corner_radii: Corners::default(),
        border_widths: Edges::default(),
    }
}

fn draw_below(
    renderer: &mut WgpuHeadlessRenderer,
    tile: AtlasTile,
) -> anyhow::Result<image::RgbaImage> {
    use gpui::{Hsla, ScaledPixels};
    let page = Bounds {
        origin: Point {
            x: ScaledPixels(2.),
            y: ScaledPixels(2.),
        },
        size: Size {
            width: ScaledPixels(12.),
            height: ScaledPixels(12.),
        },
    };
    let mut scene = Scene::default();
    scene.insert_primitive(quad(0, 0., 0., 16., Hsla::blue()));
    scene.insert_primitive(PolychromeSprite {
        order: 1,
        pad: 0,
        tile,
        grayscale: false.into(),
        opacity: 1.0,
        bounds: page,
        content_mask: ContentMask { bounds: page },
        corner_radii: Corners::all(ScaledPixels(4.)),
    });
    scene.insert_primitive(quad(2, 9., 9., 3., Hsla::green()));
    scene.finish();
    renderer.render_scene_to_image(
        &scene,
        Size {
            width: DevicePixels(16),
            height: DevicePixels(16),
        },
    )
}

#[test]
fn a_page_below_the_window_is_punched_to_transparent_pixels_under_what_the_window_draws_above()
-> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new_transparent()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 8);
    let external = ExternalImage::register(id);
    external.set_underlay(true);
    external.set_delegated(true);
    let tile = external_tile(&atlas, id)?;
    let image = draw_below(&mut renderer, tile.clone())?;
    let report = external.report();
    assert!(
        report.in_scene && report.punched && !report.drawn,
        "{report:?}"
    );
    assert_eq!(image.get_pixel(7, 7).0[3], 0, "the page area was not punched");
    assert_eq!(image.get_pixel(12, 7).0[3], 0, "the page area was not punched");
    let menu = image.get_pixel(10, 10).0;
    assert!(
        menu[3] == 255 && menu[1] > 100 && menu[0] < 5 && menu[2] < 5,
        "the menu above the page: {menu:?}"
    );
    let outside = image.get_pixel(0, 0).0;
    assert!(close(outside, [0, 0, 255, 255]), "the shell outside: {outside:?}");
    let corner = image.get_pixel(2, 2).0;
    assert!(
        corner[3] > 200 && corner[2] > 200,
        "the rounded corner kept the window's pixels: {corner:?}"
    );

    external.insert_texture(1, filled(&renderer, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = external_tile(&atlas, id)?;
    let image = draw_below(&mut renderer, tile.clone())?;
    assert_eq!(image.get_pixel(7, 7).0[3], 0, "a page with a frame was drawn");

    let mut opaque = WgpuHeadlessRenderer::new()?;
    let tile = external_tile(&opaque.atlas().clone(), id)?;
    let image = draw_below(&mut opaque, tile)?;
    let report = external.report();
    assert!(!report.punched && report.drawn, "{report:?}");
    assert!(close(image.get_pixel(7, 7).0, RED), "an opaque window left a hole");
    Ok(())
}

fn empty_frame(renderer: &mut WgpuHeadlessRenderer) -> anyhow::Result<()> {
    let mut scene = Scene::default();
    scene.finish();
    renderer.render_scene_to_image(
        &scene,
        Size {
            width: DevicePixels(EDGE as i32),
            height: DevicePixels(EDGE as i32),
        },
    )?;
    Ok(())
}

#[test]
fn the_window_lets_go_of_a_page_texture_whenever_it_stops_sampling_it() -> anyhow::Result<()> {
    use gpui_wgpu::external_texture::take_handovers;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 40);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    external.insert_texture(2, filled(&renderer, BLUE));

    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = external_tile(&atlas, id)?;
    draw(&mut renderer, tile.clone())?;
    assert_eq!(take_handovers(id), [(1, true)]);

    external.hide();
    draw(&mut renderer, tile.clone())?;
    assert_eq!(
        take_handovers(id),
        [(1, false)],
        "a hidden page kept the texture it last sampled"
    );

    assert!(external.show(1, Box::new(|| {})).is_ok());
    draw(&mut renderer, tile.clone())?;
    assert_eq!(
        take_handovers(id),
        [(1, true)],
        "a page shown again sampled its texture without taking it back"
    );

    assert!(external.show(2, Box::new(|| {})).is_ok());
    draw(&mut renderer, tile.clone())?;
    assert_eq!(take_handovers(id), [(1, false), (2, true)]);

    empty_frame(&mut renderer)?;
    assert_eq!(
        take_handovers(id),
        [(2, false)],
        "a window that stopped drawing the page kept its texture"
    );
    draw(&mut renderer, tile.clone())?;
    assert_eq!(take_handovers(id), [(2, true)]);

    drop(external);
    draw(&mut renderer, tile)?;
    assert_eq!(
        take_handovers(id),
        [(2, false)],
        "an unregistered page kept the texture it last sampled"
    );
    Ok(())
}

#[test]
fn a_slot_goes_back_to_the_host_only_once_every_window_that_held_it_let_it_go()
-> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let first = renderer.atlas().clone();
    let second = WgpuAtlas::new(
        renderer.device().clone(),
        renderer.queue().clone(),
        wgpu::TextureFormat::Bgra8Unorm,
    );
    let id = ImageId(usize::MAX - 42);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    external.insert_texture(2, filled(&renderer, BLUE));
    let (released, releases) = mpsc::channel();
    let sender = released.clone();
    assert!(external.show(1, Box::new(move || {
        let _ = sender.send(1);
    })).is_ok());
    draw(&mut renderer, external_tile(&first, id)?)?;
    second.before_scene(&sprite_scene(external_tile(&second, id)?), |_| true);

    let sender = released.clone();
    assert!(external.show(2, Box::new(move || {
        let _ = sender.send(2);
    })).is_ok());
    second.before_scene(&sprite_scene(external_tile(&second, id)?), |_| true);
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    assert!(
        releases.try_recv().is_err(),
        "slot 1 went back to the host while the first window still held it"
    );

    empty_frame(&mut renderer)?;
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    assert_eq!(releases.try_recv().ok(), Some(1));
    assert!(releases.try_recv().is_err());

    drop(second);
    drop(external);
    empty_frame(&mut renderer)?;
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    assert_eq!(
        releases.try_recv().ok(),
        Some(2),
        "a closed window kept slot 2 from the host"
    );
    Ok(())
}

#[test]
fn clearing_the_atlas_lets_go_of_a_page_texture_before_taking_it_again() -> anyhow::Result<()> {
    use gpui_wgpu::external_texture::take_handovers;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 41);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let tile = external_tile(&atlas, id)?;
    draw(&mut renderer, tile.clone())?;
    assert_eq!(take_handovers(id), [(1, true)]);

    atlas.clear();
    draw(&mut renderer, tile)?;
    assert_eq!(
        take_handovers(id),
        [(1, false), (1, true)],
        "the cleared atlas took the texture again without letting it go"
    );
    drop(external);
    Ok(())
}

fn released_by(released: &mpsc::Sender<u64>, slot: u64) -> Box<dyn FnOnce() + Send> {
    let released = released.clone();
    Box::new(move || {
        let _ = released.send(slot);
    })
}

fn settle(renderer: &mut WgpuHeadlessRenderer) -> anyhow::Result<()> {
    for _ in 0..2 {
        empty_frame(renderer)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    Ok(())
}

#[test]
fn a_device_loss_right_after_the_window_let_go_of_a_page_still_returns_its_slot()
-> anyhow::Result<()> {
    for (index, cleared) in [(0usize, false), (1, true)] {
        let mut renderer = WgpuHeadlessRenderer::new()?;
        let atlas = renderer.atlas().clone();
        let id = ImageId(usize::MAX - 43 - index);
        let external = ExternalImage::register(id);
        external.insert_texture(1, filled(&renderer, RED));
        external.insert_texture(2, filled(&renderer, BLUE));
        let (released, releases) = mpsc::channel();
        assert!(external.show(1, released_by(&released, 1)).is_ok());
        draw(&mut renderer, external_tile(&atlas, id)?)?;
        if cleared {
            atlas.clear();
        } else {
            atlas.remove(&key(id));
        }
        atlas.handle_device_lost(renderer.context());
        assert!(external.show(2, released_by(&released, 2)).is_ok());
        draw(&mut renderer, external_tile(&atlas, id)?)?;
        settle(&mut renderer)?;
        assert_eq!(
            releases.try_recv().ok(),
            Some(1),
            "slot 1 never went back to the host after a device loss (cleared: {cleared})"
        );
    }
    Ok(())
}

#[test]
fn a_page_the_window_punches_or_leaves_to_the_compositor_takes_no_texture() -> anyhow::Result<()> {
    use gpui_wgpu::external_texture::take_handovers;
    let mut renderer = WgpuHeadlessRenderer::new_transparent()?;
    let atlas = renderer.atlas().clone();
    let id = ImageId(usize::MAX - 45);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&renderer, RED));
    external.insert_texture(2, filled(&renderer, BLUE));
    external.insert_texture(3, filled(&renderer, RED));
    let (released, releases) = mpsc::channel();
    assert!(external.show(1, released_by(&released, 1)).is_ok());
    draw_below(&mut renderer, external_tile(&atlas, id)?)?;
    assert!(external.report().drawn);
    assert_eq!(take_handovers(id), [(1, true)]);

    external.set_underlay(true);
    external.set_delegated(true);
    draw_below(&mut renderer, external_tile(&atlas, id)?)?;
    let report = external.report();
    assert!(report.punched && !report.drawn, "{report:?}");
    assert_eq!(
        take_handovers(id),
        [(1, false)],
        "a punched page kept the texture it no longer samples"
    );
    let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());

    assert!(external.show(2, released_by(&released, 2)).is_ok());
    assert_eq!(
        releases.try_recv().ok(),
        Some(1),
        "slot 1 waited for the window's next frame although the window stopped sampling it"
    );
    draw_below(&mut renderer, external_tile(&atlas, id)?)?;
    assert!(take_handovers(id).is_empty(), "a punched page took a texture");
    assert!(external.show(3, released_by(&released, 3)).is_ok());
    assert_eq!(
        releases.try_recv().ok(),
        Some(2),
        "a slot the window punched was kept from the host"
    );
    Ok(())
}

#[test]
fn a_window_that_no_longer_draws_a_page_leaves_its_report_to_the_window_that_does()
-> anyhow::Result<()> {
    use gpui_wgpu::external_texture::{Report, set_report_hook};
    use std::sync::{Arc, Mutex};
    let mut first = WgpuHeadlessRenderer::new()?;
    let mut second = WgpuHeadlessRenderer::new()?;
    let id = ImageId(usize::MAX - 60);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&first, RED));
    assert!(external.show(1, Box::new(|| {})).is_ok());
    let seen: Arc<Mutex<Vec<(ImageId, Report)>>> = Arc::default();
    let log = Arc::clone(&seen);
    set_report_hook(Some(Arc::new(move |image, report| {
        log.lock().unwrap().push((image, report));
    })));
    let take = |seen: &Arc<Mutex<Vec<(ImageId, Report)>>>| -> Vec<Report> {
        seen.lock()
            .unwrap()
            .drain(..)
            .filter(|(image, _)| *image == id)
            .map(|(_, report)| report)
            .collect()
    };

    let first_atlas = first.atlas().clone();
    draw(&mut first, external_tile(&first_atlas, id)?)?;
    assert!(take(&seen).iter().all(|report| report.in_scene));

    external.set_delegated(true);
    let second_atlas = second.atlas().clone();
    draw(&mut second, external_tile(&second_atlas, id)?)?;
    assert!(take(&seen).iter().all(|report| report.in_scene && !report.covered));

    empty_frame(&mut first)?;
    let from_first = take(&seen);
    assert!(
        from_first.is_empty(),
        "the first window, which no longer draws the page, reported it: {from_first:?}"
    );
    assert!(external.report().in_scene);

    empty_frame(&mut second)?;
    let from_second = take(&seen);
    set_report_hook(None);
    assert!(
        !from_second.is_empty() && from_second.iter().all(|report| !report.in_scene),
        "the last window to drop the page did not report it gone: {from_second:?}"
    );
    Ok(())
}

#[test]
fn an_older_let_go_never_returns_a_slot_a_frame_still_on_the_gpu_samples() -> anyhow::Result<()> {
    const EDGE_PX: i32 = 1024;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    for round in 0..3usize {
        let id = ImageId(usize::MAX - 70 - round);
        let external = ExternalImage::register(id);
        external.insert_texture(1, filled(&renderer, RED));
        external.insert_texture(2, filled(&renderer, RED));
        let (released, releases) = mpsc::channel();
        assert!(external.show(1, released_by(&released, 1)).is_ok());
        let tile = external_tile(&atlas, id)?;
        let bounds = Bounds {
            origin: Point::default(),
            size: Size {
                width: (EDGE_PX as f32).into(),
                height: (EDGE_PX as f32).into(),
            },
        };
        let mut heavy = Scene::default();
        for order in 0..64 {
            heavy.insert_primitive(PolychromeSprite {
                order,
                pad: 0,
                tile: tile.clone(),
                grayscale: false.into(),
                opacity: 0.5,
                bounds,
                content_mask: ContentMask { bounds },
                corner_radii: Corners::default(),
            });
        }
        heavy.finish();
        let mut empty = Scene::default();
        empty.finish();
        let size = Size {
            width: DevicePixels(EDGE_PX),
            height: DevicePixels(EDGE_PX),
        };

        renderer.render_scene(&heavy, size)?;
        let first = renderer.queue().submit(std::iter::empty());
        atlas.before_scene(&empty, |_| true);
        renderer.render_scene(&heavy, size)?;
        let _ = renderer.device().poll(wgpu::PollType::Wait {
            submission_index: Some(first),
            timeout: None,
        });
        atlas.before_scene(&empty, |_| true);
        assert!(external.show(2, released_by(&released, 2)).is_ok());
        let at_once = releases.try_recv().ok();
        let in_flight = !renderer
            .device()
            .poll(wgpu::PollType::Poll)
            .map(|status| status.is_queue_empty())
            .unwrap_or(true);
        assert!(
            !(at_once.is_some() && in_flight),
            "round {round}: slot 1 went back to the host while a frame that samples it was still on the GPU"
        );
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        drop(external);
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    Ok(())
}

fn heavy_scene_of(tiles: &[AtlasTile], edge: f32, layers: u32) -> Scene {
    let bounds = Bounds {
        origin: Point::default(),
        size: Size {
            width: edge.into(),
            height: edge.into(),
        },
    };
    let mut scene = Scene::default();
    let mut order = 0;
    for tile in tiles {
        for _ in 0..layers {
            scene.insert_primitive(PolychromeSprite {
                order,
                pad: 0,
                tile: tile.clone(),
                grayscale: false.into(),
                opacity: 0.5,
                bounds,
                content_mask: ContentMask { bounds },
                corner_radii: Corners::default(),
            });
            order += 1;
        }
    }
    scene.finish();
    scene
}


fn in_flight(renderer: &WgpuHeadlessRenderer) -> bool {
    !renderer
        .device()
        .poll(wgpu::PollType::Poll)
        .map(|status| status.is_queue_empty())
        .unwrap_or(true)
}

#[test]
fn a_release_owed_after_an_older_let_go_waits_for_every_frame_that_sampled_its_slot()
-> anyhow::Result<()> {
    const EDGE_PX: i32 = 2048;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let size = Size {
        width: DevicePixels(EDGE_PX),
        height: DevicePixels(EDGE_PX),
    };
    let mut empty = Scene::default();
    empty.finish();
    let mut outcomes = Vec::new();
    for round in 0..6usize {
        let id = ImageId(usize::MAX - 300 - round);
        let external = ExternalImage::register(id);
        external.insert_texture(1, filled(&renderer, RED));
        external.insert_texture(2, filled(&renderer, RED));
        let (released, releases) = mpsc::channel();
        let sender = released.clone();
        assert!(external.show(1, Box::new(move || { let _ = sender.send(1u64); })).is_ok());
        let tile = external_tile(&atlas, id)?;
        let heavy = heavy_scene_of(&[tile.clone()], EDGE_PX as f32, 256);

        renderer.render_scene(&heavy, size)?;
        let first = renderer.queue().submit(std::iter::empty());
        atlas.before_scene(&empty, |_| true);
        renderer.render_scene(&heavy, size)?;
        atlas.before_scene(&empty, |_| true);
        let sender = released.clone();
        assert!(external.show(2, Box::new(move || { let _ = sender.send(2u64); })).is_ok());
        let at_show = releases.try_recv().ok();
        let _ = renderer.device().poll(wgpu::PollType::Wait {
            submission_index: Some(first),
            timeout: None,
        });
        let after_older = releases.try_recv().ok();
        let after_older_any = after_older;
        let still = in_flight(&renderer);
        outcomes.push((at_show.or(after_older).is_some(), still));
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        if at_show.or(after_older_any).is_none() {
            renderer.render_scene(&empty, size)?;
            let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
            renderer.render_scene(&empty, size)?;
            let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
            assert_eq!(releases.try_recv().ok(), Some(1), "round {round}: slot 1 never went back to the host");
        }
        drop(external);
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(
        !outcomes.iter().any(|(released, still)| *released && *still),
        "a slot went back to the host while a frame that sampled it was still on the GPU: {outcomes:?}"
    );
    Ok(())
}

#[test]
fn another_pages_let_go_never_pays_a_slot_a_frame_still_on_the_gpu_samples()
-> anyhow::Result<()> {
    const EDGE_PX: i32 = 2048;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let size = Size {
        width: DevicePixels(EDGE_PX),
        height: DevicePixels(EDGE_PX),
    };
    let mut empty = Scene::default();
    empty.finish();
    let mut outcomes = Vec::new();
    for round in 0..6usize {
        let page = ImageId(usize::MAX - 400 - 2 * round);
        let other = ImageId(usize::MAX - 401 - 2 * round);
        let external = ExternalImage::register(page);
        let second = ExternalImage::register(other);
        external.insert_texture(1, filled(&renderer, RED));
        external.insert_texture(2, filled(&renderer, RED));
        second.insert_texture(1, filled(&renderer, BLUE));
        let (released, releases) = mpsc::channel();
        let sender = released.clone();
        assert!(external.show(1, Box::new(move || { let _ = sender.send(1u64); })).is_ok());
        assert!(second.show(1, Box::new(|| {})).is_ok());
        let page_tile = external_tile(&atlas, page)?;
        let other_tile = external_tile(&atlas, other)?;

        renderer.render_scene(&heavy_scene_of(&[page_tile.clone(), other_tile.clone()], EDGE_PX as f32, 128), size)?;
        let first = renderer.queue().submit(std::iter::empty());
        renderer.render_scene(&heavy_scene_of(&[page_tile.clone()], EDGE_PX as f32, 256), size)?;
        atlas.before_scene(&empty, |_| true);
        let sender = released.clone();
        assert!(external.show(2, Box::new(move || { let _ = sender.send(2u64); })).is_ok());
        let at_show = releases.try_recv().ok();
        let _ = renderer.device().poll(wgpu::PollType::Wait {
            submission_index: Some(first),
            timeout: None,
        });
        let after_other = releases.try_recv().ok();
        let after_older_any = after_other;
        let still = in_flight(&renderer);
        outcomes.push((at_show.or(after_other).is_some(), still));
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        if at_show.or(after_older_any).is_none() {
            renderer.render_scene(&empty, size)?;
            let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
            renderer.render_scene(&empty, size)?;
            let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
            assert_eq!(releases.try_recv().ok(), Some(1), "round {round}: slot 1 never went back to the host");
        }
        drop(external);
        drop(second);
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(
        !outcomes.iter().any(|(released, still)| *released && *still),
        "a slot went back to the host while a frame that sampled it was still on the GPU: {outcomes:?}"
    );
    Ok(())
}

#[test]
fn a_closed_window_lets_go_of_the_page_textures_it_held_and_their_slots_go_back()
-> anyhow::Result<()> {
    use gpui_wgpu::external_texture::take_handovers;
    let mut staying = WgpuHeadlessRenderer::new()?;
    let mut closing = WgpuHeadlessRenderer::new()?;
    let id = ImageId(usize::MAX - 500);
    let external = ExternalImage::register(id);
    external.insert_texture(1, filled(&staying, RED));
    external.insert_texture(2, filled(&staying, RED));
    let (released, releases) = mpsc::channel();
    let sender = released.clone();
    assert!(external.show(1, Box::new(move || { let _ = sender.send(1u64); })).is_ok());
    let closing_atlas = closing.atlas().clone();
    draw(&mut closing, external_tile(&closing_atlas, id)?)?;
    drop(closing_atlas);
    let _ = take_handovers(id);

    drop(closing);
    assert_eq!(
        take_handovers(id),
        [(1, false)],
        "the closed window dropped its hold on slot 1 without letting it go"
    );
    let sender = released.clone();
    assert!(external.show(2, Box::new(move || { let _ = sender.send(2u64); })).is_ok());
    empty_frame(&mut staying)?;
    let _ = staying.device().poll(wgpu::PollType::wait_indefinitely());
    empty_frame(&mut staying)?;
    assert_eq!(releases.try_recv().ok(), Some(1), "slot 1 never went back to the host");
    Ok(())
}

#[test]
fn a_let_go_waited_on_by_another_page_leaves_the_slot_of_the_frame_drawn_after_it()
-> anyhow::Result<()> {
    const EDGE_PX: i32 = 2048;
    let mut renderer = WgpuHeadlessRenderer::new()?;
    let atlas = renderer.atlas().clone();
    let size = Size {
        width: DevicePixels(EDGE_PX),
        height: DevicePixels(EDGE_PX),
    };
    let mut empty = Scene::default();
    empty.finish();
    let mut early = Vec::new();
    for round in 0..6usize {
        let page = ImageId(usize::MAX - 600 - 2 * round);
        let other = ImageId(usize::MAX - 601 - 2 * round);
        let external = ExternalImage::register(page);
        let second = ExternalImage::register(other);
        external.insert_texture(1, filled(&renderer, RED));
        external.insert_texture(2, filled(&renderer, RED));
        second.insert_texture(1, filled(&renderer, BLUE));
        second.insert_texture(2, filled(&renderer, BLUE));
        let sampling_frame_done = Arc::new(AtomicBool::new(false));
        let (released, releases) = mpsc::channel();
        let done = Arc::clone(&sampling_frame_done);
        let sender = released.clone();
        assert!(
            external
                .show(
                    1,
                    Box::new(move || {
                        let _ = sender.send((1u64, done.load(Ordering::SeqCst)));
                    })
                )
                .is_ok()
        );
        assert!(second.show(1, Box::new(|| {})).is_ok());
        let page_tile = external_tile(&atlas, page)?;
        let other_tile = external_tile(&atlas, other)?;
        let heavy = heavy_scene_of(&[page_tile, other_tile], EDGE_PX as f32, 256);

        renderer.render_scene(&heavy, size)?;
        assert!(second.show(2, Box::new(|| {})).is_ok());
        renderer.render_scene(&heavy, size)?;
        let done = Arc::clone(&sampling_frame_done);
        renderer
            .queue()
            .on_submitted_work_done(move || done.store(true, Ordering::SeqCst));
        let sender = released.clone();
        assert!(
            external
                .show(
                    2,
                    Box::new(move || {
                        let _ = sender.send((2u64, true));
                    })
                )
                .is_ok()
        );
        atlas.before_scene(&empty, |_| true);
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        let paid: Vec<(u64, bool)> = releases.try_iter().collect();
        assert!(
            paid.iter().any(|(slot, _)| *slot == 1),
            "round {round}: slot 1 never went back to the host"
        );
        early.extend(
            paid.iter()
                .filter(|(slot, after_frame)| *slot == 1 && !after_frame)
                .map(|_| round),
        );
        drop(external);
        drop(second);
        renderer.render_scene(&empty, size)?;
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(
        early.is_empty(),
        "slot 1 went back to the host before the frame that sampled it was done, in rounds {early:?}"
    );
    Ok(())
}

#[test]
fn a_closed_window_never_returns_a_slot_its_last_frame_still_samples() -> anyhow::Result<()> {
    const EDGE_PX: i32 = 2048;
    let mut staying = WgpuHeadlessRenderer::new()?;
    let size = Size {
        width: DevicePixels(EDGE_PX),
        height: DevicePixels(EDGE_PX),
    };
    let mut empty = Scene::default();
    empty.finish();
    let mut early = Vec::new();
    for round in 0..6usize {
        let mut closing = WgpuHeadlessRenderer::new()?;
        let id = ImageId(usize::MAX - 800 - round);
        let external = ExternalImage::register(id);
        external.insert_texture(1, filled(&staying, RED));
        external.insert_texture(2, filled(&staying, RED));
        let last_frame_done = Arc::new(AtomicBool::new(false));
        let (released, releases) = mpsc::channel();
        let done = Arc::clone(&last_frame_done);
        let sender = released.clone();
        assert!(
            external
                .show(
                    1,
                    Box::new(move || {
                        let _ = sender.send((1u64, done.load(Ordering::SeqCst)));
                    })
                )
                .is_ok()
        );
        let closing_atlas = closing.atlas().clone();
        let tile = external_tile(&closing_atlas, id)?;
        closing.render_scene(&heavy_scene_of(&[tile], EDGE_PX as f32, 256), size)?;
        let done = Arc::clone(&last_frame_done);
        closing
            .queue()
            .on_submitted_work_done(move || done.store(true, Ordering::SeqCst));
        drop(closing_atlas);
        drop(closing);
        let sender = released.clone();
        assert!(
            external
                .show(
                    2,
                    Box::new(move || {
                        let _ = sender.send((2u64, true));
                    })
                )
                .is_ok()
        );
        let _ = staying.device().poll(wgpu::PollType::wait_indefinitely());
        staying.render_scene(&empty, size)?;
        let _ = staying.device().poll(wgpu::PollType::wait_indefinitely());
        staying.render_scene(&empty, size)?;
        let _ = staying.device().poll(wgpu::PollType::wait_indefinitely());
        let paid: Vec<(u64, bool)> = releases.try_iter().collect();
        assert!(
            paid.iter().any(|(slot, _)| *slot == 1),
            "round {round}: slot 1 never went back to the host"
        );
        early.extend(
            paid.iter()
                .filter(|(slot, after_frame)| *slot == 1 && !after_frame)
                .map(|_| round),
        );
        drop(external);
        staying.render_scene(&empty, size)?;
        let _ = staying.device().poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(
        early.is_empty(),
        "slot 1 went back to the host before the closed window's last frame was done, in rounds {early:?}"
    );
    Ok(())
}
