use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::sync::{Arc, OnceLock};

use gpui::ImageId;
use parking_lot::Mutex;

pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");

#[derive(Debug)]
pub struct DmabufPlane {
    pub fd: OwnedFd,
    pub offset: u64,
    pub stride: u32,
}

#[derive(Debug)]
pub struct DmabufTexture {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<DmabufPlane>,
}

pub type Release = Box<dyn FnOnce() + Send>;

pub(crate) enum Source {
    Dmabuf(DmabufTexture),
    #[cfg(any(test, feature = "test-support"))]
    Native(wgpu::Texture),
}

impl Source {
    pub(crate) fn size(&self) -> (u32, u32) {
        match self {
            Self::Dmabuf(texture) => (texture.width, texture.height),
            #[cfg(any(test, feature = "test-support"))]
            Self::Native(texture) => (texture.width(), texture.height()),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub frame: u64,
    pub in_scene: bool,
    pub covered: bool,
    pub drawn: bool,
    pub punched: bool,
}

pub type ReportHook = Arc<dyn Fn(ImageId, Report) + Send + Sync>;

fn hook_slot() -> &'static Mutex<Option<ReportHook>> {
    static HOOK: OnceLock<Mutex<Option<ReportHook>>> = OnceLock::new();
    HOOK.get_or_init(Default::default)
}

pub fn set_report_hook(hook: Option<ReportHook>) {
    *hook_slot().lock() = hook;
}

pub(crate) fn report_hook() -> Option<ReportHook> {
    hook_slot().lock().clone()
}

#[derive(Default)]
pub(crate) struct Entry {
    pub(crate) textures: HashMap<u64, Arc<Source>>,
    pub(crate) current: Option<u64>,
    pub(crate) shown: u64,
    current_release: Option<Release>,
    pub(crate) failure: Option<String>,
    pub(crate) delegated: bool,
    pub(crate) underlay: bool,
    pub(crate) sampling: HashMap<u64, Sampling>,
    pub(crate) in_scene: HashSet<u64>,
    pub(crate) report: Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sampling {
    pub(crate) shown: u64,
    pub(crate) frame: u64,
}

impl Entry {
    pub(crate) fn sampled(&self) -> Vec<(u64, Sampling)> {
        self.sampling
            .iter()
            .filter(|(_, sampling)| sampling.shown == self.shown)
            .map(|(window, sampling)| (*window, *sampling))
            .collect()
    }

    pub(crate) fn current_source(&self) -> Option<(u64, Arc<Source>)> {
        let key = self.current?;
        self.textures.get(&key).map(|source| (key, Arc::clone(source)))
    }
}

struct Owed {
    id: ImageId,
    key: u64,
    release: Release,
    waiting: Vec<(u64, Sampling)>,
}

#[derive(Default)]
pub(crate) struct Registry {
    pub(crate) entries: HashMap<ImageId, Entry>,
    owed: Vec<Owed>,
    held: HashMap<(ImageId, u64), usize>,
}

impl Registry {
    fn held(&self, id: ImageId, key: u64) -> bool {
        self.held.contains_key(&(id, key))
    }

    pub(crate) fn hand_over(&mut self, id: ImageId, key: u64, acquire: bool) {
        let count = self.held.entry((id, key)).or_default();
        if acquire {
            *count += 1;
        } else {
            *count = count.saturating_sub(1);
        }
        if *count == 0 {
            self.held.remove(&(id, key));
        }
    }

    pub(crate) fn take_payable(&mut self) -> Vec<Release> {
        let (payable, still_held): (Vec<Owed>, Vec<Owed>) = std::mem::take(&mut self.owed)
            .into_iter()
            .partition(|owed| owed.waiting.is_empty() && !self.held(owed.id, owed.key));
        self.owed = still_held;
        payable.into_iter().map(|owed| owed.release).collect()
    }

    pub(crate) fn waits_on(&self, window: u64) -> bool {
        self.owed
            .iter()
            .any(|owed| owed.waiting.iter().any(|(waiting, _)| *waiting == window))
    }

    pub(crate) fn fenced(&mut self, window: u64, before: u64) {
        for owed in &mut self.owed {
            owed.waiting
                .retain(|(waiting, sampling)| *waiting != window || sampling.frame >= before);
        }
    }

    fn retire(
        &mut self,
        id: ImageId,
        key: u64,
        sampled: Vec<(u64, Sampling)>,
        release: Release,
    ) -> Option<Release> {
        if !sampled.is_empty() || self.held(id, key) {
            self.owed.push(Owed {
                id,
                key,
                release,
                waiting: sampled,
            });
            None
        } else {
            Some(release)
        }
    }
}

pub(crate) fn stop_sampling(window: u64, images: &[(ImageId, Sampling)]) -> Vec<Release> {
    let mut registry = registry().lock();
    for (id, sampling) in images {
        if let Some(entry) = registry.entries.get_mut(id)
            && entry.sampling.get(&window) == Some(sampling)
        {
            entry.sampling.remove(&window);
        }
        for owed in registry.owed.iter_mut().filter(|owed| owed.id == *id) {
            owed.waiting.retain(|waiting| *waiting != (window, *sampling));
        }
    }
    registry.take_payable()
}

pub(crate) fn forget_scene(window: u64) {
    let mut registry = registry().lock();
    for entry in registry.entries.values_mut() {
        entry.in_scene.remove(&window);
    }
}

pub(crate) fn forget_window(window: u64) {
    let mut registry = registry().lock();
    for entry in registry.entries.values_mut() {
        entry.sampling.remove(&window);
        entry.in_scene.remove(&window);
    }
}

pub(crate) fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportSupport {
    Unknown,
    Supported { device_uuid: [u8; 16] },
    Unsupported { reason: String },
}

fn support_slot() -> &'static Mutex<ImportSupport> {
    static SUPPORT: OnceLock<Mutex<ImportSupport>> = OnceLock::new();
    SUPPORT.get_or_init(|| Mutex::new(ImportSupport::Unknown))
}

pub fn import_support() -> ImportSupport {
    support_slot().lock().clone()
}

pub(crate) fn record_support(device: &wgpu::Device) {
    *support_slot().lock() = vulkan::support(device);
}

fn window_alpha_slot() -> &'static Mutex<Option<bool>> {
    static ALPHA: OnceLock<Mutex<Option<bool>>> = OnceLock::new();
    ALPHA.get_or_init(Default::default)
}

pub fn window_offers_premultiplied_alpha() -> Option<bool> {
    *window_alpha_slot().lock()
}

pub(crate) fn record_window_alpha(premultiplied: bool) {
    *window_alpha_slot().lock() = Some(premultiplied);
}

pub struct ExternalImage {
    id: ImageId,
}

impl ExternalImage {
    pub fn register(id: ImageId) -> Self {
        registry().lock().entries.entry(id).or_default();
        Self { id }
    }

    pub fn id(&self) -> ImageId {
        self.id
    }

    pub fn insert(&self, key: u64, texture: DmabufTexture) {
        self.insert_source(key, Source::Dmabuf(texture));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn insert_texture(&self, key: u64, texture: wgpu::Texture) {
        self.insert_source(key, Source::Native(texture));
    }

    fn insert_source(&self, key: u64, source: Source) {
        if let Some(entry) = registry().lock().entries.get_mut(&self.id) {
            entry.textures.insert(key, Arc::new(source));
        }
    }

    pub fn remove(&self, key: u64) {
        let mut registry = registry().lock();
        let Some(entry) = registry.entries.get_mut(&self.id) else {
            return;
        };
        entry.textures.remove(&key);
        let mut now = None;
        if entry.current == Some(key) {
            entry.current = None;
            let sampled = entry.sampled();
            if let Some(release) = entry.current_release.take() {
                now = registry.retire(self.id, key, sampled, release);
            }
        }
        drop(registry);
        if let Some(release) = now {
            release();
        }
    }

    pub fn keys(&self) -> Vec<u64> {
        registry()
            .lock()
            .entries
            .get(&self.id)
            .map(|entry| entry.textures.keys().copied().collect())
            .unwrap_or_default()
    }

    pub fn show(&self, key: u64, release: Release) -> Result<(), Release> {
        let mut registry = registry().lock();
        let Some(entry) = registry
            .entries
            .get_mut(&self.id)
            .filter(|entry| entry.textures.contains_key(&key))
        else {
            return Err(release);
        };
        let sampled = entry.sampled();
        let previous = entry.current.zip(entry.current_release.replace(release));
        entry.current = Some(key);
        entry.shown = entry.shown.wrapping_add(1);
        let now = previous
            .and_then(|(previous, release)| registry.retire(self.id, previous, sampled, release));
        drop(registry);
        if let Some(release) = now {
            release();
        }
        Ok(())
    }

    pub fn set_delegated(&self, delegated: bool) {
        if let Some(entry) = registry().lock().entries.get_mut(&self.id) {
            entry.delegated = delegated;
        }
    }

    pub fn set_underlay(&self, underlay: bool) {
        if let Some(entry) = registry().lock().entries.get_mut(&self.id) {
            entry.underlay = underlay;
        }
    }

    pub fn hide(&self) {
        let mut registry = registry().lock();
        let Some(entry) = registry.entries.get_mut(&self.id) else {
            return;
        };
        let sampled = entry.sampled();
        let previous = entry.current.take().zip(entry.current_release.take());
        let now = previous
            .and_then(|(previous, release)| registry.retire(self.id, previous, sampled, release));
        drop(registry);
        if let Some(release) = now {
            release();
        }
    }

    pub fn report(&self) -> Report {
        registry()
            .lock()
            .entries
            .get(&self.id)
            .map(|entry| entry.report)
            .unwrap_or_default()
    }

    pub fn failure(&self) -> Option<String> {
        registry()
            .lock()
            .entries
            .get(&self.id)
            .and_then(|entry| entry.failure.clone())
    }
}

impl Drop for ExternalImage {
    fn drop(&mut self) {
        let mut registry = registry().lock();
        let mut now = None;
        if let Some(mut entry) = registry.entries.remove(&self.id) {
            let sampled = entry.sampled();
            if let Some((key, release)) = entry.current.zip(entry.current_release.take()) {
                now = registry.retire(self.id, key, sampled, release);
            }
        }
        drop(registry);
        if let Some(release) = now {
            release();
        }
    }
}

pub(crate) struct Imported {
    pub(crate) source: Arc<Source>,
    pub(crate) view: wgpu::TextureView,
    pub(crate) texture: wgpu::Texture,
    pub(crate) generation: u64,
    pub(crate) acquired: bool,
}

impl Imported {
    pub(crate) fn needs_ownership_transfer(&self) -> bool {
        matches!(*self.source, Source::Dmabuf(_))
    }
}

pub(crate) fn import(
    device: &wgpu::Device,
    source: &Arc<Source>,
    generation: u64,
) -> anyhow::Result<Imported> {
    let texture = match &**source {
        Source::Dmabuf(dmabuf) => vulkan::import(device, dmabuf)?,
        #[cfg(any(test, feature = "test-support"))]
        Source::Native(texture) => texture.clone(),
    };
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Ok(Imported {
        source: Arc::clone(source),
        view,
        texture,
        generation,
        acquired: false,
    })
}

#[cfg(any(test, feature = "test-support"))]
static HANDOVERS: Mutex<Vec<(ImageId, u64, bool)>> = Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn record_handover(id: ImageId, key: u64, acquire: bool) {
    HANDOVERS.lock().push((id, key, acquire));
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_handovers(id: ImageId) -> Vec<(u64, bool)> {
    let mut handovers = HANDOVERS.lock();
    let (mine, others): (Vec<_>, Vec<_>) = handovers
        .drain(..)
        .partition(|(image, _, _)| *image == id);
    *handovers = others;
    mine.into_iter()
        .map(|(_, key, acquire)| (key, acquire))
        .collect()
}

pub(crate) struct Transfer<'a> {
    pub(crate) texture: &'a wgpu::Texture,
    pub(crate) acquire: bool,
}

pub(crate) fn transfer_ownership(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    transfers: &[Transfer<'_>],
) {
    if transfers.is_empty() {
        return;
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("external texture ownership"),
    });
    vulkan::record_transfers(device, &mut encoder, transfers);
    queue.submit(std::iter::once(encoder.finish()));
}

mod vulkan {
    use std::os::fd::{AsRawFd, IntoRawFd};

    use anyhow::{Context as _, anyhow, bail};
    use ash::vk;
    use wgpu::hal::api::Vulkan;

    use super::{
        DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB8888, DRM_FORMAT_XRGB8888, DmabufTexture,
        ImportSupport, Transfer,
    };

    const LABEL: &str = "external texture";

    pub(super) fn support(device: &wgpu::Device) -> ImportSupport {
        if !device
            .features()
            .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
        {
            return ImportSupport::Unsupported {
                reason: "the window's GPU device cannot import dmabuf memory".to_string(),
            };
        }
        let Some(hal_device) = (unsafe { device.as_hal::<Vulkan>() }) else {
            return ImportSupport::Unsupported {
                reason: "the window does not render with Vulkan".to_string(),
            };
        };
        let instance = hal_device.shared_instance().raw_instance();
        let mut id = vk::PhysicalDeviceIDProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
        unsafe {
            instance
                .get_physical_device_properties2(hal_device.raw_physical_device(), &mut properties)
        };
        ImportSupport::Supported {
            device_uuid: id.device_uuid,
        }
    }

    fn vk_format(fourcc: u32) -> anyhow::Result<vk::Format> {
        match fourcc {
            DRM_FORMAT_ARGB8888 | DRM_FORMAT_XRGB8888 => Ok(vk::Format::B8G8R8A8_UNORM),
            DRM_FORMAT_ABGR8888 => Ok(vk::Format::R8G8B8A8_UNORM),
            other => bail!(
                "the frame format {} is not one the window imports",
                String::from_utf8_lossy(&other.to_le_bytes())
            ),
        }
    }

    fn wgpu_format(format: vk::Format) -> wgpu::TextureFormat {
        if format == vk::Format::R8G8B8A8_UNORM {
            wgpu::TextureFormat::Rgba8Unorm
        } else {
            wgpu::TextureFormat::Bgra8Unorm
        }
    }

    pub(super) fn import(
        device: &wgpu::Device,
        frame: &DmabufTexture,
    ) -> anyhow::Result<wgpu::Texture> {
        if !device
            .features()
            .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
        {
            bail!("the window's GPU device cannot import dmabuf memory");
        }
        let format = vk_format(frame.fourcc)?;
        let [plane] = frame.planes.as_slice() else {
            bail!(
                "a frame of {} planes is not one the window imports",
                frame.planes.len()
            );
        };
        let hal_device = unsafe { device.as_hal::<Vulkan>() }
            .ok_or_else(|| anyhow!("the window does not render with Vulkan"))?;
        let raw = hal_device.raw_device().clone();
        let instance = hal_device.shared_instance().raw_instance().clone();
        let physical = hal_device.raw_physical_device();

        let supported = unsafe { modifier_supported(&instance, physical, format, frame) };
        if !supported {
            bail!(
                "the window's GPU cannot sample the frame's layout (modifier {:#x}, {}x{})",
                frame.modifier,
                frame.width,
                frame.height
            );
        }

        let layouts = [vk::SubresourceLayout {
            offset: plane.offset,
            row_pitch: u64::from(plane.stride),
            ..Default::default()
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(frame.modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: frame.width,
                height: frame.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut explicit)
            .push_next(&mut external);
        let image = unsafe { raw.create_image(&info, None) }
            .context("the window cannot create an image for the frame")?;
        let memory = match unsafe { bind_memory(&raw, &instance, physical, image, plane) } {
            Ok(memory) => memory,
            Err(error) => {
                unsafe { raw.destroy_image(image, None) };
                return Err(error);
            }
        };

        let size = wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        };
        let texture_format = wgpu_format(format);
        let hal_texture = unsafe {
            hal_device.texture_from_raw(
                image,
                &wgpu::hal::TextureDescriptor {
                    label: Some(LABEL),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: texture_format,
                    usage: wgpu::TextureUses::RESOURCE,
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: vec![],
                },
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
            )
        };
        drop(hal_device);
        Ok(unsafe {
            device.create_texture_from_hal::<Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some(LABEL),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: texture_format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
                true,
            )
        })
    }

    unsafe fn modifier_supported(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        format: vk::Format,
        frame: &DmabufTexture,
    ) -> bool {
        let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
            .drm_format_modifier(frame.modifier)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .push_next(&mut modifier_info)
            .push_next(&mut external_info);
        let mut external_properties = vk::ExternalImageFormatProperties::default();
        let mut properties =
            vk::ImageFormatProperties2::default().push_next(&mut external_properties);
        let result = unsafe {
            instance.get_physical_device_image_format_properties2(physical, &info, &mut properties)
        };
        let limits = properties.image_format_properties.max_extent;
        result.is_ok()
            && external_properties
                .external_memory_properties
                .external_memory_features
                .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            && frame.width <= limits.width
            && frame.height <= limits.height
    }

    unsafe fn bind_memory(
        raw: &ash::Device,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        image: vk::Image,
        plane: &super::DmabufPlane,
    ) -> anyhow::Result<vk::DeviceMemory> {
        let requirements = unsafe { raw.get_image_memory_requirements(image) };
        let fd = plane
            .fd
            .try_clone()
            .context("cannot duplicate the frame descriptor")?;
        let fd_device = ash::khr::external_memory_fd::Device::new(instance, raw);
        let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
        unsafe {
            fd_device.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_properties,
            )
        }
        .context("the window's GPU does not recognise the frame's memory")?;
        let memory_properties = unsafe { instance.get_physical_device_memory_properties(physical) };
        let bits = requirements.memory_type_bits & fd_properties.memory_type_bits;
        let type_index = (0..memory_properties.memory_type_count)
            .find(|index| bits & (1 << index) != 0)
            .ok_or_else(|| anyhow!("no memory type of the window's GPU holds the frame"))?;
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(fd.as_raw_fd());
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let allocation = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(type_index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        let memory = unsafe { raw.allocate_memory(&allocation, None) }
            .context("the window's GPU refused the frame's memory")?;
        let _ = fd.into_raw_fd();
        if let Err(error) = unsafe { raw.bind_image_memory(image, memory, 0) } {
            unsafe { raw.free_memory(memory, None) };
            return Err(anyhow!("cannot bind the frame's memory: {error}"));
        }
        Ok(memory)
    }

    pub(super) fn record_transfers(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        transfers: &[Transfer<'_>],
    ) {
        let Some(hal_device) = (unsafe { device.as_hal::<Vulkan>() }) else {
            return;
        };
        let family = hal_device.queue_family_index();
        let raw = hal_device.raw_device().clone();
        drop(hal_device);
        let images: Vec<vk::Image> = transfers
            .iter()
            .filter_map(|transfer| unsafe {
                transfer
                    .texture
                    .as_hal::<Vulkan>()
                    .map(|texture| texture.raw_handle())
            })
            .collect();
        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let barriers: Vec<vk::ImageMemoryBarrier<'_>> = transfers
            .iter()
            .zip(images)
            .map(|(transfer, image)| {
                let barrier = vk::ImageMemoryBarrier::default()
                    .image(image)
                    .subresource_range(range);
                if transfer.acquire {
                    barrier
                        .src_access_mask(vk::AccessFlags::empty())
                        .dst_access_mask(vk::AccessFlags::SHADER_READ)
                        .old_layout(vk::ImageLayout::GENERAL)
                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                        .dst_queue_family_index(family)
                } else {
                    barrier
                        .src_access_mask(vk::AccessFlags::SHADER_READ)
                        .dst_access_mask(vk::AccessFlags::empty())
                        .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .src_queue_family_index(family)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                }
            })
            .collect();
        unsafe {
            encoder.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let Some(encoder) = encoder else { return };
                raw.cmd_pipeline_barrier(
                    encoder.raw_handle(),
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
            });
        }
    }
}

pub mod occlusion {
    use gpui::{
        AtlasTextureId, Bounds, ImageId, PathCurve, PathPaint, PathTile, Point, PrimitiveBatch,
        Quad, ScaledPixels, Scene, Size,
    };

    use super::{Report, registry, report_hook};
    use crate::WgpuAtlas;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Page {
        pub texture: AtlasTextureId,
        pub bounds: Bounds<ScaledPixels>,
        pub covered: bool,
    }

    #[derive(Default)]
    pub struct Occlusion {
        pages: Vec<Page>,
        paints: Vec<PathPaint>,
        curves: Vec<PathCurve>,
        tiles: Vec<PathTile>,
    }

    fn visible(area: Bounds<ScaledPixels>) -> bool {
        area.size.width.0 > 0. && area.size.height.0 > 0.
    }

    fn strip(
        origin: Point<ScaledPixels>,
        width: ScaledPixels,
        height: ScaledPixels,
    ) -> Bounds<ScaledPixels> {
        Bounds {
            origin,
            size: Size { width, height },
        }
    }

    impl Occlusion {
        pub fn compute(
            &mut self,
            scene: &Scene,
            mut is_page: impl FnMut(AtlasTextureId) -> bool,
        ) -> &[Page] {
            self.pages.clear();
            for batch in scene.batches() {
                match batch {
                    PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                        let page = is_page(texture_id);
                        for sprite in &scene.polychrome_sprites[range] {
                            let area = sprite.bounds.intersect(&sprite.content_mask.bounds);
                            self.cover(area);
                            if page && visible(area) {
                                self.pages.push(Page {
                                    texture: texture_id,
                                    bounds: area,
                                    covered: false,
                                });
                            }
                        }
                    }
                    _ if self.pages.is_empty() => {}
                    PrimitiveBatch::Shadows(range) => {
                        for shadow in &scene.shadows[range] {
                            if shadow.color.is_transparent() {
                                continue;
                            }
                            let reach = shadow.blur_radius * 2.;
                            let spread = Bounds {
                                origin: Point {
                                    x: shadow.bounds.origin.x - reach,
                                    y: shadow.bounds.origin.y - reach,
                                },
                                size: Size {
                                    width: shadow.bounds.size.width + reach * 2.,
                                    height: shadow.bounds.size.height + reach * 2.,
                                },
                            };
                            self.cover(spread.intersect(&shadow.content_mask.bounds));
                        }
                    }
                    PrimitiveBatch::Quads(range) => {
                        for quad in &scene.quads[range] {
                            self.cover_quad(quad);
                        }
                    }
                    PrimitiveBatch::Paths(range) => {
                        for path in &scene.paths[range] {
                            self.paints.clear();
                            self.curves.clear();
                            self.tiles.clear();
                            path.append_to(&mut self.paints, &mut self.curves, &mut self.tiles);
                            for index in 0..self.paints.len() {
                                let paint = self.paints[index];
                                if !paint.color.is_transparent() {
                                    self.cover(paint.bounds.intersect(&paint.content_mask.bounds));
                                }
                            }
                        }
                    }
                    PrimitiveBatch::Underlines(range) => {
                        for underline in &scene.underlines[range] {
                            if !underline.color.is_transparent() {
                                self.cover(
                                    underline.bounds.intersect(&underline.content_mask.bounds),
                                );
                            }
                        }
                    }
                    PrimitiveBatch::MonochromeSprites { range, .. } => {
                        for sprite in &scene.monochrome_sprites[range] {
                            self.cover(sprite.bounds.intersect(&sprite.content_mask.bounds));
                        }
                    }
                    PrimitiveBatch::SubpixelSprites { range, .. } => {
                        for sprite in &scene.subpixel_sprites[range] {
                            self.cover(sprite.bounds.intersect(&sprite.content_mask.bounds));
                        }
                    }
                    PrimitiveBatch::Surfaces(range) => {
                        for surface in &scene.surfaces[range] {
                            self.cover(surface.bounds.intersect(&surface.content_mask.bounds));
                        }
                    }
                    PrimitiveBatch::NativeViews(range) => {
                        for view in &scene.native_views[range] {
                            self.cover(view.bounds.intersect(&view.content_mask.bounds));
                        }
                    }
                }
            }
            &self.pages
        }

        fn cover(&mut self, area: Bounds<ScaledPixels>) {
            if !visible(area) {
                return;
            }
            for page in &mut self.pages {
                if !page.covered && page.bounds.intersects(&area) {
                    page.covered = true;
                }
            }
        }

        fn cover_quad(&mut self, quad: &Quad) {
            let mask = quad.content_mask.bounds;
            if !quad.background.is_transparent() {
                self.cover(quad.bounds.intersect(&mask));
                return;
            }
            if quad.border_color.is_transparent() {
                return;
            }
            let bounds = quad.bounds;
            let widths = quad.border_widths;
            let right = bounds.origin.x + bounds.size.width;
            let bottom = bounds.origin.y + bounds.size.height;
            let strips = [
                strip(bounds.origin, bounds.size.width, widths.top),
                strip(
                    Point {
                        x: bounds.origin.x,
                        y: bottom - widths.bottom,
                    },
                    bounds.size.width,
                    widths.bottom,
                ),
                strip(bounds.origin, widths.left, bounds.size.height),
                strip(
                    Point {
                        x: right - widths.right,
                        y: bounds.origin.y,
                    },
                    widths.right,
                    bounds.size.height,
                ),
            ];
            for area in strips {
                self.cover(area.intersect(&mask));
            }
        }
    }

    #[derive(Default)]
    pub struct FramePages {
        occlusion: Occlusion,
        found: Vec<(ImageId, Page)>,
        known: Vec<ImageId>,
        skipped: Vec<AtlasTextureId>,
        punched: Vec<AtlasTextureId>,
        reports: Vec<(ImageId, Report)>,
        frame: u64,
        transparent: bool,
        window: u64,
    }

    impl FramePages {
        pub fn set_transparent(&mut self, transparent: bool) {
            self.transparent = transparent;
        }

        pub fn begin(&mut self, scene: &Scene, atlas: &WgpuAtlas) {
            self.frame = self.frame.wrapping_add(1);
            self.window = atlas.external_window();
            self.found.clear();
            self.skipped.clear();
            self.reports.clear();
            let pages = self
                .occlusion
                .compute(scene, |texture| atlas.is_external_texture(texture));
            for page in pages {
                if let Some(id) = atlas.external_image(page.texture) {
                    match self.found.iter_mut().find(|(found, _)| *found == id) {
                        Some((_, seen)) => seen.covered |= page.covered,
                        None => self.found.push((id, *page)),
                    }
                }
            }
            atlas.external_images_into(&mut self.known);
            self.settle(|_| true);
            if let Some(hook) = report_hook() {
                for (id, report) in &self.reports {
                    hook(*id, *report);
                }
            }
            self.settle(|report| report.in_scene);
        }

        fn settle(&mut self, keep: impl Fn(&Report) -> bool) {
            self.skipped.clear();
            self.punched.clear();
            self.reports.clear();
            let mut registry = registry().lock();
            for id in &self.known {
                let Some(entry) = registry.entries.get_mut(id) else {
                    continue;
                };
                let page = self
                    .found
                    .iter()
                    .find(|(found, _)| found == id)
                    .map(|(_, page)| page);
                if page.is_some() {
                    entry.in_scene.insert(self.window);
                } else {
                    entry.in_scene.remove(&self.window);
                    if !entry.in_scene.is_empty() {
                        continue;
                    }
                }
                let report = match page {
                    Some(page) if entry.delegated && entry.underlay && self.transparent => {
                        self.punched.push(page.texture);
                        Report {
                            frame: self.frame,
                            in_scene: true,
                            covered: page.covered,
                            drawn: false,
                            punched: true,
                        }
                    }
                    Some(page) => {
                        let drawn = page.covered || !entry.delegated || entry.underlay;
                        if !drawn {
                            self.skipped.push(page.texture);
                        }
                        Report {
                            frame: self.frame,
                            in_scene: true,
                            covered: page.covered,
                            drawn,
                            punched: false,
                        }
                    }
                    None => Report {
                        frame: self.frame,
                        in_scene: false,
                        covered: false,
                        drawn: false,
                        punched: false,
                    },
                };
                entry.report = report;
                if keep(&report) {
                    self.reports.push((*id, report));
                }
            }
        }

        pub fn skips(&self, texture: AtlasTextureId) -> bool {
            self.skipped.contains(&texture)
        }

        pub fn punches(&self, texture: AtlasTextureId) -> bool {
            self.punched.contains(&texture)
        }
    }
}
