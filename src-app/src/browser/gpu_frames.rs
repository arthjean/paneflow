use std::sync::Arc;

use gpui::RenderImage;
use paneflow_browser_client::GpuPool;

#[cfg(target_os = "linux")]
use gpui_wgpu::external_texture as seam;
#[cfg(windows)]
use gpui_windows::external_texture as seam;

pub(crate) type Release = Box<dyn FnOnce() + Send>;

pub(crate) const COMPATIBILITY_PATH: &str = "Showing this page through the compatibility path";

pub(crate) fn indicator_label(reason: &str) -> String {
    format!("{COMPATIBILITY_PATH}: {reason}.")
}

fn placeholder() -> Arc<RenderImage> {
    let pixel = image::RgbaImage::from_raw(1, 1, vec![0, 0, 0, 0]).unwrap_or_default();
    Arc::new(RenderImage::new(vec![image::Frame::new(pixel)]))
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn key(generation: u64, slot: u32) -> u64 {
    (generation << 8) | u64::from(slot & 0xff)
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "only Linux reports an unknown or unsupported device"
    )
)]
pub(crate) enum DeviceSupport {
    Unknown,
    Supported([u8; 16]),
    Unsupported(String),
}

#[cfg(target_os = "linux")]
pub(crate) fn device_support() -> DeviceSupport {
    use gpui_wgpu::external_texture::{ImportSupport, import_support};
    match import_support() {
        ImportSupport::Unknown => DeviceSupport::Unknown,
        ImportSupport::Supported { device_uuid } => DeviceSupport::Supported(device_uuid),
        ImportSupport::Unsupported { reason } => DeviceSupport::Unsupported(reason),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn device_support() -> DeviceSupport {
    DeviceSupport::Supported([0; 16])
}

#[cfg(windows)]
pub(crate) fn device_support() -> DeviceSupport {
    match seam::device_luid() {
        Some(luid) => {
            let mut device = [0u8; 16];
            device[..8].copy_from_slice(&luid);
            DeviceSupport::Supported(device)
        }
        None => DeviceSupport::Unknown,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn device_support() -> DeviceSupport {
    DeviceSupport::Unsupported("GPU presentation is not built for this platform yet".to_string())
}

pub(crate) struct GpuFrames {
    image: Arc<RenderImage>,
    generation: Option<u64>,
    size: (u32, u32),
    #[cfg(any(target_os = "linux", windows))]
    external: seam::ExternalImage,
    #[cfg(target_os = "macos")]
    surfaces: macos::Surfaces,
}

impl GpuFrames {
    pub(crate) fn new() -> Self {
        let image = placeholder();
        Self {
            #[cfg(any(target_os = "linux", windows))]
            external: seam::ExternalImage::register(image.id),
            #[cfg(target_os = "macos")]
            surfaces: macos::Surfaces::default(),
            image,
            generation: None,
            size: (0, 0),
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn hide(&self) {
        self.external.hide();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn delegate(&self, on: bool) {
        self.external.set_delegated(on);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn underlay(&self, on: bool) {
        self.external.set_underlay(on);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn cover(&mut self, size: (u32, u32)) {
        if size != (0, 0) {
            self.external.hide();
        }
        self.size = size;
    }

    pub(crate) fn clear_textures(&mut self) {
        #[cfg(any(target_os = "linux", windows))]
        for stale in self.external.keys() {
            self.external.remove(stale);
        }
        #[cfg(target_os = "macos")]
        self.surfaces.clear();
        if self.generation.take().is_some() {
            self.size = (0, 0);
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn external(&self) -> &seam::ExternalImage {
        &self.external
    }

    pub(crate) fn image(&self) -> Arc<RenderImage> {
        Arc::clone(&self.image)
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "browser frames reach the window on Linux only")
    )]
    #[cfg(test)]
    pub(crate) fn generation(&self) -> Option<u64> {
        self.generation
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn show(
        &mut self,
        pool: &GpuPool,
        slot: u32,
        release: Release,
    ) -> Result<(), String> {
        use gpui_wgpu::external_texture::{DmabufPlane, DmabufTexture};
        if self.generation != Some(pool.generation) {
            for stale in self.external.keys() {
                self.external.remove(stale);
            }
            self.generation = Some(pool.generation);
            for index in 0..pool.slot_count() {
                let fds = match pool.slot_fds(index) {
                    Ok(fds) => fds,
                    Err(error) => {
                        release();
                        return Err(format!("cannot keep the shared page texture: {error}"));
                    }
                };
                let planes = pool
                    .planes
                    .iter()
                    .zip(fds)
                    .map(|(plane, fd)| DmabufPlane {
                        fd,
                        offset: plane.offset,
                        stride: plane.stride,
                    })
                    .collect();
                self.external.insert(
                    key(pool.generation, index),
                    DmabufTexture {
                        width: pool.width,
                        height: pool.height,
                        fourcc: pool.fourcc,
                        modifier: pool.modifier,
                        planes,
                    },
                );
            }
        }
        self.size = (pool.width, pool.height);
        self.external
            .show(key(pool.generation, slot), release)
            .map_err(|release| {
                release();
                format!("the browser engine sent slot {slot}, which its pool does not have")
            })
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn show(
        &mut self,
        pool: &GpuPool,
        slot: u32,
        release: Release,
    ) -> Result<(), String> {
        if self.generation != Some(pool.generation) {
            self.surfaces.clear();
            if let Err(reason) = self.surfaces.adopt(pool) {
                release();
                return Err(reason);
            }
            self.generation = Some(pool.generation);
        }
        self.size = (pool.width, pool.height);
        self.surfaces.show(slot, release)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn surface_to_paint(
        &mut self,
    ) -> Option<objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>> {
        self.surfaces.next_paint()
    }

    #[cfg(windows)]
    pub(crate) fn show(
        &mut self,
        pool: &GpuPool,
        slot: u32,
        release: Release,
    ) -> Result<(), String> {
        if self.generation != Some(pool.generation) {
            for stale in self.external.keys() {
                self.external.remove(stale);
            }
            self.generation = Some(pool.generation);
            for index in 0..pool.slot_count() {
                let handle = match pool
                    .slot_fds(index)
                    .map(|handles| handles.into_iter().next())
                {
                    Ok(Some(handle)) => handle,
                    Ok(None) => {
                        release();
                        return Err(format!(
                            "the page texture pool sent slot {index} without its handle"
                        ));
                    }
                    Err(error) => {
                        release();
                        return Err(format!("cannot keep the shared page texture: {error}"));
                    }
                };
                self.external.insert(
                    key(pool.generation, index),
                    seam::SharedTexture::new(handle),
                );
            }
        }
        self.size = (pool.width, pool.height);
        self.external
            .show(key(pool.generation, slot), release)
            .map_err(|release| {
                release();
                format!("the browser engine sent slot {slot}, which its pool does not have")
            })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    pub(crate) fn show(
        &mut self,
        _pool: &GpuPool,
        _slot: u32,
        release: Release,
    ) -> Result<(), String> {
        release();
        Err("GPU presentation is not built for this platform yet".to_string())
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn failure(&self) -> Option<String> {
        self.external.failure()
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) fn failure(&self) -> Option<String> {
        None
    }

    #[cfg(all(test, target_os = "linux"))]
    fn keys(&self) -> Vec<u64> {
        let mut keys = self.external.keys();
        keys.sort_unstable();
        keys
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;

    use objc2_core_foundation::CFRetained;
    use objc2_core_video::{CVPixelBuffer, CVPixelBufferCreateWithIOSurface, kCVReturnSuccess};
    use paneflow_browser_client::GpuPool;

    use super::Release;

    struct Buffer(CFRetained<CVPixelBuffer>);

    unsafe impl Send for Buffer {}
    unsafe impl Sync for Buffer {}

    #[derive(Default)]
    pub(super) struct Surfaces {
        buffers: Vec<Buffer>,
        shown: Option<(u32, Option<Release>)>,
        painted: bool,
        retiring: Vec<Release>,
    }

    impl Surfaces {
        pub(super) fn adopt(&mut self, pool: &GpuPool) -> Result<(), String> {
            let mut buffers = Vec::with_capacity(pool.slot_count() as usize);
            for slot in 0..pool.slot_count() {
                let surface = pool.slot_surface(slot).ok_or_else(|| {
                    format!("the page surface pool has no surface for slot {slot}")
                })?;
                let mut buffer: *mut CVPixelBuffer = std::ptr::null_mut();
                let status = unsafe {
                    CVPixelBufferCreateWithIOSurface(
                        None,
                        surface.surface(),
                        None,
                        NonNull::from(&mut buffer),
                    )
                };
                let buffer = NonNull::new(buffer)
                    .filter(|_| status == kCVReturnSuccess)
                    .ok_or_else(|| {
                        format!("cannot draw the shared page surface (CoreVideo error {status})")
                    })?;
                buffers.push(Buffer(unsafe { CFRetained::from_raw(buffer) }));
            }
            self.buffers = buffers;
            Ok(())
        }

        pub(super) fn show(&mut self, slot: u32, release: Release) -> Result<(), String> {
            if self.buffers.get(slot as usize).is_none() {
                release();
                return Err(format!(
                    "the browser engine sent slot {slot}, which its pool does not have"
                ));
            }
            if let Some((_, Some(previous))) = self.shown.take() {
                if self.painted {
                    self.retiring.push(previous);
                } else {
                    previous();
                }
            }
            self.shown = Some((slot, Some(release)));
            self.painted = false;
            Ok(())
        }

        pub(super) fn next_paint(&mut self) -> Option<CFRetained<CVPixelBuffer>> {
            let (slot, _) = self.shown.as_ref()?;
            let buffer = self.buffers.get(*slot as usize)?.0.clone();
            self.painted = true;
            for release in self.retiring.drain(..) {
                release();
            }
            Some(buffer)
        }

        pub(super) fn clear(&mut self) {
            if let Some((_, Some(release))) = self.shown.take() {
                release();
            }
            for release in self.retiring.drain(..) {
                release();
            }
            self.buffers.clear();
            self.painted = false;
        }
    }

    impl Drop for Surfaces {
        fn drop(&mut self) {
            self.clear();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui::{AtlasKey, PlatformAtlas, RenderImageParams};
    use paneflow_browser_client::GpuPool;
    use paneflow_browser_proto::{PlaneLayout, TabId};

    use super::*;

    fn pool(generation: u64, width: u32) -> GpuPool {
        GpuPool {
            tab: TabId(1),
            generation,
            width,
            height: 200,
            fourcc: u32::from_le_bytes(*b"AR24"),
            modifier: 0,
            planes: vec![PlaneLayout {
                offset: 0,
                stride: width * 4,
            }],
            slots: (0..3)
                .map(|_| {
                    vec![paneflow_browser_client::GpuHandle::Fd(
                        std::fs::File::open("/dev/null").unwrap().into(),
                    )]
                })
                .collect(),
        }
    }

    fn counted(count: &Arc<AtomicUsize>) -> Release {
        let count = Arc::clone(count);
        Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn draw_once(renderer: &gpui_wgpu::WgpuHeadlessRenderer, frames: &GpuFrames) -> Option<String> {
        let atlas = renderer.atlas();
        let _ = atlas.get_or_insert_with(
            AtlasKey::Image(RenderImageParams {
                image_id: frames.image().id,
                frame_index: 0,
            }),
            &mut || panic!("the window uploaded an imported page"),
        );
        frames.failure()
    }

    fn settle(renderer: &gpui_wgpu::WgpuHeadlessRenderer) {
        renderer.atlas().before_frame();
        let _ = renderer
            .device()
            .poll(gpui_wgpu::wgpu::PollType::wait_indefinitely());
    }

    #[test]
    fn a_new_pool_replaces_every_slot_of_the_old_one() {
        let mut frames = GpuFrames::new();
        let released = Arc::new(AtomicUsize::new(0));
        frames.show(&pool(1, 320), 0, counted(&released)).unwrap();
        assert_eq!(frames.keys(), [key(1, 0), key(1, 1), key(1, 2)]);
        frames.show(&pool(2, 640), 1, counted(&released)).unwrap();
        assert_eq!(frames.keys(), [key(2, 0), key(2, 1), key(2, 2)]);
        assert_eq!(frames.generation(), Some(2));
    }

    #[test]
    fn a_slot_the_pool_does_not_have_is_released_at_once_and_reported() {
        let mut frames = GpuFrames::new();
        let released = Arc::new(AtomicUsize::new(0));
        let error = frames
            .show(&pool(1, 320), 7, counted(&released))
            .unwrap_err();
        assert!(error.contains("slot 7"), "{error}");
        assert_eq!(released.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_page_the_device_cannot_import_reports_why_instead_of_drawing() {
        let renderer = gpui_wgpu::WgpuHeadlessRenderer::new().expect("a headless renderer");
        let mut frames = GpuFrames::new();
        let released = Arc::new(AtomicUsize::new(0));
        frames.show(&pool(1, 320), 0, counted(&released)).unwrap();
        let failure = draw_once(&renderer, &frames).expect("the import failed with a reason");
        assert!(!failure.is_empty());
    }

    #[test]
    fn the_textures_of_a_hidden_tab_are_released_once_the_gpu_is_done() {
        let renderer = gpui_wgpu::WgpuHeadlessRenderer::new().expect("a headless renderer");
        let released = Arc::new(AtomicUsize::new(0));
        let mut frames = GpuFrames::new();
        frames.show(&pool(1, 320), 0, counted(&released)).unwrap();
        frames.show(&pool(1, 320), 1, counted(&released)).unwrap();
        settle(&renderer);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        drop(frames);
        settle(&renderer);
        assert_eq!(released.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_resized_page_releases_the_slots_of_the_old_size() {
        let renderer = gpui_wgpu::WgpuHeadlessRenderer::new().expect("a headless renderer");
        let released = Arc::new(AtomicUsize::new(0));
        let mut frames = GpuFrames::new();
        frames.show(&pool(1, 320), 2, counted(&released)).unwrap();
        frames.show(&pool(2, 640), 0, counted(&released)).unwrap();
        settle(&renderer);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        assert!(frames.keys().iter().all(|key| key >> 8 == 2));
    }

    #[test]
    fn the_indicator_names_the_reason() {
        assert_eq!(
            indicator_label("the window cannot import modifier 0x1"),
            "Showing this page through the compatibility path: the window cannot import modifier 0x1."
        );
    }

    fn serve_page(color: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let body = format!(
                    "<!doctype html><html><head><title>GPU</title></head><body style=\"margin:0;background:{color}\"></body></html>"
                );
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://127.0.0.1:{port}/gpu")
    }

    fn drawn(
        renderer: &mut gpui_wgpu::WgpuHeadlessRenderer,
        frames: &GpuFrames,
        edge: u32,
    ) -> [u8; 4] {
        use gpui::{
            Bounds, ContentMask, Corners, DevicePixels, PlatformHeadlessRenderer, Point,
            PolychromeSprite, Scene, Size,
        };
        let tile = renderer
            .atlas()
            .get_or_insert_with(
                AtlasKey::Image(RenderImageParams {
                    image_id: frames.image().id,
                    frame_index: 0,
                }),
                &mut || panic!("the window uploaded an imported page"),
            )
            .expect("the page imports")
            .expect("a tile");
        let bounds = Bounds {
            origin: Point::default(),
            size: Size {
                width: (edge as f32).into(),
                height: (edge as f32).into(),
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
        let size = Size {
            width: DevicePixels(edge as i32),
            height: DevicePixels(edge as i32),
        };
        let image = renderer.render_scene_to_image(&scene, size).unwrap();
        image.get_pixel(edge / 2, edge / 2).0
    }

    #[test]
    #[ignore = "needs the browser host: run scripts/fetch-cef.sh, build crates/paneflow-browser-host and name it in PANEFLOW_BROWSER_HOST"]
    fn a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window() {
        use paneflow_browser_client::{BrowserClient, ClientEvent, FrameContent, HostConfig};
        use paneflow_browser_proto::surface::View;
        use paneflow_browser_proto::{Event, ProfileName, Reply};
        let deadline = std::time::Duration::from_secs(60);
        let mut renderer = gpui_wgpu::WgpuHeadlessRenderer::new().unwrap();
        let DeviceSupport::Supported(device) = device_support() else {
            panic!("the window's device cannot import dmabufs");
        };
        let home = tempfile::tempdir().unwrap();
        let (client, events) = BrowserClient::new(HostConfig::for_home(home.path().to_path_buf()));
        let client = Arc::new(client);
        client.set_gpu_device(Some(device));
        let url = serve_page("rgb(32, 80, 160)");
        let (tab, opened) = client.open_tab(ProfileName::new("w-gpu").unwrap(), url);
        assert_eq!(opened.wait(deadline), Ok(Reply::Done));
        let until = std::time::Instant::now() + deadline;
        loop {
            let event = events
                .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
                .expect("the page loads");
            if matches!(event, ClientEvent::Browser(Event::Loaded { tab: loaded, .. }) if loaded == tab)
            {
                break;
            }
        }
        let mut frames = GpuFrames::new();
        let released = Arc::new(AtomicUsize::new(0));
        let show_next = |edge: u32, frames: &mut GpuFrames| {
            assert_eq!(
                client
                    .present(tab, Some(View::new(edge, edge, 1.0)), true)
                    .wait(deadline),
                Ok(Reply::Done)
            );
            let until = std::time::Instant::now() + deadline;
            loop {
                assert!(
                    std::time::Instant::now() < until,
                    "no {edge} px texture arrived"
                );
                let Some(frame) = client.take_frame(tab) else {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                };
                let FrameContent::Texture { pool, slot } = frame.content else {
                    panic!("the host sent pixels to a GPU tab");
                };
                let generation = pool.generation;
                let count = Arc::clone(&released);
                let owner = Arc::clone(&client);
                frames
                    .show(
                        &pool,
                        slot,
                        Box::new(move || {
                            count.fetch_add(1, Ordering::SeqCst);
                            owner.release_frame(tab, generation, slot);
                        }),
                    )
                    .unwrap();
                if pool.width == edge {
                    return generation;
                }
            }
        };
        let first = show_next(64, &mut frames);
        let color = drawn(&mut renderer, &frames, 64);
        assert!(
            color
                .iter()
                .zip([32u8, 80, 160, 255])
                .all(|(drawn, page)| drawn.abs_diff(page) <= 3),
            "the window drew {color:?}"
        );
        let second = show_next(96, &mut frames);
        assert!(second > first);
        assert!(frames.keys().iter().all(|key| key >> 8 == second));
        let color = drawn(&mut renderer, &frames, 96);
        assert!(color[2] > 140, "the resized page drew {color:?}");
        drop(frames);
        settle(&renderer);
        assert!(released.load(Ordering::SeqCst) >= 2);
    }
}
