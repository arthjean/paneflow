use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use paneflow_browser_proto::surface::BYTES_PER_PIXEL;
use paneflow_browser_proto::{FrameDescriptor, PlaneLayout, TabId};

use crate::shared_memory::{Mapping, SharedFd};

pub type FrameWaker = Arc<dyn Fn(TabId) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserFrame {
    pub tab: TabId,
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub content: FrameContent,
}

impl BrowserFrame {
    pub fn pixels(&self) -> &[u8] {
        match &self.content {
            FrameContent::Pixels(pixels) => pixels,
            FrameContent::Texture { .. } | FrameContent::Shared { .. } => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameContent {
    Pixels(Vec<u8>),
    Texture {
        pool: Arc<GpuPool>,
        slot: u32,
    },
    Shared {
        surface: Arc<SharedSurface>,
        slot: u32,
    },
}

pub struct SharedSurface {
    pub tab: TabId,
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    maps: Vec<Mapping>,
}

impl std::fmt::Debug for SharedSurface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SharedSurface")
            .field("tab", &self.tab)
            .field("generation", &self.generation)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .field("slots", &self.maps.len())
            .finish()
    }
}

impl PartialEq for SharedSurface {
    fn eq(&self, other: &Self) -> bool {
        self.tab == other.tab && self.generation == other.generation
    }
}

impl Eq for SharedSurface {}

impl SharedSurface {
    pub fn new(
        tab: TabId,
        generation: u64,
        width: u32,
        height: u32,
        stride: u32,
        fds: Vec<SharedFd>,
    ) -> Result<Self, String> {
        let len = (stride as usize)
            .checked_mul(height as usize)
            .ok_or("the frame surface has no addressable size")?;
        if stride < width.saturating_mul(BYTES_PER_PIXEL) {
            return Err(format!(
                "the frame stride {stride} is narrower than {width} pixels"
            ));
        }
        let maps = fds
            .into_iter()
            .map(|fd| Mapping::read_only(fd, len))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            tab,
            generation,
            width,
            height,
            stride,
            maps,
        })
    }

    pub fn slot_count(&self) -> u32 {
        u32::try_from(self.maps.len()).unwrap_or(u32::MAX)
    }

    pub fn slot_bytes(&self) -> usize {
        self.stride as usize * self.height as usize
    }

    #[cfg(unix)]
    pub fn slot_fd(&self, slot: u32) -> std::io::Result<SharedFd> {
        self.maps
            .get(slot as usize)
            .ok_or_else(|| std::io::Error::other(format!("the surface has no slot {slot}")))?
            .try_clone_fd()
    }

    pub fn pixels(&self, slot: u32) -> Option<Vec<u8>> {
        let mapping = self.maps.get(slot as usize)?;
        let row = usize::try_from(self.width.checked_mul(BYTES_PER_PIXEL)?).ok()?;
        let bytes = mapping.bytes();
        let mut pixels = Vec::with_capacity(row * self.height as usize);
        for line in 0..self.height as usize {
            let start = line * self.stride as usize;
            pixels.extend_from_slice(bytes.get(start..start + row)?);
        }
        Some(pixels)
    }
}

#[derive(Debug)]
pub struct GpuPool {
    pub tab: TabId,
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<PlaneLayout>,
    pub slots: Vec<Vec<GpuHandle>>,
}

#[derive(Debug)]
pub enum GpuHandle {
    Fd(SharedFd),
    #[cfg(target_os = "macos")]
    Surface(crate::surfaces::SurfaceHandle),
}

impl PartialEq for GpuPool {
    fn eq(&self, other: &Self) -> bool {
        self.tab == other.tab && self.generation == other.generation
    }
}

impl Eq for GpuPool {}

impl GpuPool {
    pub fn slot_count(&self) -> u32 {
        u32::try_from(self.slots.len()).unwrap_or(u32::MAX)
    }

    #[cfg(unix)]
    pub fn slot_fds(&self, slot: u32) -> std::io::Result<Vec<SharedFd>> {
        let handles = self
            .slots
            .get(slot as usize)
            .ok_or_else(|| std::io::Error::other(format!("the pool has no slot {slot}")))?;
        handles
            .iter()
            .map(|handle| match handle {
                GpuHandle::Fd(fd) => fd.try_clone(),
                #[cfg(target_os = "macos")]
                GpuHandle::Surface(_) => Err(std::io::Error::other(
                    "a page surface is shared by Mach port, not by descriptor",
                )),
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    pub fn slot_surface(&self, slot: u32) -> Option<&crate::surfaces::SurfaceHandle> {
        match self.slots.get(slot as usize)?.first()? {
            GpuHandle::Surface(surface) => Some(surface),
            GpuHandle::Fd(_) => None,
        }
    }
}

#[derive(Default)]
struct TabFrames {
    surface: Option<Arc<SharedSurface>>,
    held: bool,
    gpu: Option<Arc<GpuPool>>,
    latest: Option<BrowserFrame>,
    sequence: u64,
    copied: u64,
    replaced: u64,
}

#[derive(Default)]
pub struct FrameStore {
    tabs: Mutex<HashMap<TabId, TabFrames>>,
    waker: Mutex<Option<FrameWaker>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub copied: u64,
    pub replaced_before_taken: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    pub tab: TabId,
    pub generation: u64,
    pub slot: u32,
}

impl TabFrames {
    fn replace_latest(&mut self, frame: BrowserFrame) -> Option<Release> {
        self.sequence += 1;
        if self.latest.is_some() {
            self.replaced += 1;
        }
        let replaced = self.latest.replace(frame);
        match replaced.map(|frame| frame.content) {
            Some(FrameContent::Texture { pool, slot }) => Some(Release {
                tab: pool.tab,
                generation: pool.generation,
                slot,
            }),
            Some(FrameContent::Shared { surface, slot }) => Some(Release {
                tab: surface.tab,
                generation: surface.generation,
                slot,
            }),
            _ => None,
        }
    }
}

impl FrameStore {
    pub fn set_waker(&self, waker: Option<FrameWaker>) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = waker;
    }

    pub fn adopt_surface(
        &self,
        tab: TabId,
        generation: u64,
        width: u32,
        height: u32,
        stride: u32,
        fds: Vec<SharedFd>,
    ) -> Result<(), String> {
        let surface = SharedSurface::new(tab, generation, width, height, stride, fds)?;
        let mut tabs = self.tabs.lock().unwrap_or_else(PoisonError::into_inner);
        tabs.entry(tab).or_default().surface = Some(Arc::new(surface));
        Ok(())
    }

    pub fn hold_pixels(&self, tab: TabId, held: bool) {
        self.tabs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(tab)
            .or_default()
            .held = held;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn adopt_gpu_pool(
        &self,
        tab: TabId,
        generation: u64,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        planes: Vec<PlaneLayout>,
        mut fds: Vec<GpuHandle>,
        slot_count: u32,
    ) -> Result<(), String> {
        if planes.is_empty() {
            return Err("the GPU frame pool declares no plane".to_string());
        }
        let expected = planes.len().saturating_mul(slot_count as usize);
        if fds.len() != expected {
            return Err(format!(
                "the GPU frame pool sent {} descriptors for {expected}",
                fds.len()
            ));
        }
        let mut slots = Vec::with_capacity(slot_count as usize);
        for _ in 0..slot_count {
            let rest = fds.split_off(planes.len());
            slots.push(std::mem::replace(&mut fds, rest));
        }
        let pool = Arc::new(GpuPool {
            tab,
            generation,
            width,
            height,
            fourcc,
            modifier,
            planes,
            slots,
        });
        let mut tabs = self.tabs.lock().unwrap_or_else(PoisonError::into_inner);
        tabs.entry(tab).or_default().gpu = Some(pool);
        Ok(())
    }

    pub fn accept(&self, frame: &FrameDescriptor) -> Vec<Release> {
        match frame {
            FrameDescriptor::SharedMemory { .. } => self.accept_pixels(frame),
            FrameDescriptor::GpuTexture {
                tab,
                slot,
                generation,
                width,
                height,
                ..
            } => self.accept_texture(*tab, *generation, *slot, *width, *height),
        }
    }

    fn accept_texture(
        &self,
        tab: TabId,
        generation: u64,
        slot: u32,
        width: u32,
        height: u32,
    ) -> Vec<Release> {
        let own = Release {
            tab,
            generation,
            slot,
        };
        let replaced = {
            let mut tabs = self.tabs.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = tabs.entry(tab).or_default();
            let Some(pool) = entry
                .gpu
                .as_ref()
                .filter(|pool| {
                    pool.generation == generation
                        && pool.width == width
                        && pool.height == height
                        && slot < pool.slot_count()
                })
                .cloned()
            else {
                return vec![own];
            };
            entry.copied += 1;
            entry.replace_latest(BrowserFrame {
                tab,
                sequence: entry.sequence + 1,
                width,
                height,
                content: FrameContent::Texture { pool, slot },
            })
        };
        self.wake(tab);
        replaced.into_iter().collect()
    }

    fn wake(&self, tab: TabId) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(waker) = waker {
            waker(tab);
        }
    }

    fn accept_pixels(&self, frame: &FrameDescriptor) -> Vec<Release> {
        let FrameDescriptor::SharedMemory {
            tab,
            slot,
            generation,
            width,
            height,
            stride,
            ..
        } = frame
        else {
            return Vec::new();
        };
        let release = Release {
            tab: *tab,
            generation: *generation,
            slot: *slot,
        };
        let replaced = {
            let mut tabs = self.tabs.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = tabs.entry(*tab).or_default();
            let Some(surface) = entry
                .surface
                .as_ref()
                .filter(|surface| {
                    surface.generation == *generation
                        && surface.width == *width
                        && surface.height == *height
                        && surface.stride == *stride
                        && *slot < surface.slot_count()
                })
                .cloned()
            else {
                return vec![release];
            };
            if entry.held {
                entry.copied += 1;
                let replaced = entry.replace_latest(BrowserFrame {
                    tab: *tab,
                    sequence: entry.sequence + 1,
                    width: *width,
                    height: *height,
                    content: FrameContent::Shared {
                        surface,
                        slot: *slot,
                    },
                });
                drop(tabs);
                self.wake(*tab);
                return replaced.into_iter().collect();
            }
            let Some(pixels) = surface.pixels(*slot) else {
                return vec![release];
            };
            entry.copied += 1;
            entry.replace_latest(BrowserFrame {
                tab: *tab,
                sequence: entry.sequence + 1,
                width: *width,
                height: *height,
                content: FrameContent::Pixels(pixels),
            })
        };
        self.wake(*tab);
        std::iter::once(release).chain(replaced).collect()
    }

    pub fn take(&self, tab: TabId) -> Option<BrowserFrame> {
        self.tabs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&tab)
            .and_then(|entry| entry.latest.take())
    }

    pub fn stats(&self, tab: TabId) -> FrameStats {
        self.tabs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tab)
            .map(|entry| FrameStats {
                copied: entry.copied,
                replaced_before_taken: entry.replaced,
            })
            .unwrap_or_default()
    }

    pub fn forget(&self, tab: TabId) {
        self.tabs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&tab);
    }

    pub fn drop_surface(&self, tab: TabId) {
        if let Some(entry) = self
            .tabs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&tab)
        {
            entry.surface = None;
            entry.gpu = None;
            if matches!(
                entry.latest.as_ref().map(|frame| &frame.content),
                Some(FrameContent::Texture { .. } | FrameContent::Shared { .. })
            ) {
                entry.latest = None;
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::shared_memory::anonymous_for_test;
    use paneflow_browser_proto::{PixelFormat, PlaneLayout};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn descriptor(slot: u32, generation: u64) -> FrameDescriptor {
        FrameDescriptor::SharedMemory {
            tab: TabId(1),
            slot,
            generation,
            width: 2,
            height: 2,
            stride: 8,
            format: PixelFormat::Bgra8,
        }
    }

    #[test]
    fn only_the_most_recent_frame_is_kept_until_taken_and_each_slot_is_released() {
        let store = FrameStore::default();
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&woken);
        store.set_waker(Some(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        })));
        let fds = (0..3)
            .map(|value| anonymous_for_test(&[value as u8; 16]))
            .collect();
        store.adopt_surface(TabId(1), 5, 2, 2, 8, fds).unwrap();
        for slot in 0..3 {
            let releases = store.accept(&descriptor(slot, 5));
            assert_eq!(
                releases,
                [Release {
                    tab: TabId(1),
                    generation: 5,
                    slot
                }]
            );
        }
        let latest = store.take(TabId(1)).unwrap();
        assert_eq!(latest.content, FrameContent::Pixels(vec![2u8; 16]));
        assert_eq!(latest.sequence, 3);
        assert!(store.take(TabId(1)).is_none());
        assert_eq!(
            store.stats(TabId(1)),
            FrameStats {
                copied: 3,
                replaced_before_taken: 2
            }
        );
        assert_eq!(woken.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_held_shared_frame_keeps_its_slot_until_the_consumer_or_a_newer_frame_lets_it_go() {
        let store = FrameStore::default();
        let fds = (0..3)
            .map(|value| anonymous_for_test(&[value as u8 + 1; 16]))
            .collect();
        store.adopt_surface(TabId(1), 5, 2, 2, 8, fds).unwrap();
        store.hold_pixels(TabId(1), true);
        assert!(store.accept(&descriptor(0, 5)).is_empty());
        assert_eq!(
            store.accept(&descriptor(1, 5)),
            [Release {
                tab: TabId(1),
                generation: 5,
                slot: 0
            }]
        );
        let latest = store.take(TabId(1)).unwrap();
        let FrameContent::Shared { surface, slot } = latest.content else {
            panic!("a held frame was expected");
        };
        assert_eq!((surface.generation, slot), (5, 1));
        assert_eq!(surface.pixels(1).unwrap(), vec![2u8; 16]);
        assert!(surface.slot_fd(1).is_ok());
        assert!(store.accept(&descriptor(2, 5)).is_empty());
        store.hold_pixels(TabId(1), false);
        assert_eq!(store.accept(&descriptor(0, 5)).len(), 2);
        assert_eq!(
            store.take(TabId(1)).unwrap().content,
            FrameContent::Pixels(vec![1u8; 16])
        );
    }

    #[test]
    fn a_frame_of_an_old_generation_is_released_without_being_kept() {
        let store = FrameStore::default();
        let fds = vec![anonymous_for_test(&[1u8; 16])];
        store.adopt_surface(TabId(1), 5, 2, 2, 8, fds).unwrap();
        let releases = store.accept(&descriptor(0, 4));
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].generation, 4);
        assert!(store.take(TabId(1)).is_none());
        assert_eq!(store.accept(&descriptor(7, 5)).len(), 1);
        assert!(store.take(TabId(1)).is_none());
    }

    fn texture(slot: u32, generation: u64) -> FrameDescriptor {
        FrameDescriptor::GpuTexture {
            tab: TabId(1),
            slot,
            generation,
            width: 2,
            height: 2,
            format: PixelFormat::Bgra8,
            modifier: 7,
        }
    }

    fn gpu_pool(store: &FrameStore, generation: u64) {
        let fds = (0..3)
            .map(|_| GpuHandle::Fd(anonymous_for_test(&[0u8; 16])))
            .collect();
        store
            .adopt_gpu_pool(
                TabId(1),
                generation,
                2,
                2,
                u32::from_le_bytes(*b"AR24"),
                7,
                vec![PlaneLayout {
                    offset: 0,
                    stride: 8,
                }],
                fds,
                3,
            )
            .unwrap();
    }

    fn release(slot: u32, generation: u64) -> Release {
        Release {
            tab: TabId(1),
            generation,
            slot,
        }
    }

    #[test]
    fn a_texture_frame_is_held_until_the_window_releases_it_and_a_replaced_one_is_released() {
        let store = FrameStore::default();
        gpu_pool(&store, 9);
        assert!(store.accept(&texture(0, 9)).is_empty());
        assert_eq!(store.accept(&texture(1, 9)), [release(0, 9)]);
        let latest = store.take(TabId(1)).unwrap();
        let FrameContent::Texture { pool, slot } = latest.content else {
            panic!("a texture frame was expected");
        };
        assert_eq!((pool.generation, slot), (9, 1));
        assert_eq!(pool.slot_fds(1).unwrap().len(), 1);
        assert!(store.accept(&texture(2, 9)).is_empty());
        assert_eq!(store.accept(&texture(0, 8)), [release(0, 8)]);
        assert_eq!(store.accept(&texture(5, 9)), [release(5, 9)]);
    }

    #[test]
    fn a_pool_with_the_wrong_number_of_descriptors_is_refused() {
        let store = FrameStore::default();
        let fds = (0..2)
            .map(|_| GpuHandle::Fd(anonymous_for_test(&[0u8; 16])))
            .collect();
        let refused = store.adopt_gpu_pool(
            TabId(1),
            1,
            2,
            2,
            0,
            0,
            vec![PlaneLayout {
                offset: 0,
                stride: 8,
            }],
            fds,
            3,
        );
        assert!(refused.unwrap_err().contains("2 descriptors for 3"));
    }

    #[test]
    fn a_pixel_frame_after_an_untaken_texture_frame_releases_the_texture_slot() {
        let store = FrameStore::default();
        gpu_pool(&store, 3);
        let fds = vec![anonymous_for_test(&[4u8; 16])];
        store.adopt_surface(TabId(1), 5, 2, 2, 8, fds).unwrap();
        assert!(store.accept(&texture(2, 3)).is_empty());
        assert_eq!(
            store.accept(&descriptor(0, 5)),
            [release(0, 5), release(2, 3)]
        );
        store.drop_surface(TabId(1));
        assert!(store.take(TabId(1)).is_some());
        assert!(store.accept(&texture(1, 3)).len() == 1);
    }
}
