use paneflow_browser_proto::surface::Rect;
use paneflow_browser_proto::{PlaneLayout, TabId};

#[cfg(any(target_os = "linux", test))]
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
#[cfg(target_os = "linux")]
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePlane {
    pub fd: i32,
    pub offset: u64,
    pub stride: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceleratedFrame {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<FramePlane>,
    #[cfg(target_os = "macos")]
    pub io_surface: usize,
    #[cfg(windows)]
    pub shared_handle: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layer {
    View,
    Popup,
}

#[derive(Debug)]
pub struct ExportedPool {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<PlaneLayout>,
    pub fds: Vec<crate::shm::SharedHandle>,
}

pub trait FrameDevice {
    fn capture(&mut self, tab: TabId, layer: Layer, frame: &AcceleratedFrame)
    -> Result<(), String>;
    fn read_back(&mut self, tab: TabId, layer: Layer) -> Result<Vec<u8>, String>;
    fn export_pool(
        &mut self,
        tab: TabId,
        generation: u64,
        width: u32,
        height: u32,
        slots: u32,
        preferred: &[u64],
    ) -> Result<ExportedPool, String>;
    fn compose(
        &mut self,
        tab: TabId,
        generation: u64,
        slot: u32,
        popup: Option<Rect>,
    ) -> Result<(), String>;
    fn drop_pool(&mut self, tab: TabId, generation: u64);
    fn forget(&mut self, tab: TabId);
    #[cfg(test)]
    fn pools(&self) -> usize;
}

#[cfg(any(target_os = "linux", test))]
pub fn prefer(exportable: Vec<u64>, preferred: &[u64]) -> Vec<u64> {
    let shared: Vec<u64> = exportable
        .iter()
        .copied()
        .filter(|modifier| preferred.contains(modifier))
        .collect();
    if shared.is_empty() {
        exportable
    } else {
        shared
    }
}

pub fn parse_uuid(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (index, byte) in uuid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(uuid)
}

#[derive(Default)]
pub struct Unavailable;

impl FrameDevice for Unavailable {
    fn capture(&mut self, _: TabId, _: Layer, _: &AcceleratedFrame) -> Result<(), String> {
        Err("the browser host has no GPU device".to_string())
    }

    fn read_back(&mut self, _: TabId, _: Layer) -> Result<Vec<u8>, String> {
        Err("the browser host has no GPU device".to_string())
    }

    fn export_pool(
        &mut self,
        _: TabId,
        _: u64,
        _: u32,
        _: u32,
        _: u32,
        _: &[u64],
    ) -> Result<ExportedPool, String> {
        Err("the browser host has no GPU device".to_string())
    }

    fn compose(&mut self, _: TabId, _: u64, _: u32, _: Option<Rect>) -> Result<(), String> {
        Err("the browser host has no GPU device".to_string())
    }

    fn drop_pool(&mut self, _: TabId, _: u64) {}

    fn forget(&mut self, _: TabId) {}

    #[cfg(test)]
    fn pools(&self) -> usize {
        0
    }
}

#[cfg(target_os = "linux")]
pub use vulkan::Vulkan;

#[cfg(target_os = "macos")]
#[path = "gpu_macos.rs"]
mod iosurface;

#[cfg(target_os = "macos")]
pub use iosurface::IoSurfaces;

#[cfg(windows)]
#[path = "gpu_windows.rs"]
mod d3d11;

#[cfg(windows)]
pub use d3d11::{D3d11Frames, DXGI_FORMAT_B8G8R8A8, DXGI_FORMAT_R8G8B8A8};

#[cfg(target_os = "linux")]
mod vulkan {
    use std::ffi::CStr;
    use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};

    use ash::vk;

    use std::collections::HashMap;

    use super::{
        AcceleratedFrame, DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB8888, ExportedPool, FrameDevice,
        Layer, PlaneLayout, Rect, TabId,
    };

    const EXTENSIONS: [&CStr; 3] = [
        ash::khr::external_memory_fd::NAME,
        ash::ext::external_memory_dma_buf::NAME,
        ash::ext::image_drm_format_modifier::NAME,
    ];

    fn failed(what: &str) -> impl FnOnce(vk::Result) -> String + '_ {
        move |error| format!("{what}: {error}")
    }

    struct Image {
        image: vk::Image,
        memory: vk::DeviceMemory,
        width: u32,
        height: u32,
        format: vk::Format,
    }

    struct Slot {
        image: Image,
        external: bool,
    }

    #[derive(Default)]
    struct TabImages {
        captures: HashMap<Layer, Image>,
        pools: HashMap<u64, Vec<Slot>>,
        readback: Option<(vk::Buffer, vk::DeviceMemory, u64, *mut u8)>,
    }

    struct Device {
        device: ash::Device,
        physical: vk::PhysicalDevice,
        queue: vk::Queue,
        family: u32,
        pool: vk::CommandPool,
        commands: vk::CommandBuffer,
        fence: vk::Fence,
        memory: vk::PhysicalDeviceMemoryProperties,
        fd: ash::khr::external_memory_fd::Device,
        modifiers: ash::ext::image_drm_format_modifier::Device,
    }

    pub struct Vulkan {
        _entry: ash::Entry,
        instance: ash::Instance,
        candidates: Vec<vk::PhysicalDevice>,
        device: Option<Device>,
        unreadable: HashMap<(u32, u64), String>,
        tabs: HashMap<TabId, TabImages>,
    }

    impl Vulkan {
        pub fn open(preferred: [u8; 16]) -> Result<Self, String> {
            let entry = unsafe { ash::Entry::load() }
                .map_err(|error| format!("the Vulkan loader is not available: {error}"))?;
            let application = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_2);
            let info = vk::InstanceCreateInfo::default().application_info(&application);
            let instance = unsafe { entry.create_instance(&info, None) }
                .map_err(failed("cannot create a Vulkan instance"))?;
            let mut candidates: Vec<(bool, vk::PhysicalDevice)> =
                unsafe { instance.enumerate_physical_devices() }
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|physical| unsafe { has_extensions(&instance, *physical) })
                    .map(|physical| {
                        let mut id = vk::PhysicalDeviceIDProperties::default();
                        let mut properties =
                            vk::PhysicalDeviceProperties2::default().push_next(&mut id);
                        unsafe {
                            instance.get_physical_device_properties2(physical, &mut properties)
                        };
                        (id.device_uuid != preferred, physical)
                    })
                    .collect();
            candidates.sort_by_key(|(other, _)| *other);
            if candidates.is_empty() {
                unsafe { instance.destroy_instance(None) };
                return Err("no GPU can share dmabuf memory with the window".to_string());
            }
            Ok(Self {
                _entry: entry,
                instance,
                candidates: candidates
                    .into_iter()
                    .map(|(_, physical)| physical)
                    .collect(),
                device: None,
                unreadable: HashMap::new(),
                tabs: HashMap::new(),
            })
        }

        fn device_for(&mut self, frame: &AcceleratedFrame) -> Result<&Device, String> {
            if self.device.is_none() {
                if let Some(reason) = self.unreadable.get(&(frame.fourcc, frame.modifier)) {
                    return Err(reason.clone());
                }
                let mut reasons = Vec::new();
                for physical in self.candidates.clone() {
                    match unsafe { Device::create(&self.instance, physical) } {
                        Ok(device) => match unsafe { device.import(&self.instance, frame) } {
                            Ok(source) => {
                                unsafe { device.destroy(&source) };
                                self.device = Some(device);
                                break;
                            }
                            Err(reason) => {
                                reasons.push(reason);
                                unsafe { device.close() };
                            }
                        },
                        Err(reason) => reasons.push(reason),
                    }
                }
                if self.device.is_none() {
                    let reason = format!(
                        "no GPU of the browser host can read Chromium's frames ({})",
                        reasons.join("; ")
                    );
                    self.unreadable
                        .insert((frame.fourcc, frame.modifier), reason.clone());
                    return Err(reason);
                }
            }
            self.device
                .as_ref()
                .ok_or_else(|| "the browser host has no GPU device".to_string())
        }
    }

    impl Drop for Vulkan {
        fn drop(&mut self) {
            let tabs: Vec<TabId> = self.tabs.keys().copied().collect();
            for tab in tabs {
                self.forget(tab);
            }
            if let Some(device) = self.device.take() {
                unsafe { device.close() };
            }
            unsafe { self.instance.destroy_instance(None) };
        }
    }

    unsafe fn has_extensions(instance: &ash::Instance, physical: vk::PhysicalDevice) -> bool {
        let available =
            unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap_or_default();
        EXTENSIONS.iter().all(|wanted| {
            available
                .iter()
                .any(|extension| extension.extension_name_as_c_str().ok() == Some(*wanted))
        })
    }

    fn vk_format(fourcc: u32) -> Result<vk::Format, String> {
        match fourcc {
            DRM_FORMAT_ARGB8888 => Ok(vk::Format::B8G8R8A8_UNORM),
            DRM_FORMAT_ABGR8888 => Ok(vk::Format::R8G8B8A8_UNORM),
            other => Err(format!(
                "Chromium painted in the format {}, which the browser host does not read",
                String::from_utf8_lossy(&other.to_le_bytes())
            )),
        }
    }

    fn fourcc(format: vk::Format) -> u32 {
        if format == vk::Format::R8G8B8A8_UNORM {
            DRM_FORMAT_ABGR8888
        } else {
            DRM_FORMAT_ARGB8888
        }
    }

    fn color_range() -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        }
    }

    fn layers() -> vk::ImageSubresourceLayers {
        vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        }
    }

    struct Barrier {
        image: vk::Image,
        old: vk::ImageLayout,
        new: vk::ImageLayout,
        from: u32,
        to: u32,
    }

    impl Device {
        unsafe fn create(
            instance: &ash::Instance,
            physical: vk::PhysicalDevice,
        ) -> Result<Self, String> {
            let families =
                unsafe { instance.get_physical_device_queue_family_properties(physical) };
            let family = families
                .iter()
                .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .and_then(|index| u32::try_from(index).ok())
                .ok_or_else(|| "the GPU has no graphics queue".to_string())?;
            let priorities = [1.0f32];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let names: Vec<*const std::ffi::c_char> =
                EXTENSIONS.iter().map(|name| name.as_ptr()).collect();
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names);
            let device = unsafe { instance.create_device(physical, &info, None) }
                .map_err(failed("cannot open the GPU"))?;
            let queue = unsafe { device.get_device_queue(family, 0) };
            let pool = unsafe {
                device.create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
            }
            .map_err(failed("cannot create a command pool"))?;
            let commands = unsafe {
                device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }
            .map_err(failed("cannot allocate a command buffer"))?
            .into_iter()
            .next()
            .ok_or_else(|| "the GPU returned no command buffer".to_string())?;
            let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
                .map_err(failed("cannot create a fence"))?;
            let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
            Ok(Self {
                fd: ash::khr::external_memory_fd::Device::new(instance, &device),
                modifiers: ash::ext::image_drm_format_modifier::Device::new(instance, &device),
                device,
                physical,
                queue,
                family,
                pool,
                commands,
                fence,
                memory,
            })
        }

        unsafe fn close(self) {
            unsafe {
                let _ = self.device.device_wait_idle();
                self.device.destroy_fence(self.fence, None);
                self.device.destroy_command_pool(self.pool, None);
                self.device.destroy_device(None);
            }
        }

        unsafe fn destroy(&self, image: &Image) {
            unsafe {
                self.device.destroy_image(image.image, None);
                self.device.free_memory(image.memory, None);
            }
        }

        fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
            (0..self.memory.memory_type_count).find(|index| {
                bits & (1 << index) != 0
                    && self.memory.memory_types[*index as usize]
                        .property_flags
                        .contains(flags)
            })
        }

        unsafe fn import(
            &self,
            instance: &ash::Instance,
            frame: &AcceleratedFrame,
        ) -> Result<Image, String> {
            let format = vk_format(frame.fourcc)?;
            let [plane] = frame.planes.as_slice() else {
                return Err(format!(
                    "Chromium painted a frame of {} planes",
                    frame.planes.len()
                ));
            };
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
                .usage(vk::ImageUsageFlags::TRANSFER_SRC)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .push_next(&mut explicit)
                .push_next(&mut external);
            let image = unsafe { self.device.create_image(&info, None) }
                .map_err(failed("cannot describe Chromium's frame"))?;
            let fd = match unsafe { BorrowedFd::borrow_raw(plane.fd) }.try_clone_to_owned() {
                Ok(fd) => fd,
                Err(error) => {
                    unsafe { self.device.destroy_image(image, None) };
                    return Err(format!("cannot duplicate Chromium's frame: {error}"));
                }
            };
            let mut properties = vk::MemoryFdPropertiesKHR::default();
            let known = unsafe {
                self.fd.get_memory_fd_properties(
                    vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                    fd.as_raw_fd(),
                    &mut properties,
                )
            };
            let requirements = unsafe { self.device.get_image_memory_requirements(image) };
            let memory_type = known.ok().and_then(|()| {
                self.memory_type(
                    requirements.memory_type_bits & properties.memory_type_bits,
                    vk::MemoryPropertyFlags::empty(),
                )
            });
            let Some(memory_type) = memory_type else {
                unsafe { self.device.destroy_image(image, None) };
                return Err("this GPU cannot read Chromium's frame memory".to_string());
            };
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
                .fd(fd.as_raw_fd());
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let allocation = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type)
                .push_next(&mut import)
                .push_next(&mut dedicated);
            let memory = match unsafe { self.device.allocate_memory(&allocation, None) } {
                Ok(memory) => memory,
                Err(error) => {
                    unsafe { self.device.destroy_image(image, None) };
                    return Err(format!("this GPU refused Chromium's frame memory: {error}"));
                }
            };
            let _ = fd.into_raw_fd();
            let bound = unsafe { self.device.bind_image_memory(image, memory, 0) };
            let image = Image {
                image,
                memory,
                width: frame.width,
                height: frame.height,
                format,
            };
            if let Err(error) = bound {
                unsafe { self.destroy(&image) };
                return Err(format!("cannot bind Chromium's frame memory: {error}"));
            }
            let _ = instance;
            Ok(image)
        }

        unsafe fn owned_image(
            &self,
            width: u32,
            height: u32,
            format: vk::Format,
        ) -> Result<Image, String> {
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED);
            let image = unsafe { self.device.create_image(&info, None) }
                .map_err(failed("cannot create a capture image"))?;
            let requirements = unsafe { self.device.get_image_memory_requirements(image) };
            let Some(memory_type) = self.memory_type(
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            ) else {
                unsafe { self.device.destroy_image(image, None) };
                return Err("the GPU has no memory for a capture image".to_string());
            };
            let allocation = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type);
            let memory = match unsafe { self.device.allocate_memory(&allocation, None) } {
                Ok(memory) => memory,
                Err(error) => {
                    unsafe { self.device.destroy_image(image, None) };
                    return Err(format!("cannot allocate a capture image: {error}"));
                }
            };
            let image = Image {
                image,
                memory,
                width,
                height,
                format,
            };
            if let Err(error) = unsafe { self.device.bind_image_memory(image.image, memory, 0) } {
                unsafe { self.destroy(&image) };
                return Err(format!("cannot bind a capture image: {error}"));
            }
            Ok(image)
        }

        unsafe fn exportable_modifiers(
            &self,
            instance: &ash::Instance,
            format: vk::Format,
            width: u32,
            height: u32,
        ) -> Vec<u64> {
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
            let mut properties = vk::FormatProperties2::default().push_next(&mut list);
            unsafe {
                instance.get_physical_device_format_properties2(
                    self.physical,
                    format,
                    &mut properties,
                )
            };
            let count = list.drm_format_modifier_count as usize;
            let mut entries = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
                .drm_format_modifier_properties(&mut entries);
            let mut properties = vk::FormatProperties2::default().push_next(&mut list);
            unsafe {
                instance.get_physical_device_format_properties2(
                    self.physical,
                    format,
                    &mut properties,
                )
            };
            let needed =
                vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST;
            entries
                .iter()
                .filter(|entry| {
                    entry.drm_format_modifier_plane_count == 1
                        && entry.drm_format_modifier_tiling_features.contains(needed)
                })
                .map(|entry| entry.drm_format_modifier)
                .filter(|modifier| unsafe {
                    self.exportable(instance, format, *modifier, width, height)
                })
                .collect()
        }

        unsafe fn exportable(
            &self,
            instance: &ash::Instance,
            format: vk::Format,
            modifier: u64,
            width: u32,
            height: u32,
        ) -> bool {
            let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                .drm_format_modifier(modifier)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
                .push_next(&mut modifier_info)
                .push_next(&mut external_info);
            let mut external = vk::ExternalImageFormatProperties::default();
            let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external);
            let result = unsafe {
                instance.get_physical_device_image_format_properties2(
                    self.physical,
                    &info,
                    &mut properties,
                )
            };
            let extent = properties.image_format_properties.max_extent;
            let features = external.external_memory_properties.external_memory_features;
            result.is_ok()
                && features.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
                && features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
                && width <= extent.width
                && height <= extent.height
        }

        unsafe fn exported_slot(
            &self,
            modifiers: &[u64],
            width: u32,
            height: u32,
            format: vk::Format,
        ) -> Result<(Image, OwnedFd, u64, PlaneLayout), String> {
            let mut list = vk::ImageDrmFormatModifierListCreateInfoEXT::default()
                .drm_format_modifiers(modifiers);
            let mut external = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .push_next(&mut list)
                .push_next(&mut external);
            let image = unsafe { self.device.create_image(&info, None) }
                .map_err(failed("cannot create a shared frame texture"))?;
            let requirements = unsafe { self.device.get_image_memory_requirements(image) };
            let Some(memory_type) = self.memory_type(
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            ) else {
                unsafe { self.device.destroy_image(image, None) };
                return Err("the GPU has no memory for a shared frame texture".to_string());
            };
            let mut export = vk::ExportMemoryAllocateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let allocation = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type)
                .push_next(&mut export)
                .push_next(&mut dedicated);
            let memory = match unsafe { self.device.allocate_memory(&allocation, None) } {
                Ok(memory) => memory,
                Err(error) => {
                    unsafe { self.device.destroy_image(image, None) };
                    return Err(format!("cannot allocate a shared frame texture: {error}"));
                }
            };
            let image = Image {
                image,
                memory,
                width,
                height,
                format,
            };
            if let Err(error) = unsafe { self.device.bind_image_memory(image.image, memory, 0) } {
                unsafe { self.destroy(&image) };
                return Err(format!("cannot bind a shared frame texture: {error}"));
            }
            let fd = unsafe {
                self.fd.get_memory_fd(
                    &vk::MemoryGetFdInfoKHR::default()
                        .memory(memory)
                        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
                )
            };
            let fd = match fd {
                Ok(fd) => unsafe { OwnedFd::from_raw_fd(fd) },
                Err(error) => {
                    unsafe { self.destroy(&image) };
                    return Err(format!("cannot share a frame texture: {error}"));
                }
            };
            let mut chosen = vk::ImageDrmFormatModifierPropertiesEXT::default();
            if let Err(error) = unsafe {
                self.modifiers
                    .get_image_drm_format_modifier_properties(image.image, &mut chosen)
            } {
                unsafe { self.destroy(&image) };
                return Err(format!("cannot read the shared texture's layout: {error}"));
            }
            let layout = unsafe {
                self.device.get_image_subresource_layout(
                    image.image,
                    vk::ImageSubresource {
                        aspect_mask: vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
                        mip_level: 0,
                        array_layer: 0,
                    },
                )
            };
            let plane = PlaneLayout {
                offset: layout.offset,
                stride: u32::try_from(layout.row_pitch).unwrap_or(u32::MAX),
            };
            Ok((image, fd, chosen.drm_format_modifier, plane))
        }

        unsafe fn run(
            &self,
            record: impl FnOnce(&ash::Device, vk::CommandBuffer),
        ) -> Result<(), String> {
            unsafe {
                self.device
                    .reset_command_buffer(self.commands, vk::CommandBufferResetFlags::empty())
                    .map_err(failed("cannot reset the GPU commands"))?;
                self.device
                    .begin_command_buffer(
                        self.commands,
                        &vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                    )
                    .map_err(failed("cannot record the GPU commands"))?;
                record(&self.device, self.commands);
                self.device
                    .end_command_buffer(self.commands)
                    .map_err(failed("cannot finish the GPU commands"))?;
                let buffers = [self.commands];
                let submit = [vk::SubmitInfo::default().command_buffers(&buffers)];
                self.device
                    .queue_submit(self.queue, &submit, self.fence)
                    .map_err(failed("cannot submit the GPU commands"))?;
                let waited = self.device.wait_for_fences(&[self.fence], true, u64::MAX);
                let _ = self.device.reset_fences(&[self.fence]);
                waited.map_err(failed("the GPU did not finish the copy"))
            }
        }

        fn barriers(&self, device: &ash::Device, commands: vk::CommandBuffer, list: &[Barrier]) {
            let barriers: Vec<vk::ImageMemoryBarrier<'_>> = list
                .iter()
                .map(|barrier| {
                    vk::ImageMemoryBarrier::default()
                        .image(barrier.image)
                        .subresource_range(color_range())
                        .old_layout(barrier.old)
                        .new_layout(barrier.new)
                        .src_queue_family_index(barrier.from)
                        .dst_queue_family_index(barrier.to)
                        .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                        .dst_access_mask(
                            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                        )
                })
                .collect();
            unsafe {
                device.cmd_pipeline_barrier(
                    commands,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
            }
        }

        fn copy(
            device: &ash::Device,
            commands: vk::CommandBuffer,
            from: &Image,
            to: &Image,
            at: (i32, i32),
        ) {
            let width = from.width.min(to.width.saturating_sub(at.0.max(0) as u32));
            let height = from
                .height
                .min(to.height.saturating_sub(at.1.max(0) as u32));
            if width == 0 || height == 0 {
                return;
            }
            let region = vk::ImageCopy {
                src_subresource: layers(),
                src_offset: vk::Offset3D::default(),
                dst_subresource: layers(),
                dst_offset: vk::Offset3D {
                    x: at.0.max(0),
                    y: at.1.max(0),
                    z: 0,
                },
                extent: vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                },
            };
            unsafe {
                device.cmd_copy_image(
                    commands,
                    from.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    to.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            }
        }
    }

    impl FrameDevice for Vulkan {
        fn capture(
            &mut self,
            tab: TabId,
            layer: Layer,
            frame: &AcceleratedFrame,
        ) -> Result<(), String> {
            self.device_for(frame)?;
            let instance = self.instance.clone();
            let Some(device) = self.device.as_ref() else {
                return Err("the browser host has no GPU device".to_string());
            };
            let source = unsafe { device.import(&instance, frame) }?;
            let images = self.tabs.entry(tab).or_default();
            let reuse = images.captures.get(&layer).is_some_and(|image| {
                image.width == source.width
                    && image.height == source.height
                    && image.format == source.format
            });
            if !reuse {
                if let Some(old) = images.captures.remove(&layer) {
                    unsafe { device.destroy(&old) };
                }
                match unsafe { device.owned_image(source.width, source.height, source.format) } {
                    Ok(image) => {
                        images.captures.insert(layer, image);
                    }
                    Err(reason) => {
                        unsafe { device.destroy(&source) };
                        return Err(reason);
                    }
                }
            }
            let Some(capture) = images.captures.get(&layer) else {
                unsafe { device.destroy(&source) };
                return Err("the capture image is missing".to_string());
            };
            let family = device.family;
            let ran = unsafe {
                device.run(|raw, commands| {
                    device.barriers(
                        raw,
                        commands,
                        &[
                            Barrier {
                                image: source.image,
                                old: vk::ImageLayout::GENERAL,
                                new: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                from: vk::QUEUE_FAMILY_EXTERNAL,
                                to: family,
                            },
                            Barrier {
                                image: capture.image,
                                old: vk::ImageLayout::UNDEFINED,
                                new: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                from: vk::QUEUE_FAMILY_IGNORED,
                                to: vk::QUEUE_FAMILY_IGNORED,
                            },
                        ],
                    );
                    Device::copy(raw, commands, &source, capture, (0, 0));
                    device.barriers(
                        raw,
                        commands,
                        &[
                            Barrier {
                                image: source.image,
                                old: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                new: vk::ImageLayout::GENERAL,
                                from: family,
                                to: vk::QUEUE_FAMILY_EXTERNAL,
                            },
                            Barrier {
                                image: capture.image,
                                old: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                                new: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                from: vk::QUEUE_FAMILY_IGNORED,
                                to: vk::QUEUE_FAMILY_IGNORED,
                            },
                        ],
                    );
                })
            };
            unsafe { device.destroy(&source) };
            ran
        }

        fn read_back(&mut self, tab: TabId, layer: Layer) -> Result<Vec<u8>, String> {
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| "no frame has been captured yet".to_string())?;
            let images = self
                .tabs
                .get_mut(&tab)
                .ok_or_else(|| "no frame was captured for this tab".to_string())?;
            let capture = images
                .captures
                .get(&layer)
                .ok_or_else(|| "no frame was captured for this layer".to_string())?;
            let len = u64::from(capture.width) * u64::from(capture.height) * 4;
            let fits = images
                .readback
                .as_ref()
                .is_some_and(|(_, _, size, _)| *size >= len);
            if !fits {
                if let Some((buffer, memory, _, _)) = images.readback.take() {
                    unsafe {
                        device.device.destroy_buffer(buffer, None);
                        device.device.free_memory(memory, None);
                    }
                }
                images.readback = Some(unsafe { readback_buffer(device, len) }?);
            }
            let Some((buffer, _, _, mapped)) = images.readback else {
                return Err("the readback buffer is missing".to_string());
            };
            let region = vk::BufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: layers(),
                image_offset: vk::Offset3D::default(),
                image_extent: vk::Extent3D {
                    width: capture.width,
                    height: capture.height,
                    depth: 1,
                },
            };
            unsafe {
                device.run(|raw, commands| {
                    raw.cmd_copy_image_to_buffer(
                        commands,
                        capture.image,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        buffer,
                        &[region],
                    );
                    raw.cmd_pipeline_barrier(
                        commands,
                        vk::PipelineStageFlags::TRANSFER,
                        vk::PipelineStageFlags::HOST,
                        vk::DependencyFlags::empty(),
                        &[],
                        &[vk::BufferMemoryBarrier::default()
                            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .dst_access_mask(vk::AccessFlags::HOST_READ)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .buffer(buffer)
                            .offset(0)
                            .size(vk::WHOLE_SIZE)],
                        &[],
                    );
                })
            }?;
            let bytes = usize::try_from(len).map_err(|_| "the frame is too large".to_string())?;
            let mut pixels = vec![0u8; bytes];
            unsafe { std::ptr::copy_nonoverlapping(mapped, pixels.as_mut_ptr(), bytes) };
            if capture.format == vk::Format::R8G8B8A8_UNORM {
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            Ok(pixels)
        }

        fn export_pool(
            &mut self,
            tab: TabId,
            generation: u64,
            width: u32,
            height: u32,
            slots: u32,
            preferred: &[u64],
        ) -> Result<ExportedPool, String> {
            let instance = self.instance.clone();
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| "no frame has been captured yet".to_string())?;
            let images = self.tabs.entry(tab).or_default();
            let format = images
                .captures
                .get(&Layer::View)
                .map_or(vk::Format::B8G8R8A8_UNORM, |capture| capture.format);
            let modifiers =
                unsafe { device.exportable_modifiers(&instance, format, width, height) };
            if modifiers.is_empty() {
                return Err(format!(
                    "the GPU cannot share a {width} x {height} texture with the window"
                ));
            }
            let modifiers = super::prefer(modifiers, preferred);
            let mut pool = Vec::with_capacity(slots as usize);
            let mut fds = Vec::with_capacity(slots as usize);
            let mut description = None;
            for _ in 0..slots {
                match unsafe { device.exported_slot(&modifiers, width, height, format) } {
                    Ok((image, fd, modifier, plane)) => {
                        description.get_or_insert((modifier, plane));
                        fds.push(fd);
                        pool.push(Slot {
                            image,
                            external: false,
                        });
                    }
                    Err(reason) => {
                        for slot in pool {
                            unsafe { device.destroy(&slot.image) };
                        }
                        return Err(reason);
                    }
                }
            }
            let Some((modifier, plane)) = description else {
                return Err("the shared frame pool is empty".to_string());
            };
            images.pools.insert(generation, pool);
            Ok(ExportedPool {
                width,
                height,
                fourcc: fourcc(format),
                modifier,
                planes: vec![plane],
                fds,
            })
        }

        fn compose(
            &mut self,
            tab: TabId,
            generation: u64,
            slot: u32,
            popup: Option<Rect>,
        ) -> Result<(), String> {
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| "no frame has been captured yet".to_string())?;
            let family = device.family;
            let images = self
                .tabs
                .get_mut(&tab)
                .ok_or_else(|| "no frame was captured for this tab".to_string())?;
            let TabImages {
                captures, pools, ..
            } = images;
            let view = captures
                .get(&Layer::View)
                .ok_or_else(|| "no page frame was captured".to_string())?;
            let popup = popup.and_then(|at| captures.get(&Layer::Popup).map(|image| (image, at)));
            let target = pools
                .get_mut(&generation)
                .and_then(|pool| pool.get_mut(slot as usize))
                .ok_or_else(|| format!("the shared frame slot {slot} does not exist"))?;
            let acquire = if target.external {
                Barrier {
                    image: target.image.image,
                    old: vk::ImageLayout::GENERAL,
                    new: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    from: vk::QUEUE_FAMILY_EXTERNAL,
                    to: family,
                }
            } else {
                Barrier {
                    image: target.image.image,
                    old: vk::ImageLayout::UNDEFINED,
                    new: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    from: vk::QUEUE_FAMILY_IGNORED,
                    to: vk::QUEUE_FAMILY_IGNORED,
                }
            };
            let ran = unsafe {
                device.run(|raw, commands| {
                    device.barriers(raw, commands, &[acquire]);
                    Device::copy(raw, commands, view, &target.image, (0, 0));
                    if let Some((image, at)) = popup {
                        Device::copy(raw, commands, image, &target.image, (at.x, at.y));
                    }
                    device.barriers(
                        raw,
                        commands,
                        &[Barrier {
                            image: target.image.image,
                            old: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            new: vk::ImageLayout::GENERAL,
                            from: family,
                            to: vk::QUEUE_FAMILY_EXTERNAL,
                        }],
                    );
                })
            };
            if ran.is_ok() {
                target.external = true;
            }
            ran
        }

        fn drop_pool(&mut self, tab: TabId, generation: u64) {
            let Some(device) = self.device.as_ref() else {
                return;
            };
            if let Some(pool) = self
                .tabs
                .get_mut(&tab)
                .and_then(|images| images.pools.remove(&generation))
            {
                unsafe { device.device.queue_wait_idle(device.queue).ok() };
                for slot in pool {
                    unsafe { device.destroy(&slot.image) };
                }
            }
        }

        fn forget(&mut self, tab: TabId) {
            let Some(images) = self.tabs.remove(&tab) else {
                return;
            };
            let Some(device) = self.device.as_ref() else {
                return;
            };
            unsafe {
                let _ = device.device.queue_wait_idle(device.queue);
                for image in images.captures.values() {
                    device.destroy(image);
                }
                for slot in images.pools.values().flatten() {
                    device.destroy(&slot.image);
                }
                if let Some((buffer, memory, _, _)) = images.readback {
                    device.device.destroy_buffer(buffer, None);
                    device.device.free_memory(memory, None);
                }
            }
        }

        #[cfg(test)]
        fn pools(&self) -> usize {
            self.tabs.values().map(|images| images.pools.len()).sum()
        }
    }

    unsafe fn readback_buffer(
        device: &Device,
        len: u64,
    ) -> Result<(vk::Buffer, vk::DeviceMemory, u64, *mut u8), String> {
        let info = vk::BufferCreateInfo::default()
            .size(len)
            .usage(vk::BufferUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.device.create_buffer(&info, None) }
            .map_err(failed("cannot create a readback buffer"))?;
        let requirements = unsafe { device.device.get_buffer_memory_requirements(buffer) };
        let Some(memory_type) = device.memory_type(
            requirements.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) else {
            unsafe { device.device.destroy_buffer(buffer, None) };
            return Err("the GPU has no memory the host can read".to_string());
        };
        let allocation = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type);
        let memory = match unsafe { device.device.allocate_memory(&allocation, None) } {
            Ok(memory) => memory,
            Err(error) => {
                unsafe { device.device.destroy_buffer(buffer, None) };
                return Err(format!("cannot allocate a readback buffer: {error}"));
            }
        };
        let mapped = unsafe {
            device
                .device
                .bind_buffer_memory(buffer, memory, 0)
                .and_then(|()| {
                    device
                        .device
                        .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                })
        };
        match mapped {
            Ok(pointer) => Ok((buffer, memory, len, pointer.cast())),
            Err(error) => {
                unsafe {
                    device.device.destroy_buffer(buffer, None);
                    device.device.free_memory(memory, None);
                }
                Err(format!("cannot map a readback buffer: {error}"))
            }
        }
    }
}
