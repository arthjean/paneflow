use anyhow::{Context as _, Result};
use etagere::{BucketedAtlasAllocator, size2};
use gpui::{
    AtlasBackend, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind, AtlasTextureList,
    AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size,
};
use parking_lot::Mutex;
use std::{borrow::Cow, ops, sync::Arc};

use crate::WgpuContext;

fn device_size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    size2(size.width.0, size.height.0)
}

fn etagere_point_to_device(point: etagere::Point) -> Point<DevicePixels> {
    Point {
        x: DevicePixels(point.x),
        y: DevicePixels(point.y),
    }
}

pub struct WgpuAtlas(
    Mutex<AtlasState<WgpuAtlasTextures>>,
    #[cfg(target_os = "linux")] Mutex<external::Tiles>,
);

struct PendingUpload {
    id: AtlasTextureId,
    bounds: Bounds<DevicePixels>,
    data: Vec<u8>,
}

struct WgpuAtlasTextures {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    max_texture_size: u32,
    color_texture_format: wgpu::TextureFormat,
    storage: WgpuAtlasStorage,
    pending_uploads: Vec<PendingUpload>,
    next_texture_generation: u64,
}

pub struct WgpuTextureInfo {
    pub view: wgpu::TextureView,
    /// Distinguishes new textures that reuse an [`AtlasTextureId`].
    pub generation: u64,
}

impl WgpuAtlas {
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        color_texture_format: wgpu::TextureFormat,
    ) -> Self {
        let max_texture_size = device.limits().max_texture_dimension_2d;
        #[cfg(target_os = "linux")]
        let tiles = external::Tiles::new(device.clone(), queue.clone());
        WgpuAtlas(
            Mutex::new(AtlasState::new(WgpuAtlasTextures {
                device,
                queue,
                max_texture_size,
                color_texture_format,
                storage: WgpuAtlasStorage::default(),
                pending_uploads: Vec::new(),
                next_texture_generation: 0,
            })),
            #[cfg(target_os = "linux")]
            Mutex::new(tiles),
        )
    }

    pub fn from_context(context: &WgpuContext) -> Self {
        Self::new(
            context.device.clone(),
            context.queue.clone(),
            context.color_texture_format(),
        )
    }

    pub fn before_frame(&self) {
        let mut lock = self.0.lock();
        lock.backend.flush_uploads();
        drop(lock);
        #[cfg(target_os = "linux")]
        self.1.lock().before_frame(None);
    }

    pub fn before_scene(&self, scene: &gpui::Scene, sampled: impl Fn(AtlasTextureId) -> bool) {
        let mut lock = self.0.lock();
        lock.backend.flush_uploads();
        drop(lock);
        #[cfg(target_os = "linux")]
        {
            let drawn: std::collections::HashSet<u32> = scene
                .polychrome_sprites
                .iter()
                .map(|sprite| sprite.tile.texture_id)
                .filter(|id| external::is_external(*id) && sampled(*id))
                .map(|id| id.index)
                .collect();
            self.1.lock().before_frame(Some(&drawn));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (scene, sampled);
    }

    #[cfg(target_os = "linux")]
    pub fn is_external_texture(&self, id: AtlasTextureId) -> bool {
        external::is_external(id)
    }

    #[cfg(target_os = "linux")]
    pub fn external_window(&self) -> u64 {
        self.1.lock().window()
    }

    #[cfg(target_os = "linux")]
    pub fn external_image(&self, id: AtlasTextureId) -> Option<gpui::ImageId> {
        if !external::is_external(id) {
            return None;
        }
        self.1.lock().image_of(id)
    }

    #[cfg(target_os = "linux")]
    pub fn external_images_into(&self, images: &mut Vec<gpui::ImageId>) {
        self.1.lock().images_into(images);
    }

    /// Returns the view backing `id`, or `None` once every tile in it has been
    /// removed. A scene can still reference such a texture when a cached view
    /// replays a paint from before the image was dropped, so callers must skip
    /// those sprites rather than assume the texture exists.
    pub fn get_texture_info(&self, id: AtlasTextureId) -> Option<WgpuTextureInfo> {
        #[cfg(target_os = "linux")]
        if external::is_external(id) {
            return self.1.lock().texture_info(id);
        }
        let lock = self.0.lock();
        let texture = lock.backend.storage.get(id)?;
        Some(WgpuTextureInfo {
            view: texture.view.clone(),
            generation: texture.generation,
        })
    }

    /// Clears all cached textures and tiles, forcing them to be recreated.
    /// Use this for incremental recovery when the device is still valid.
    pub fn clear(&self) {
        self.0.lock().clear(|textures| {
            textures.storage = WgpuAtlasStorage::default();
            textures.pending_uploads.clear();
        });
        #[cfg(target_os = "linux")]
        self.1.lock().clear();
    }

    /// Handles device lost by clearing all textures and cached tiles.
    /// The atlas will lazily recreate textures as needed on subsequent frames.
    pub fn handle_device_lost(&self, context: &WgpuContext) {
        self.0.lock().clear(|textures| {
            textures.device = context.device.clone();
            textures.queue = context.queue.clone();
            textures.color_texture_format = context.color_texture_format();
            textures.storage = WgpuAtlasStorage::default();
            textures.pending_uploads.clear();
        });
        #[cfg(target_os = "linux")]
        self.1
            .lock()
            .replace_device(context.device.clone(), context.queue.clone());
    }
}

impl PlatformAtlas for WgpuAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        #[cfg(target_os = "linux")]
        if let AtlasKey::Image(params) = &key
            && let Some(tile) = external::Tiles::tile(&self.1, params.image_id)
        {
            return tile.map(Some);
        }
        self.0.lock().get_or_insert_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        #[cfg(target_os = "linux")]
        if let AtlasKey::Image(params) = key
            && self.1.lock().forget(params.image_id)
        {
            return;
        }
        self.0.lock().remove(key);
    }
}

impl AtlasBackend for WgpuAtlasTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile> {
        let tile = self.allocate(size, kind).context("failed to allocate")?;
        self.upload_texture(tile.texture_id, tile.bounds, bytes);
        Ok(tile)
    }

    fn remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let Some(texture_slot) = self.storage[id.kind].textures.get_mut(id.index as usize) else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            texture.allocator.deallocate(tile.tile_id.into());
            texture.decrement_ref_count();
            if texture.is_unreferenced() {
                self.pending_uploads
                    .retain(|upload| upload.id != texture.id);
                self.storage[id.kind]
                    .free_list
                    .push(texture.id.index as usize);
            } else {
                *texture_slot = Some(texture);
            }
        }
    }
}

impl WgpuAtlasTextures {
    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
    ) -> Option<AtlasTile> {
        {
            let textures = &mut self.storage[texture_kind];

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind);
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
    ) -> &mut WgpuAtlasTexture {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(1024),
            height: DevicePixels(1024),
        };
        let max_texture_size = self.max_texture_size as i32;
        let max_atlas_size = Size {
            width: DevicePixels(max_texture_size),
            height: DevicePixels(max_texture_size),
        };

        let size = min_size.min(&max_atlas_size).max(&DEFAULT_ATLAS_SIZE);
        let format = match kind {
            AtlasTextureKind::Monochrome => wgpu::TextureFormat::R8Unorm,
            AtlasTextureKind::Subpixel | AtlasTextureKind::Polychrome => self.color_texture_format,
        };

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atlas"),
            size: wgpu::Extent3d {
                width: size.width.0 as u32,
                height: size.height.0 as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let texture_list = &mut self.storage[kind];
        let index = texture_list.free_list.pop();
        let generation = self.next_texture_generation;
        self.next_texture_generation = self.next_texture_generation.wrapping_add(1);

        let atlas_texture = WgpuAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            generation,
            allocator: BucketedAtlasAllocator::new(device_size_to_etagere(size)),
            format,
            texture,
            view,
            live_atlas_keys: 0,
        };

        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list
                .textures
                .get_mut(ix)
                .and_then(|t| t.as_mut())
                .expect("texture must exist")
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list
                .textures
                .last_mut()
                .and_then(|t| t.as_mut())
                .expect("texture must exist")
        }
    }

    fn upload_texture(&mut self, id: AtlasTextureId, bounds: Bounds<DevicePixels>, bytes: &[u8]) {
        let data = self
            .storage
            .get(id)
            .map(|texture| swizzle_upload_data(bytes, texture.format))
            .unwrap_or_else(|| bytes.to_vec());

        self.pending_uploads
            .push(PendingUpload { id, bounds, data });
    }

    fn flush_uploads(&mut self) {
        for upload in self.pending_uploads.drain(..) {
            let Some(texture) = self.storage.get(upload.id) else {
                continue;
            };
            let bytes_per_pixel = texture.bytes_per_pixel();

            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: upload.bounds.origin.x.0 as u32,
                        y: upload.bounds.origin.y.0 as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload.bounds.size.width.0 as u32 * bytes_per_pixel as u32),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: upload.bounds.size.width.0 as u32,
                    height: upload.bounds.size.height.0 as u32,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}

#[derive(Default)]
struct WgpuAtlasStorage {
    monochrome_textures: AtlasTextureList<WgpuAtlasTexture>,
    subpixel_textures: AtlasTextureList<WgpuAtlasTexture>,
    polychrome_textures: AtlasTextureList<WgpuAtlasTexture>,
}

impl ops::Index<AtlasTextureKind> for WgpuAtlasStorage {
    type Output = AtlasTextureList<WgpuAtlasTexture>;
    fn index(&self, kind: AtlasTextureKind) -> &Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Subpixel => &self.subpixel_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
        }
    }
}

impl ops::IndexMut<AtlasTextureKind> for WgpuAtlasStorage {
    fn index_mut(&mut self, kind: AtlasTextureKind) -> &mut Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        }
    }
}

impl WgpuAtlasStorage {
    fn get(&self, id: AtlasTextureId) -> Option<&WgpuAtlasTexture> {
        self[id.kind]
            .textures
            .get(id.index as usize)
            .and_then(|t| t.as_ref())
    }
}

struct WgpuAtlasTexture {
    id: AtlasTextureId,
    generation: u64,
    allocator: BucketedAtlasAllocator,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    format: wgpu::TextureFormat,
    live_atlas_keys: u32,
}

impl WgpuAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(device_size_to_etagere(size))?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            padding: 0,
            bounds: Bounds {
                origin: etagere_point_to_device(allocation.rectangle.min),
                size,
            },
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn bytes_per_pixel(&self) -> u8 {
        match self.format {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm => 4,
            _ => 4,
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0
    }
}

fn swizzle_upload_data(bytes: &[u8], format: wgpu::TextureFormat) -> Vec<u8> {
    match format {
        wgpu::TextureFormat::Rgba8Unorm => {
            let mut data = bytes.to_vec();
            for pixel in data.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            data
        }
        _ => bytes.to_vec(),
    }
}

#[cfg(target_os = "linux")]
mod external {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    use anyhow::{Result, anyhow};
    use gpui::{
        AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, ImageId, Point, Size,
        TileId,
    };
    use parking_lot::Mutex;

    use super::WgpuTextureInfo;
    use crate::external_texture::{self, Imported, Release, Transfer};

    const INDEX_BASE: u32 = 1 << 30;

    pub(super) fn is_external(id: AtlasTextureId) -> bool {
        id.kind == AtlasTextureKind::Polychrome && id.index >= INDEX_BASE
    }

    struct Image {
        index: u32,
        imports: HashMap<u64, Imported>,
        sampled: Option<(u64, u64)>,
        failed: Option<(u64, u64)>,
    }

    impl Image {
        fn current(&self) -> Option<&Imported> {
            self.sampled.and_then(|(key, _)| self.imports.get(&key))
        }
    }

    pub(super) struct Tiles {
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        images: HashMap<ImageId, Image>,
        next_index: u32,
        next_generation: u64,
        letting_go: Vec<Handover>,
        window: u64,
        frame: u64,
    }

    fn next_window() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    struct Handover {
        id: ImageId,
        key: u64,
        texture: wgpu::Texture,
        acquire: bool,
        barrier: bool,
    }

    fn let_go(id: ImageId, key: u64, imported: &mut Imported, out: &mut Vec<Handover>) {
        if !imported.acquired {
            return;
        }
        imported.acquired = false;
        out.push(Handover {
            id,
            key,
            texture: imported.texture.clone(),
            acquire: false,
            barrier: imported.needs_ownership_transfer(),
        });
    }

    fn take_hold(id: ImageId, key: u64, imported: &mut Imported, out: &mut Vec<Handover>) {
        if imported.acquired {
            return;
        }
        imported.acquired = true;
        out.push(Handover {
            id,
            key,
            texture: imported.texture.clone(),
            acquire: true,
            barrier: imported.needs_ownership_transfer(),
        });
    }

    impl Drop for Tiles {
        fn drop(&mut self) {
            for (id, image) in self.images.iter_mut() {
                for (key, imported) in image.imports.iter_mut() {
                    let_go(*id, *key, imported, &mut self.letting_go);
                }
            }
            let letting_go = std::mem::take(&mut self.letting_go);
            let transfers: Vec<Transfer<'_>> = letting_go
                .iter()
                .filter(|handover| handover.barrier)
                .map(|handover| Transfer {
                    texture: &handover.texture,
                    acquire: handover.acquire,
                })
                .collect();
            external_texture::transfer_ownership(&self.device, &self.queue, &transfers);
            let window = self.window;
            let owed = {
                let mut registry = external_texture::registry().lock();
                for handover in &letting_go {
                    registry.hand_over(handover.id, handover.key, handover.acquire);
                    #[cfg(any(test, feature = "test-support"))]
                    external_texture::record_handover(handover.id, handover.key, handover.acquire);
                }
                registry.take_payable()
            };
            external_texture::forget_scene(window);
            self.queue.on_submitted_work_done(move || {
                for release in owed {
                    release();
                }
                external_texture::forget_window(window);
                let payable = {
                    let mut registry = external_texture::registry().lock();
                    registry.fenced(window, u64::MAX);
                    registry.take_payable()
                };
                for release in payable {
                    release();
                }
            });
        }
    }

    impl Tiles {
        pub(super) fn new(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) -> Self {
            external_texture::record_support(&device);
            Self {
                device,
                queue,
                images: HashMap::new(),
                next_index: 0,
                next_generation: 0,
                letting_go: Vec::new(),
                window: next_window(),
                frame: 0,
            }
        }

        pub(super) fn replace_device(&mut self, device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) {
            external_texture::record_support(&device);
            self.device = device;
            self.queue = queue;
            self.drop_holds();
            external_texture::registry()
                .lock()
                .fenced(self.window, u64::MAX);
            for image in self.images.values_mut() {
                image.imports.clear();
                image.sampled = None;
                image.failed = None;
            }
        }

        fn drop_holds(&mut self) {
            let mut registry = external_texture::registry().lock();
            for handover in self.letting_go.drain(..) {
                registry.hand_over(handover.id, handover.key, handover.acquire);
            }
            for (id, image) in self.images.iter_mut() {
                for (key, imported) in image.imports.iter_mut() {
                    if imported.acquired {
                        imported.acquired = false;
                        registry.hand_over(*id, *key, false);
                    }
                }
            }
        }

        pub(super) fn clear(&mut self) {
            for (id, image) in self.images.iter_mut() {
                for (key, mut imported) in image.imports.drain() {
                    let_go(*id, key, &mut imported, &mut self.letting_go);
                }
                image.sampled = None;
                image.failed = None;
            }
        }

        pub(super) fn window(&self) -> u64 {
            self.window
        }

        pub(super) fn forget(&mut self, id: ImageId) -> bool {
            let Some(mut image) = self.images.remove(&id) else {
                return false;
            };
            for (key, imported) in image.imports.iter_mut() {
                let_go(id, *key, imported, &mut self.letting_go);
            }
            true
        }

        pub(super) fn tile(tiles: &Mutex<Self>, id: ImageId) -> Option<Result<AtlasTile>> {
            let (shown, underlay) = {
                let registry = external_texture::registry().lock();
                let entry = registry.entries.get(&id)?;
                (
                    entry
                        .current_source()
                        .map(|(key, source)| (key, entry.shown, source)),
                    entry.underlay && entry.delegated,
                )
            };
            let Some((key, shown, source)) = shown else {
                if underlay {
                    return Some(Ok(tiles.lock().punch_tile(id)));
                }
                return Some(Err(anyhow!("no frame is shown for this external image yet")));
            };
            let mut tiles = tiles.lock();
            Some(tiles.show(id, key, shown, &source))
        }

        fn image(&mut self, id: ImageId) -> &mut Image {
            let next_index = &mut self.next_index;
            self.images.entry(id).or_insert_with(|| {
                let index = INDEX_BASE + *next_index;
                *next_index = next_index.wrapping_add(1) % INDEX_BASE;
                Image {
                    index,
                    imports: HashMap::new(),
                    sampled: None,
                    failed: None,
                }
            })
        }

        fn punch_tile(&mut self, id: ImageId) -> AtlasTile {
            let image = self.image(id);
            AtlasTile {
                texture_id: AtlasTextureId {
                    index: image.index,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds {
                    origin: Point::default(),
                    size: Size {
                        width: DevicePixels(1),
                        height: DevicePixels(1),
                    },
                },
            }
        }

        fn show(
            &mut self,
            id: ImageId,
            key: u64,
            shown: u64,
            source: &Arc<external_texture::Source>,
        ) -> Result<AtlasTile> {
            self.import(id, key, shown, source)?;
            let image = self.image(id);
            let (width, height) = source.size();
            Ok(AtlasTile {
                texture_id: AtlasTextureId {
                    index: image.index,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds {
                    origin: Point::default(),
                    size: Size {
                        width: DevicePixels(i32::try_from(width).unwrap_or(i32::MAX)),
                        height: DevicePixels(i32::try_from(height).unwrap_or(i32::MAX)),
                    },
                },
            })
        }

        fn import(
            &mut self,
            id: ImageId,
            key: u64,
            shown: u64,
            source: &Arc<external_texture::Source>,
        ) -> Result<()> {
            let device = self.device.clone();
            let generation = self.next_generation;
            let image = self.image(id);
            if image
                .imports
                .get(&key)
                .is_some_and(|imported| Arc::ptr_eq(&imported.source, source))
            {
                return Ok(());
            }
            if image.failed == Some((key, shown)) {
                return Err(anyhow!("the external texture could not be imported"));
            }
            match external_texture::import(&device, source, generation) {
                Ok(imported) => {
                    image.imports.insert(key, imported);
                    self.next_generation = self.next_generation.wrapping_add(1);
                    Ok(())
                }
                Err(error) => {
                    image.failed = Some((key, shown));
                    let reason = format!("{error:#}");
                    if let Some(entry) = external_texture::registry().lock().entries.get_mut(&id) {
                        entry.failure = Some(reason.clone());
                    }
                    Err(anyhow!(reason))
                }
            }
        }

        pub(super) fn images_into(&self, images: &mut Vec<ImageId>) {
            images.clear();
            images.extend(self.images.keys().copied());
        }

        pub(super) fn image_of(&self, id: AtlasTextureId) -> Option<ImageId> {
            self.images
                .iter()
                .find(|(_, image)| image.index == id.index)
                .map(|(image_id, _)| *image_id)
        }

        pub(super) fn texture_info(&self, id: AtlasTextureId) -> Option<WgpuTextureInfo> {
            let image = self.images.values().find(|image| image.index == id.index)?;
            let imported = image.current()?;
            Some(WgpuTextureInfo {
                view: imported.view.clone(),
                generation: imported.generation,
            })
        }

        pub(super) fn before_frame(&mut self, drawn: Option<&HashSet<u32>>) {
            let _ = self.device.poll(wgpu::PollType::Poll);
            self.frame = self.frame.wrapping_add(1);
            let mut pending: Vec<(ImageId, u64, u64, Arc<external_texture::Source>)> = Vec::new();
            let mut unsampled: Vec<(ImageId, external_texture::Sampling)> = Vec::new();
            let mut handovers = std::mem::take(&mut self.letting_go);
            {
                let registry = external_texture::registry().lock();
                let gone: Vec<ImageId> = self
                    .images
                    .keys()
                    .filter(|id| !registry.entries.contains_key(id))
                    .copied()
                    .collect();
                for id in gone {
                    if let Some(mut image) = self.images.remove(&id) {
                        for (key, imported) in image.imports.iter_mut() {
                            let_go(id, *key, imported, &mut handovers);
                        }
                    }
                }
                drop(registry);
                let mut registry = external_texture::registry().lock();
                for (id, entry) in registry.entries.iter_mut() {
                    let Some(image) = self.images.get_mut(id) else {
                        continue;
                    };
                    let stale: Vec<u64> = image
                        .imports
                        .iter()
                        .filter(|(key, imported)| {
                            !entry
                                .textures
                                .get(key)
                                .is_some_and(|source| Arc::ptr_eq(source, &imported.source))
                        })
                        .map(|(key, _)| *key)
                        .collect();
                    for key in stale {
                        if let Some(mut imported) = image.imports.remove(&key) {
                            let_go(*id, key, &mut imported, &mut handovers);
                        }
                        if image.sampled.is_some_and(|(sampled, _)| sampled == key) {
                            image.sampled = None;
                        }
                    }
                    if drawn.is_some_and(|drawn| !drawn.contains(&image.index)) {
                        for (key, imported) in image.imports.iter_mut() {
                            let_go(*id, *key, imported, &mut handovers);
                        }
                        if image.sampled.take().is_some()
                            && let Some(sampling) = entry.sampling.get(&self.window)
                        {
                            unsampled.push((*id, *sampling));
                        }
                        continue;
                    }
                    match entry.current_source() {
                        Some((key, source)) => {
                            entry.sampling.insert(
                                self.window,
                                external_texture::Sampling {
                                    shown: entry.shown,
                                    frame: self.frame,
                                },
                            );
                            pending.push((*id, key, entry.shown, source));
                        }
                        None => {
                            if let Some((key, _)) = image.sampled.take()
                                && let Some(imported) = image.imports.get_mut(&key)
                            {
                                let_go(*id, key, imported, &mut handovers);
                            }
                        }
                    }
                }
            }
            for (id, key, shown, source) in &pending {
                let _ = self.import(*id, *key, *shown, source);
            }
            for (id, key, shown, _) in &pending {
                let Some(image) = self.images.get_mut(id) else {
                    continue;
                };
                if image.sampled == Some((*key, *shown)) {
                    continue;
                }
                if let Some((previous, _)) = image.sampled
                    && (previous != *key || !image.imports.contains_key(key))
                    && let Some(old) = image.imports.get_mut(&previous)
                {
                    let_go(*id, previous, old, &mut handovers);
                }
                let Some(new) = image.imports.get_mut(key) else {
                    image.sampled = None;
                    continue;
                };
                take_hold(*id, *key, new, &mut handovers);
                image.sampled = Some((*key, *shown));
            }
            handovers.sort_by_key(|handover| handover.acquire);
            let owed: Vec<Release> = {
                let mut registry = external_texture::registry().lock();
                for handover in &handovers {
                    registry.hand_over(handover.id, handover.key, handover.acquire);
                }
                registry.take_payable()
            };
            let waited_on = external_texture::registry().lock().waits_on(self.window);
            for handover in &handovers {
                log::trace!(
                    "external image {:?} slot {}: the window {} its texture",
                    handover.id,
                    handover.key,
                    if handover.acquire { "takes" } else { "lets go of" }
                );
                #[cfg(any(test, feature = "test-support"))]
                external_texture::record_handover(handover.id, handover.key, handover.acquire);
            }
            let transfers: Vec<Transfer<'_>> = handovers
                .iter()
                .filter(|handover| handover.barrier)
                .map(|handover| Transfer {
                    texture: &handover.texture,
                    acquire: handover.acquire,
                })
                .collect();
            external_texture::transfer_ownership(&self.device, &self.queue, &transfers);
            if !owed.is_empty() || !unsampled.is_empty() || waited_on {
                let window = self.window;
                let drawing = self.frame;
                self.queue.on_submitted_work_done(move || {
                    for release in owed {
                        release();
                    }
                    if waited_on {
                        let payable = {
                            let mut registry = external_texture::registry().lock();
                            registry.fenced(window, drawing);
                            registry.take_payable()
                        };
                        for release in payable {
                            release();
                        }
                    }
                    if !unsampled.is_empty() {
                        for release in external_texture::stop_sampling(window, &unsampled) {
                            release();
                        }
                    }
                });
            }
        }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use gpui::block_on;
    use gpui::{ImageId, RenderImageParams};
    use std::sync::Arc;

    fn test_device_and_queue() -> anyhow::Result<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
        block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::all(),
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await
                .map_err(|error| anyhow::anyhow!("failed to request adapter: {error}"))?;
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("wgpu_atlas_test_device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_defaults()
                        .using_resolution(adapter.limits())
                        .using_alignment(adapter.limits()),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    default_queue: wgpu::QueueDescriptor::default(),
                })
                .await
                .map_err(|error| anyhow::anyhow!("failed to request device: {error}"))?;
            Ok((Arc::new(device), Arc::new(queue)))
        })
    }

    #[test]
    fn before_frame_skips_uploads_for_removed_texture() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;

        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);
        let key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(1),
            frame_index: 0,
        });
        let size = Size {
            width: DevicePixels(1),
            height: DevicePixels(1),
        };
        let mut build = || Ok(Some((size, Cow::Owned(vec![0, 0, 0, 255]))));

        // Regression test: before the fix, this panicked in flush_uploads
        atlas
            .get_or_insert_with(key.clone(), &mut build)?
            .expect("tile should be created");
        atlas.remove(&key);
        atlas.before_frame();
        Ok(())
    }

    #[test]
    fn remove_deallocates_tile_space_for_reuse() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let small = Size {
            width: DevicePixels(64),
            height: DevicePixels(64),
        };
        let big = Size {
            width: DevicePixels(700),
            height: DevicePixels(700),
        };

        let make_key = |image_id: usize| {
            AtlasKey::Image(RenderImageParams {
                image_id: ImageId(image_id),
                frame_index: 0,
            })
        };
        let insert = |key: AtlasKey, size: Size<DevicePixels>| {
            let byte_count = (size.width.0 as usize) * (size.height.0 as usize) * 4;
            atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((size, Cow::Owned(vec![0u8; byte_count]))))
                })
                .expect("allocation should succeed")
                .expect("callback returns Some")
        };

        let keeper_key = make_key(1);
        let big_key_a = make_key(2);
        let big_key_b = make_key(3);

        let keeper_tile = insert(keeper_key, small);
        let tile_a = insert(big_key_a.clone(), big);
        assert_eq!(keeper_tile.texture_id, tile_a.texture_id);

        atlas.remove(&big_key_a);
        let tile_b = insert(big_key_b, big);
        assert_eq!(tile_b.texture_id, keeper_tile.texture_id);
        Ok(())
    }

    #[test]
    fn reused_texture_id_has_new_generation() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);
        let size = Size {
            width: DevicePixels(700),
            height: DevicePixels(700),
        };
        let make_key = |image_id| {
            AtlasKey::Image(RenderImageParams {
                image_id: ImageId(image_id),
                frame_index: 0,
            })
        };
        let insert = |key: AtlasKey| {
            atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((
                        size,
                        Cow::Owned(vec![0; size.width.0 as usize * size.height.0 as usize * 4]),
                    )))
                })
                .expect("allocation should succeed")
                .expect("callback returns Some")
        };

        let first_key = make_key(1);
        let first_tile = insert(first_key.clone());
        let first_generation = atlas
            .get_texture_info(first_tile.texture_id)
            .context("first texture should exist")?
            .generation;
        atlas.remove(&first_key);
        assert!(atlas.get_texture_info(first_tile.texture_id).is_none());

        let second_tile = insert(make_key(2));
        let second_generation = atlas
            .get_texture_info(second_tile.texture_id)
            .context("second texture should exist")?
            .generation;

        assert_eq!(second_tile.texture_id, first_tile.texture_id);
        assert_ne!(second_generation, first_generation);
        Ok(())
    }

    #[test]
    fn swizzle_upload_data_preserves_bgra_uploads() {
        let input = vec![0x10, 0x20, 0x30, 0x40];
        assert_eq!(
            swizzle_upload_data(&input, wgpu::TextureFormat::Bgra8Unorm),
            input
        );
    }

    #[test]
    fn swizzle_upload_data_converts_bgra_to_rgba() {
        let input = vec![0x10, 0x20, 0x30, 0x40, 0xAA, 0xBB, 0xCC, 0xDD];
        assert_eq!(
            swizzle_upload_data(&input, wgpu::TextureFormat::Rgba8Unorm),
            vec![0x30, 0x20, 0x10, 0x40, 0xCC, 0xBB, 0xAA, 0xDD]
        );
    }
}
