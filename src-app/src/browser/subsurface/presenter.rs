use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gpui::ImageId;
use paneflow_browser_client::{BrowserFrame, FrameContent, GpuPool, SharedSurface};
use paneflow_browser_control::CompositionState;
use paneflow_browser_proto::TabId;
use paneflow_browser_proto::surface::View;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::{
    self, ZwpLinuxBufferParamsV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_feedback_v1::{
    self, ZwpLinuxDmabufFeedbackV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::{
    self, ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::{self, WpViewport};
use wayland_protocols::wp::viewporter::client::wp_viewporter::{self, WpViewporter};

use super::feedback::{ENTRY_BYTES, Feedback, parse_table};
use super::hold::SlotHold;
use crate::browser::gpu_frames::GpuFrames;

pub(crate) const COVERED: &str = "Paneflow draws over the page";
pub(crate) const REFUSED: &str = "the compositor refused the page's buffer";
pub(crate) const WAITING: &str = "the window is waiting for the page's first frame";
pub(crate) const NO_SHM: &str = "the compositor offers no wl_shm";
pub(crate) const NO_ARGB: &str = "the compositor's wl_shm does not offer argb8888";
pub(crate) const SHM_UNUSABLE: &str = "the page's shared memory cannot back a wl_shm pool";
const MAX_FORMAT_TABLE: usize = 1 << 20;
#[cfg(not(test))]
const DRAIN: Duration = Duration::from_millis(100);
#[cfg(test)]
const DRAIN: Duration = Duration::from_secs(2);

pub(crate) type SharedFrames = Arc<Mutex<GpuFrames>>;

pub(crate) trait Sink: Send + Sync + 'static {
    fn take(&self, tab: TabId) -> Option<BrowserFrame>;
    fn release(&self, tab: TabId, generation: u64, slot: u32);
    fn to_window(&self, tab: TabId, frame: Option<BrowserFrame>);
    fn represent(&self, tab: TabId);
    fn composed(&self, tab: TabId, state: CompositionState);
    fn failed(&self, tab: TabId, reason: &str);
    fn gpu_failed(&self, tab: TabId, reason: &str);
    fn hold_pixels(&self, tab: TabId, held: bool);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stack {
    Below,
    Above(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) view: View,
    pub(crate) visible: bool,
    pub(crate) stack: Stack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sighting {
    pub(crate) in_scene: bool,
    pub(crate) covered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Capability {
    Probing,
    Ready,
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Window,
    Subsurface,
}

struct Globals {
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    dmabuf: ZwpLinuxDmabufV1,
    shm: Option<WlShm>,
}

#[derive(Clone)]
enum Source {
    Gpu(Arc<GpuPool>),
    Shm(Arc<SharedSurface>),
}

const SHM_KEY: u64 = 1 << 63;

impl Source {
    fn key(&self) -> u64 {
        match self {
            Self::Gpu(pool) => pool.generation & !SHM_KEY,
            Self::Shm(surface) => surface.generation | SHM_KEY,
        }
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Self::Gpu(pool) => (pool.width, pool.height),
            Self::Shm(surface) => (surface.width, surface.height),
        }
    }

    fn slot_count(&self) -> u32 {
        match self {
            Self::Gpu(pool) => pool.slot_count(),
            Self::Shm(surface) => surface.slot_count(),
        }
    }
}

struct Objects {
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
}

struct BufferSlot {
    buffer: Option<WlBuffer>,
    held: Option<SlotHold>,
}

struct Pool {
    source: Source,
    generation: u64,
    slots: Vec<BufferSlot>,
    retired: bool,
    requested: bool,
}

struct Latest {
    pool: Source,
    slot: u32,
    hold: SlotHold,
}

struct Tab {
    epoch: u64,
    frames: SharedFrames,
    objects: Option<Objects>,
    placement: Option<Placement>,
    position: Option<(i32, i32)>,
    pools: Vec<Pool>,
    latest: Option<Latest>,
    attached: Option<(u64, u32)>,
    mode: Mode,
    sync: bool,
    desync_pending: bool,
    listed: Option<bool>,
    unshared: Option<&'static str>,
    asked: bool,
    preferred: Vec<u64>,
    failure: Option<String>,
    stack: Option<Stack>,
    reported: Option<CompositionState>,
    commits: u64,
    reasked: bool,
    wants_frame: bool,
}

#[derive(Clone, Copy)]
struct BufferKey {
    tab: TabId,
    epoch: u64,
    generation: u64,
    slot: u32,
}

struct Retiring {
    buffer: WlBuffer,
    _hold: SlotHold,
}

struct Shared {
    globals: Option<Globals>,
    capability: Capability,
    feedback: Feedback,
    tabs: HashMap<TabId, Tab>,
    images: HashMap<ImageId, TabId>,
    buffers: HashMap<ObjectId, BufferKey>,
    params: HashMap<ObjectId, BufferKey>,
    shm_formats: Vec<u32>,
    frames: Vec<TabId>,
    created: Vec<TabId>,
    placed: Vec<TabId>,
    window_visible: bool,
    qh: Option<QueueHandle<Events>>,
    closing: bool,
    next_epoch: u64,
    retiring: HashMap<ObjectId, Retiring>,
    #[cfg(test)]
    presented: u64,
}

struct Inner {
    shared: Mutex<Shared>,
    wake: UnixStream,
    sink: Arc<dyn Sink>,
    parent: WlSurface,
}

pub(crate) struct Presenter {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct Events {
    inner: Arc<Inner>,
}

enum Outbox {
    Window(TabId, Option<BrowserFrame>),
    Composed(TabId, CompositionState),
    Failed(TabId, String),
    GpuFailed(TabId, String),
    Ask(TabId),
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        match (&self.wake).write(&[1]) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(_) => {}
        }
    }

    fn deliver(&self, outbox: Vec<Outbox>) {
        for message in outbox {
            match message {
                Outbox::Window(tab, frame) => self.sink.to_window(tab, frame),
                Outbox::Composed(tab, state) => self.sink.composed(tab, state),
                Outbox::Failed(tab, reason) => self.sink.failed(tab, &reason),
                Outbox::GpuFailed(tab, reason) => self.sink.gpu_failed(tab, &reason),
                Outbox::Ask(tab) => self.sink.represent(tab),
            }
        }
    }
}

fn fourcc_name(fourcc: u32) -> String {
    String::from_utf8_lossy(&fourcc.to_le_bytes()).into_owned()
}

impl Tab {
    fn new(epoch: u64, frames: SharedFrames) -> Self {
        Self {
            epoch,
            frames,
            objects: None,
            placement: None,
            position: None,
            pools: Vec::new(),
            latest: None,
            attached: None,
            mode: Mode::Window,
            sync: false,
            desync_pending: false,
            listed: None,
            unshared: None,
            asked: false,
            preferred: Vec::new(),
            failure: None,
            stack: None,
            reported: None,
            commits: 0,
            reasked: false,
            wants_frame: true,
        }
    }

    fn slot_mut(&mut self, key: &BufferKey) -> Option<&mut BufferSlot> {
        if self.epoch != key.epoch {
            return None;
        }
        self.pools
            .iter_mut()
            .find(|pool| pool.generation == key.generation)?
            .slots
            .get_mut(key.slot as usize)
    }

    fn awaits_release(&self, generation: u64, slot: u32) -> bool {
        self.attached != Some((generation, slot))
            && self
                .pools
                .iter()
                .find(|pool| pool.generation == generation)
                .and_then(|pool| pool.slots.get(slot as usize))
                .is_some_and(|slot| slot.held.is_some())
    }

    fn report(&mut self, tab: TabId, state: CompositionState, outbox: &mut Vec<Outbox>) {
        if self.reported.as_ref() == Some(&state) {
            return;
        }
        self.reported = Some(state.clone());
        outbox.push(Outbox::Composed(tab, state));
    }

    fn delegate(&self, on: bool) {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .delegate(on);
    }

    fn slot_buffer(&self, generation: u64, slot: u32) -> Option<&WlBuffer> {
        self.pools
            .iter()
            .find(|pool| pool.generation == generation && !pool.retired)?
            .slots
            .get(slot as usize)?
            .buffer
            .as_ref()
    }

    fn fits(&self, pool: &Source) -> bool {
        self.placement.is_some_and(|placement| {
            placement.visible && placement.view.pixel_size() == pool.size()
        })
    }

    fn window_reason(&self, capability: &Capability) -> Option<String> {
        if let Some(failure) = &self.failure {
            return Some(failure.clone());
        }
        if let Capability::Unavailable(reason) = capability {
            return Some(reason.clone());
        }
        if *capability == Capability::Probing {
            return Some("the compositor has not described its buffers yet".to_string());
        }
        if let Some(reason) = self.unshared {
            return Some(reason.to_string());
        }
        let latest = self.latest.as_ref()?;
        if let (Source::Gpu(pool), Some(false)) = (&latest.pool, self.listed) {
            return Some(format!(
                "the compositor cannot show the page's buffers ({} with modifier {:#x})",
                fourcc_name(pool.fourcc),
                pool.modifier
            ));
        }
        None
    }

    fn below(&self) -> bool {
        self.stack == Some(Stack::Below)
    }

    fn composed(&self) -> CompositionState {
        match self.stack {
            Some(Stack::Above(reason)) => CompositionState::above(reason),
            _ => CompositionState::Subsurface,
        }
    }

    fn latest_pixels(&self, tab: TabId) -> Option<BrowserFrame> {
        let latest = self.latest.as_ref()?;
        let Source::Shm(surface) = &latest.pool else {
            return None;
        };
        Some(BrowserFrame {
            tab,
            sequence: 0,
            width: surface.width,
            height: surface.height,
            content: FrameContent::Pixels(surface.pixels(latest.slot)?),
        })
    }

    fn back_to_window(&mut self, tab: TabId, outbox: &mut Vec<Outbox>) {
        self.detach(false);
        self.mode = Mode::Window;
        self.delegate(false);
        outbox.push(Outbox::Window(tab, self.latest_pixels(tab)));
    }

    fn promote_below(
        &mut self,
        tab: TabId,
        capability: &Capability,
        visible: bool,
        outbox: &mut Vec<Outbox>,
    ) {
        if self.mode != Mode::Window || !self.below() || !visible {
            return;
        }
        if let Some(reason) = self.window_reason(capability) {
            self.report(tab, CompositionState::window(reason), outbox);
            return;
        }
        if !self.commit_latest(tab, outbox) {
            return;
        }
        self.mode = Mode::Subsurface;
        self.delegate(true);
        self.report(tab, CompositionState::Subsurface, outbox);
        outbox.push(Outbox::Window(tab, None));
    }

    fn commit_latest(&mut self, tab: TabId, outbox: &mut Vec<Outbox>) -> bool {
        let Some(latest) = self.latest.as_ref() else {
            return false;
        };
        let (generation, slot) = (latest.pool.key(), latest.slot);
        if !self.fits(&latest.pool) {
            return false;
        }
        if self.awaits_release(generation, slot) {
            if !self.reasked {
                self.reasked = true;
                outbox.push(Outbox::Ask(tab));
            }
            return false;
        }
        let Some(buffer) = self.slot_buffer(generation, slot).cloned() else {
            return false;
        };
        let (Some(objects), Some(placement)) = (self.objects.as_ref(), self.placement) else {
            return false;
        };
        let hold = latest.hold.clone();
        let (width, height) = latest.pool.size();
        if let Source::Shm(_) = latest.pool {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .cover((width, height));
        }
        if self.desync_pending && self.mode == Mode::Subsurface {
            objects.subsurface.set_desync();
            self.sync = false;
            self.desync_pending = false;
        }
        objects.surface.attach(Some(&buffer), 0, 0);
        objects.surface.damage_buffer(
            0,
            0,
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        );
        objects.viewport.set_destination(
            i32::try_from(placement.view.width).unwrap_or(i32::MAX),
            i32::try_from(placement.view.height).unwrap_or(i32::MAX),
        );
        objects.surface.commit();
        if let Some(slot) = self
            .pools
            .iter_mut()
            .find(|pool| pool.generation == generation)
            .and_then(|pool| pool.slots.get_mut(slot as usize))
        {
            slot.held = Some(hold);
        }
        self.attached = Some((generation, slot));
        self.commits += 1;
        true
    }

    fn detach(&mut self, synchronized: bool) {
        let Some(objects) = self.objects.as_ref() else {
            return;
        };
        if synchronized && !self.sync {
            objects.subsurface.set_sync();
            self.sync = true;
        } else if !synchronized && self.sync {
            objects.subsurface.set_desync();
            self.sync = false;
        }
        self.desync_pending = false;
        objects.surface.attach(None, 0, 0);
        objects.surface.commit();
        self.attached = None;
    }
}

impl Shared {
    fn destroy_unheld(&mut self, tab: TabId) {
        let Some(entry) = self.tabs.get_mut(&tab) else {
            return;
        };
        for pool in entry.pools.iter_mut().filter(|pool| pool.retired) {
            for slot in pool.slots.iter_mut().filter(|slot| slot.held.is_none()) {
                if let Some(buffer) = slot.buffer.take() {
                    self.buffers.remove(&buffer.id());
                    buffer.destroy();
                }
            }
        }
        entry.pools.retain(|pool| {
            !pool.retired
                || pool
                    .slots
                    .iter()
                    .any(|slot| slot.buffer.is_some() || slot.held.is_some())
        });
    }
}

impl Presenter {
    pub(crate) fn start(
        connection: Connection,
        parent: WlSurface,
        sink: Arc<dyn Sink>,
    ) -> Result<Arc<Self>, String> {
        let (wake, wakeup) =
            UnixStream::pair().map_err(|error| format!("cannot create a wake socket: {error}"))?;
        wake.set_nonblocking(true)
            .and_then(|()| wakeup.set_nonblocking(true))
            .map_err(|error| format!("cannot configure the wake socket: {error}"))?;
        let inner = Arc::new(Inner {
            shared: Mutex::new(Shared {
                globals: None,
                capability: Capability::Probing,
                feedback: Feedback::default(),
                tabs: HashMap::new(),
                images: HashMap::new(),
                buffers: HashMap::new(),
                params: HashMap::new(),
                shm_formats: Vec::new(),
                frames: Vec::new(),
                created: Vec::new(),
                placed: Vec::new(),
                window_visible: true,
                qh: None,
                closing: false,
                next_epoch: 0,
                retiring: HashMap::new(),
                #[cfg(test)]
                presented: 0,
            }),
            wake,
            sink,
            parent,
        });
        let running = Arc::clone(&inner);
        let thread = std::thread::Builder::new()
            .name("browser-subsurface".into())
            .spawn(move || run(connection, running, wakeup))
            .map_err(|error| format!("cannot start the subsurface presenter: {error}"))?;
        Ok(Arc::new(Self {
            inner,
            thread: Mutex::new(Some(thread)),
        }))
    }

    #[cfg(test)]
    pub(crate) fn capability(&self) -> Capability {
        self.inner.lock().capability.clone()
    }

    pub(crate) fn attach(&self, tab: TabId, image: ImageId, frames: SharedFrames) {
        let mut shared = self.inner.lock();
        if shared.closing {
            return;
        }
        let failure = shared
            .tabs
            .get(&tab)
            .and_then(|entry| entry.failure.clone());
        if let Some(previous) = shared.tabs.get(&tab)
            && Arc::ptr_eq(&previous.frames, &frames)
        {
            return;
        }
        if let Some(old) = shared.tabs.remove(&tab) {
            retire_tab(&mut shared, old);
        }
        shared.images.retain(|_, owner| *owner != tab);
        shared.images.insert(image, tab);
        shared.next_epoch += 1;
        let mut entry = Tab::new(shared.next_epoch, frames);
        entry.failure = failure;
        shared.tabs.insert(tab, entry);
        shared.placed.push(tab);
        drop(shared);
        self.inner.sink.hold_pixels(tab, true);
        self.inner.wake();
    }

    pub(crate) fn detach(&self, tab: TabId) {
        let mut shared = self.inner.lock();
        shared.images.retain(|_, owner| *owner != tab);
        let (attached, composed) = match shared.tabs.remove(&tab) {
            Some(old) => {
                let composed = old.mode == Mode::Subsurface;
                retire_tab(&mut shared, old);
                (true, composed)
            }
            None => (false, false),
        };
        drop(shared);
        if attached {
            self.inner.sink.hold_pixels(tab, false);
        }
        if composed {
            self.inner.deliver(vec![Outbox::Ask(tab)]);
        }
        self.inner.wake();
    }

    pub(crate) fn shutdown(&self) {
        self.inner.lock().closing = true;
        self.inner.wake();
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    pub(crate) fn composes_below(&self) -> bool {
        self.inner.lock().tabs.values().any(|entry| {
            entry
                .placement
                .is_some_and(|placement| placement.stack == Stack::Below)
        })
    }

    pub(crate) fn fail(&self, tab: TabId, reason: &str) {
        let mut outbox = Vec::new();
        {
            let mut shared = self.inner.lock();
            if let Some(entry) = shared.tabs.get_mut(&tab) {
                entry.failure = Some(reason.to_string());
                if entry.mode == Mode::Subsurface {
                    entry.back_to_window(tab, &mut outbox);
                }
                entry.report(tab, CompositionState::window(reason), &mut outbox);
            }
        }
        self.inner.deliver(outbox);
    }

    pub(crate) fn place(&self, tab: TabId, placement: Placement) {
        let mut shared = self.inner.lock();
        let Some(entry) = shared.tabs.get_mut(&tab) else {
            return;
        };
        if entry.placement == Some(placement) {
            return;
        }
        entry.placement = Some(placement);
        shared.placed.push(tab);
        drop(shared);
        self.inner.wake();
    }

    pub(crate) fn offer(&self, tab: TabId) -> bool {
        let mut shared = self.inner.lock();
        if shared.closing || !shared.tabs.contains_key(&tab) {
            return false;
        }
        if !shared.frames.contains(&tab) {
            shared.frames.push(tab);
        }
        drop(shared);
        self.inner.wake();
        true
    }

    pub(crate) fn preferred(&self, tab: TabId) -> Vec<u64> {
        self.inner
            .lock()
            .tabs
            .get(&tab)
            .map(|entry| entry.preferred.clone())
            .unwrap_or_default()
    }

    pub(crate) fn tab_for(&self, image: ImageId) -> Option<TabId> {
        self.inner.lock().images.get(&image).copied()
    }

    pub(crate) fn set_window_visible(&self, visible: bool) {
        let mut outbox = Vec::new();
        {
            let mut shared = self.inner.lock();
            if shared.window_visible == visible {
                return;
            }
            shared.window_visible = visible;
            if visible {
                outbox.extend(shared.tabs.keys().map(|tab| Outbox::Ask(*tab)));
            } else {
                for (tab, entry) in shared.tabs.iter_mut() {
                    entry.latest = None;
                    entry
                        .frames
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .hide();
                    if entry.mode == Mode::Subsurface {
                        entry.detach(false);
                        entry.mode = Mode::Window;
                        entry.delegate(false);
                        entry.report(
                            *tab,
                            CompositionState::window("the window is not shown"),
                            &mut outbox,
                        );
                    }
                }
            }
        }
        self.inner.deliver(outbox);
        self.inner.wake();
    }

    pub(crate) fn window_frame(&self, tab: TabId, sighting: Sighting) {
        let mut outbox = Vec::new();
        {
            let mut shared = self.inner.lock();
            let capability = shared.capability.clone();
            let visible = shared.window_visible;
            let Some(entry) = shared.tabs.get_mut(&tab) else {
                return;
            };
            if entry.below() {
                return;
            }
            match entry.mode {
                Mode::Subsurface if sighting.covered || !sighting.in_scene => {
                    entry.detach(true);
                    entry.mode = Mode::Window;
                    entry.delegate(false);
                    let reason = if sighting.covered { COVERED } else { WAITING };
                    entry.report(tab, CompositionState::window(reason), &mut outbox);
                }
                Mode::Window if sighting.in_scene && !sighting.covered && visible => {
                    match entry.window_reason(&capability) {
                        Some(reason) => {
                            entry.report(tab, CompositionState::window(reason), &mut outbox);
                        }
                        None => {
                            if let Some(objects) = entry.objects.as_ref()
                                && !entry.sync
                            {
                                objects.subsurface.set_sync();
                                entry.sync = true;
                            }
                            entry.mode = Mode::Subsurface;
                            if entry.commit_latest(tab, &mut outbox) {
                                entry.desync_pending = true;
                                entry.delegate(true);
                                let state = entry.composed();
                                entry.report(tab, state, &mut outbox);
                            } else {
                                entry.mode = Mode::Window;
                                entry.report(tab, CompositionState::window(WAITING), &mut outbox);
                            }
                        }
                    }
                }
                Mode::Window if sighting.covered => {
                    entry.report(tab, CompositionState::window(COVERED), &mut outbox);
                }
                _ => {}
            }
        }
        self.inner.deliver(outbox);
    }

    #[cfg(test)]
    pub(crate) fn presented(&self) -> u64 {
        self.inner.lock().presented
    }

    #[cfg(test)]
    pub(crate) fn commits(&self, tab: TabId) -> u64 {
        self.inner
            .lock()
            .tabs
            .get(&tab)
            .map_or(0, |entry| entry.commits)
    }

    #[cfg(test)]
    pub(crate) fn unreleased(&self, tab: TabId) -> usize {
        self.inner.lock().tabs.get(&tab).map_or(0, |entry| {
            entry
                .pools
                .iter()
                .map(|pool| {
                    (0..pool.slots.len())
                        .filter(|slot| {
                            entry.awaits_release(
                                pool.generation,
                                u32::try_from(*slot).unwrap_or(u32::MAX),
                            )
                        })
                        .count()
                })
                .sum()
        })
    }

    #[cfg(test)]
    pub(crate) fn in_subsurface(&self, tab: TabId) -> bool {
        self.inner
            .lock()
            .tabs
            .get(&tab)
            .is_some_and(|entry| entry.mode == Mode::Subsurface)
    }

    #[cfg(test)]
    pub(crate) fn pools(&self, tab: TabId) -> Vec<(u64, usize)> {
        self.inner
            .lock()
            .tabs
            .get(&tab)
            .map(|entry| {
                entry
                    .pools
                    .iter()
                    .map(|pool| {
                        (
                            pool.generation,
                            pool.slots
                                .iter()
                                .filter(|slot| slot.buffer.is_some())
                                .count(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn retire_tab(shared: &mut Shared, mut tab: Tab) {
    tab.delegate(false);
    if let Some(objects) = tab.objects.take() {
        objects.viewport.destroy();
        objects.subsurface.destroy();
        objects.surface.destroy();
    }
    for pool in tab.pools.drain(..) {
        for slot in pool.slots {
            let Some(buffer) = slot.buffer else {
                continue;
            };
            shared.buffers.remove(&buffer.id());
            match slot.held {
                Some(hold) => {
                    shared.retiring.insert(
                        buffer.id(),
                        Retiring {
                            buffer,
                            _hold: hold,
                        },
                    );
                }
                None => buffer.destroy(),
            }
        }
    }
}

fn run(connection: Connection, inner: Arc<Inner>, mut wakeup: UnixStream) {
    let failure = serve(&connection, &inner, &mut wakeup).err();
    let mut outbox = Vec::new();
    let released_tabs: Vec<TabId>;
    {
        let mut shared = inner.lock();
        shared.closing = true;
        if let Some(reason) = &failure {
            log::warn!("browser subsurface: {reason}");
            shared.capability = Capability::Unavailable(reason.clone());
        }
        let tabs: Vec<TabId> = shared.tabs.keys().copied().collect();
        released_tabs = tabs.clone();
        for tab in tabs {
            if let Some(entry) = shared.tabs.remove(&tab) {
                if let Some(reason) = &failure {
                    outbox.push(Outbox::Failed(tab, reason.clone()));
                    outbox.push(Outbox::Composed(tab, CompositionState::window(reason)));
                }
                if entry.mode == Mode::Subsurface {
                    outbox.push(Outbox::Window(tab, entry.latest_pixels(tab)));
                }
                if failure.is_some() {
                    entry.delegate(false);
                    drop(entry);
                } else {
                    retire_tab(&mut shared, entry);
                }
            }
        }
        for (_, retiring) in shared.retiring.drain() {
            if failure.is_none() {
                retiring.buffer.destroy();
            }
        }
        shared.globals = None;
    }
    let _ = connection.flush();
    inner.deliver(outbox);
    let released: Vec<TabId> = released_tabs;
    for tab in released {
        inner.sink.hold_pixels(tab, false);
    }
}

fn bind(
    globals: &GlobalList,
    qh: &QueueHandle<Events>,
) -> Result<(Globals, ZwpLinuxDmabufFeedbackV1), String> {
    let compositor = globals
        .bind::<WlCompositor, _, _>(qh, 4..=6, ())
        .map_err(|_| "the compositor offers no wl_compositor of version 4".to_string())?;
    let subcompositor = globals
        .bind::<WlSubcompositor, _, _>(qh, 1..=1, ())
        .map_err(|_| "the compositor offers no wl_subcompositor".to_string())?;
    let viewporter = globals
        .bind::<WpViewporter, _, _>(qh, 1..=1, ())
        .map_err(|_| "the compositor offers no wp_viewporter".to_string())?;
    let dmabuf = globals
        .bind::<ZwpLinuxDmabufV1, _, _>(qh, 4..=5, ())
        .map_err(|_| "the compositor offers no zwp_linux_dmabuf_v1 of version 4".to_string())?;
    let feedback = dmabuf.get_default_feedback(qh, ());
    let shm = globals.bind::<WlShm, _, _>(qh, 1..=2, ()).ok();
    Ok((
        Globals {
            compositor,
            subcompositor,
            viewporter,
            dmabuf,
            shm,
        },
        feedback,
    ))
}

fn serve(
    connection: &Connection,
    inner: &Arc<Inner>,
    wakeup: &mut UnixStream,
) -> Result<(), String> {
    let (globals, mut queue): (GlobalList, EventQueue<Events>) =
        registry_queue_init::<Events>(connection)
            .map_err(|error| format!("cannot list the compositor's globals: {error}"))?;
    let qh = queue.handle();
    let mut events = Events {
        inner: Arc::clone(inner),
    };
    let feedback = match bind(&globals, &qh) {
        Ok((bound, feedback)) => {
            let mut shared = inner.lock();
            shared.globals = Some(bound);
            shared.qh = Some(qh.clone());
            Some(feedback)
        }
        Err(reason) => {
            inner.lock().capability = Capability::Unavailable(reason);
            None
        }
    };
    loop {
        process(inner);
        if let Err(error) = queue.flush() {
            return Err(format!("the compositor connection failed: {error}"));
        }
        queue
            .dispatch_pending(&mut events)
            .map_err(|error| format!("the compositor ended the subsurface: {error}"))?;
        if inner.lock().closing {
            if let Some(feedback) = &feedback {
                feedback.destroy();
            }
            return drain(&mut queue, &mut events, inner);
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let (wayland, woken) = wait(guard.connection_fd().as_raw_fd(), wakeup.as_raw_fd(), 1000);
        if wayland {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(format!("the compositor ended the subsurface: {error}")),
            }
        } else {
            drop(guard);
        }
        if woken {
            let mut drained = [0u8; 64];
            while matches!(wakeup.read(&mut drained), Ok(count) if count > 0) {}
        }
        queue
            .dispatch_pending(&mut events)
            .map_err(|error| format!("the compositor ended the subsurface: {error}"))?;
    }
}

fn drain(
    queue: &mut EventQueue<Events>,
    events: &mut Events,
    inner: &Arc<Inner>,
) -> Result<(), String> {
    let mut outbox = Vec::new();
    let tabs: Vec<TabId> = {
        let mut shared = inner.lock();
        let tabs: Vec<TabId> = shared.tabs.keys().copied().collect();
        for tab in &tabs {
            if let Some(entry) = shared.tabs.remove(tab) {
                if entry.mode == Mode::Subsurface {
                    outbox.push(Outbox::Window(*tab, entry.latest_pixels(*tab)));
                }
                retire_tab(&mut shared, entry);
            }
        }
        tabs
    };
    inner.deliver(outbox);
    for tab in tabs {
        inner.sink.hold_pixels(tab, false);
    }
    let deadline = Instant::now() + DRAIN;
    loop {
        queue
            .flush()
            .map_err(|error| format!("the compositor connection failed: {error}"))?;
        queue
            .dispatch_pending(events)
            .map_err(|error| format!("the compositor ended the subsurface: {error}"))?;
        if inner.lock().retiring.is_empty() {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1);
        let (wayland, _) = wait(guard.connection_fd().as_raw_fd(), -1, timeout);
        if wayland {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(format!("the compositor ended the subsurface: {error}")),
            }
        }
    }
}

fn wait(wayland: i32, wake: i32, timeout: i32) -> (bool, bool) {
    let mut fds = [
        libc::pollfd {
            fd: wayland,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
    if ready <= 0 {
        return (false, false);
    }
    let readable = |revents: i16| revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
    (readable(fds[0].revents), readable(fds[1].revents))
}

fn process(inner: &Arc<Inner>) {
    let mut outbox = Vec::new();
    let (placed, created, frames) = {
        let mut shared = inner.lock();
        if shared.capability != Capability::Probing {
            for (tab, entry) in shared.tabs.iter_mut() {
                if std::mem::take(&mut entry.wants_frame) {
                    outbox.push(Outbox::Ask(*tab));
                }
            }
        }
        (
            std::mem::take(&mut shared.placed),
            std::mem::take(&mut shared.created),
            std::mem::take(&mut shared.frames),
        )
    };
    for tab in placed {
        apply_placement(inner, tab, &mut outbox);
    }
    for tab in frames {
        present_frame(inner, tab, &mut outbox);
    }
    {
        let mut shared = inner.lock();
        let tabs: Vec<TabId> = shared.tabs.keys().copied().collect();
        for tab in tabs {
            ensure_buffers(&mut shared, tab, &mut outbox);
        }
    }
    for tab in created {
        let mut shared = inner.lock();
        let capability = shared.capability.clone();
        let visible = shared.window_visible;
        let Some(entry) = shared.tabs.get_mut(&tab) else {
            continue;
        };
        if entry.mode == Mode::Subsurface
            && entry.attached
                != entry
                    .latest
                    .as_ref()
                    .map(|latest| (latest.pool.key(), latest.slot))
        {
            entry.commit_latest(tab, &mut outbox);
        } else {
            entry.promote_below(tab, &capability, visible, &mut outbox);
        }
    }
    inner.deliver(outbox);
}

fn ensure_objects(shared: &mut Shared, tab: TabId, parent: &WlSurface) {
    let (Some(globals), Some(qh)) = (shared.globals.as_ref(), shared.qh.clone()) else {
        return;
    };
    let Some(entry) = shared.tabs.get_mut(&tab) else {
        return;
    };
    if entry.objects.is_some() {
        return;
    }
    let surface = globals.compositor.create_surface(&qh, ());
    let region = globals.compositor.create_region(&qh, ());
    surface.set_input_region(Some(&region));
    region.destroy();
    let subsurface = globals
        .subcompositor
        .get_subsurface(&surface, parent, &qh, ());
    subsurface.set_desync();
    let viewport = globals.viewporter.get_viewport(&surface, &qh, ());
    entry.sync = false;
    entry.objects = Some(Objects {
        surface,
        subsurface,
        viewport,
    });
}

fn apply_placement(inner: &Arc<Inner>, tab: TabId, outbox: &mut Vec<Outbox>) {
    let mut shared = inner.lock();
    ensure_objects(&mut shared, tab, &inner.parent);
    let Some(entry) = shared.tabs.get_mut(&tab) else {
        return;
    };
    let Some(placement) = entry.placement else {
        return;
    };
    let Some(subsurface) = entry
        .objects
        .as_ref()
        .map(|objects| objects.subsurface.clone())
    else {
        return;
    };
    if entry.stack != Some(placement.stack) {
        let changed = entry
            .stack
            .is_some_and(|stack| (stack == Stack::Below) != (placement.stack == Stack::Below));
        match placement.stack {
            Stack::Below => subsurface.place_below(&inner.parent),
            Stack::Above(_) => subsurface.place_above(&inner.parent),
        }
        entry.stack = Some(placement.stack);
        entry
            .frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .underlay(placement.stack == Stack::Below);
        if changed && entry.mode == Mode::Subsurface {
            entry.back_to_window(tab, outbox);
            entry.report(tab, CompositionState::window(WAITING), outbox);
        }
    }
    let position = (placement.x, placement.y);
    if entry.position != Some(position) {
        subsurface.set_position(placement.x, placement.y);
        entry.position = Some(position);
        outbox.push(Outbox::Window(tab, None));
    }
    if !placement.visible && entry.mode == Mode::Subsurface {
        entry.back_to_window(tab, outbox);
        entry.report(
            tab,
            CompositionState::window("the page is not displayed"),
            outbox,
        );
    }
    let capability = shared.capability.clone();
    let visible = shared.window_visible;
    if let Some(entry) = shared.tabs.get_mut(&tab) {
        entry.promote_below(tab, &capability, visible, outbox);
    }
}

fn adopt_pool(shared: &mut Shared, tab: TabId, pool: &Source) {
    let Some(entry) = shared.tabs.get_mut(&tab) else {
        return;
    };
    if entry
        .pools
        .iter()
        .any(|known| known.generation == pool.key())
    {
        return;
    }
    for known in entry.pools.iter_mut() {
        known.retired = true;
    }
    entry.listed = None;
    entry.unshared = None;
    entry.pools.push(Pool {
        source: pool.clone(),
        generation: pool.key(),
        slots: (0..pool.slot_count())
            .map(|_| BufferSlot {
                buffer: None,
                held: None,
            })
            .collect(),
        retired: false,
        requested: false,
    });
    shared.destroy_unheld(tab);
}

fn ensure_buffers(shared: &mut Shared, tab: TabId, outbox: &mut Vec<Outbox>) {
    if shared.capability != Capability::Ready {
        return;
    }
    let Shared {
        globals,
        qh,
        tabs,
        params,
        buffers,
        created,
        feedback,
        shm_formats,
        ..
    } = shared;
    let (Some(globals), Some(qh)) = (globals.as_ref(), qh.as_ref()) else {
        return;
    };
    let Some(entry) = tabs.get_mut(&tab) else {
        return;
    };
    let epoch = entry.epoch;
    let Some(pool) = entry.pools.iter_mut().find(|pool| !pool.retired) else {
        return;
    };
    if pool.requested {
        return;
    }
    pool.requested = true;
    let generation = pool.generation;
    let source = match &pool.source {
        Source::Gpu(source) => Arc::clone(source),
        Source::Shm(surface) => {
            let surface = Arc::clone(surface);
            let made = shm_buffers(globals, qh, shm_formats, &surface);
            match made {
                Ok(made) => {
                    for (slot, buffer) in made.into_iter().enumerate() {
                        let key = BufferKey {
                            tab,
                            epoch,
                            generation,
                            slot: u32::try_from(slot).unwrap_or(u32::MAX),
                        };
                        buffers.insert(buffer.id(), key);
                        if let Some(entry) = pool.slots.get_mut(slot) {
                            entry.buffer = Some(buffer);
                        }
                    }
                    if !created.contains(&tab) {
                        created.push(tab);
                    }
                }
                Err(reason) => entry.unshared = Some(reason),
            }
            return;
        }
    };
    let listed = feedback.lists(source.fourcc, source.modifier);
    entry.listed = Some(listed);
    if !listed {
        let modifiers = feedback.modifiers_for(source.fourcc);
        if !entry.asked && !modifiers.is_empty() {
            entry.asked = true;
            entry.preferred = modifiers;
            outbox.push(Outbox::Ask(tab));
        }
        return;
    }
    if entry.failure.is_some() || source.width == 0 || source.height == 0 {
        return;
    }
    for slot in 0..source.slot_count() {
        let Ok(fds) = source.slot_fds(slot) else {
            continue;
        };
        if fds.len() != source.planes.len() {
            continue;
        }
        let request = globals.dmabuf.create_params(qh, ());
        for (plane, (layout, fd)) in source.planes.iter().zip(fds.iter()).enumerate() {
            request.add(
                fd.as_fd(),
                u32::try_from(plane).unwrap_or(0),
                u32::try_from(layout.offset).unwrap_or(u32::MAX),
                layout.stride,
                (source.modifier >> 32) as u32,
                source.modifier as u32,
            );
        }
        request.create(
            i32::try_from(source.width).unwrap_or(i32::MAX),
            i32::try_from(source.height).unwrap_or(i32::MAX),
            source.fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
        );
        params.insert(
            request.id(),
            BufferKey {
                tab,
                epoch,
                generation,
                slot,
            },
        );
    }
}

fn shm_buffers(
    globals: &Globals,
    qh: &QueueHandle<Events>,
    formats: &[u32],
    surface: &SharedSurface,
) -> Result<Vec<WlBuffer>, &'static str> {
    let Some(shm) = globals.shm.as_ref() else {
        return Err(NO_SHM);
    };
    if !formats.contains(&(wl_shm::Format::Argb8888 as u32)) {
        return Err(NO_ARGB);
    }
    let size = i32::try_from(surface.slot_bytes()).map_err(|_| SHM_UNUSABLE)?;
    let width = i32::try_from(surface.width).map_err(|_| SHM_UNUSABLE)?;
    let height = i32::try_from(surface.height).map_err(|_| SHM_UNUSABLE)?;
    let stride = i32::try_from(surface.stride).map_err(|_| SHM_UNUSABLE)?;
    if size == 0 || stride < width.saturating_mul(4) {
        return Err(SHM_UNUSABLE);
    }
    let fds = (0..surface.slot_count())
        .map(|slot| surface.slot_fd(slot))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| SHM_UNUSABLE)?;
    let mut made = Vec::with_capacity(fds.len());
    for fd in fds {
        let pool = shm.create_pool(fd.as_fd(), size, qh, ());
        made.push(pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ()));
        pool.destroy();
    }
    Ok(made)
}

fn present_frame(inner: &Arc<Inner>, tab: TabId, outbox: &mut Vec<Outbox>) {
    let Some(frame) = inner.sink.take(tab) else {
        return;
    };
    #[cfg(test)]
    let sequence = frame.sequence;
    present_taken(inner, tab, frame, outbox);
    #[cfg(test)]
    {
        inner.lock().presented = sequence;
    }
}

fn present_taken(inner: &Arc<Inner>, tab: TabId, frame: BrowserFrame, outbox: &mut Vec<Outbox>) {
    let (source, slot, generation) = match frame.content {
        FrameContent::Pixels(_) => {
            outbox.push(Outbox::Window(tab, Some(frame)));
            return;
        }
        FrameContent::Texture { ref pool, slot } => {
            (Source::Gpu(Arc::clone(pool)), slot, pool.generation)
        }
        FrameContent::Shared { ref surface, slot } => {
            (Source::Shm(Arc::clone(surface)), slot, surface.generation)
        }
    };
    let sink = Arc::clone(&inner.sink);
    let hold = SlotHold::new(Box::new(move || sink.release(tab, generation, slot)));
    let mut shared = inner.lock();
    let capability = shared.capability.clone();
    let visible = shared.window_visible;
    if !shared.tabs.contains_key(&tab) || !visible {
        return;
    }
    adopt_pool(&mut shared, tab, &source);
    ensure_buffers(&mut shared, tab, outbox);
    let Some(entry) = shared.tabs.get_mut(&tab) else {
        return;
    };
    if let Source::Gpu(pool) = &source {
        let shown = entry
            .frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .show(pool, slot, hold.clone().into_release());
        if let Err(reason) = shown {
            outbox.push(Outbox::GpuFailed(tab, reason));
            return;
        }
    }
    entry.latest = Some(Latest {
        pool: source.clone(),
        slot,
        hold,
    });
    entry.reasked = false;
    match entry.mode {
        Mode::Window if entry.below() && entry.window_reason(&capability).is_none() => {
            entry.promote_below(tab, &capability, visible, outbox);
            if entry.mode == Mode::Window {
                window_copy(entry, tab, outbox);
            }
        }
        Mode::Window => {
            if let Some(reason) = entry.window_reason(&capability) {
                entry.report(tab, CompositionState::window(reason), outbox);
            } else if !entry.below() && matches!(source, Source::Shm(_)) {
                entry.report(tab, CompositionState::window(super::CPU_PATH), outbox);
            }
            window_copy(entry, tab, outbox);
        }
        Mode::Subsurface => {
            if !entry.fits(&source) {
                return;
            }
            if entry.listed == Some(false) || entry.unshared.is_some() {
                entry.back_to_window(tab, outbox);
                if let Some(reason) = entry.window_reason(&capability) {
                    entry.report(tab, CompositionState::window(reason), outbox);
                }
                return;
            }
            entry.commit_latest(tab, outbox);
        }
    }
}

fn window_copy(entry: &mut Tab, tab: TabId, outbox: &mut Vec<Outbox>) {
    match entry.latest.as_ref().map(|latest| &latest.pool) {
        Some(Source::Shm(_)) => {
            let pixels = entry.latest_pixels(tab);
            entry.latest = None;
            entry
                .frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .cover((0, 0));
            outbox.push(Outbox::Window(tab, pixels));
        }
        _ => outbox.push(Outbox::Window(tab, None)),
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! no_events {
    ($($interface:ty => $event:ty),* $(,)?) => {
        $(
            impl Dispatch<$interface, ()> for Events {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: $event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

no_events!(
    WlCompositor => wayland_client::protocol::wl_compositor::Event,
    WlSubcompositor => wayland_client::protocol::wl_subcompositor::Event,
    WlSubsurface => wayland_client::protocol::wl_subsurface::Event,
    WlRegion => wayland_client::protocol::wl_region::Event,
    WlSurface => wl_surface::Event,
    WpViewporter => wp_viewporter::Event,
    WpViewport => wp_viewport::Event,
    ZwpLinuxDmabufV1 => zwp_linux_dmabuf_v1::Event,
    WlShmPool => wl_shm_pool::Event,
);

impl Dispatch<WlShm, ()> for Events {
    fn event(
        state: &mut Self,
        _: &WlShm,
        event: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format { format } = event {
            let format = match format {
                wayland_client::WEnum::Value(format) => format as u32,
                wayland_client::WEnum::Unknown(raw) => raw,
            };
            let mut shared = state.inner.lock();
            if !shared.shm_formats.contains(&format) {
                shared.shm_formats.push(format);
            }
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Events {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_linux_dmabuf_feedback_v1::Event;
        let mut shared = state.inner.lock();
        match event {
            Event::FormatTable { fd, size } => {
                let table = read_table(fd, size as usize);
                shared.feedback.table(table);
            }
            Event::MainDevice { device } => shared.feedback.main_device(device),
            Event::TrancheFormats { indices } => shared.feedback.tranche_formats(&indices),
            Event::TrancheDone => shared.feedback.tranche_done(),
            Event::Done => {
                shared.feedback.done();
                if shared.capability == Capability::Probing {
                    shared.capability = Capability::Ready;
                }
            }
            _ => {}
        }
    }
}

fn read_table(fd: OwnedFd, size: usize) -> Vec<(u32, u64)> {
    if size > MAX_FORMAT_TABLE || !size.is_multiple_of(ENTRY_BYTES) {
        return Vec::new();
    }
    let file = std::fs::File::from(fd);
    let mut bytes = vec![0u8; size];
    match file.read_exact_at(&mut bytes, 0) {
        Ok(()) => parse_table(&bytes),
        Err(_) => Vec::new(),
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Events {
    fn event(
        state: &mut Self,
        params: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut shared = state.inner.lock();
        let Some(key) = shared.params.remove(&params.id()) else {
            return;
        };
        params.destroy();
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => {
                let slot = shared
                    .tabs
                    .get_mut(&key.tab)
                    .filter(|entry| entry.epoch == key.epoch)
                    .and_then(|entry| {
                        entry
                            .pools
                            .iter_mut()
                            .find(|pool| pool.generation == key.generation && !pool.retired)
                    })
                    .and_then(|pool| pool.slots.get_mut(key.slot as usize))
                    .filter(|slot| slot.buffer.is_none());
                match slot {
                    Some(slot) => {
                        slot.buffer = Some(buffer.clone());
                        shared.buffers.insert(buffer.id(), key);
                        if !shared.created.contains(&key.tab) {
                            shared.created.push(key.tab);
                        }
                    }
                    None => buffer.destroy(),
                }
            }
            zwp_linux_buffer_params_v1::Event::Failed => {
                drop(shared);
                fail_tab(&state.inner, key.tab, REFUSED);
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(Events, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, ()),
    ]);
}

fn fail_tab(inner: &Arc<Inner>, tab: TabId, reason: &str) {
    let mut outbox = Vec::new();
    {
        let mut shared = inner.lock();
        let Some(entry) = shared.tabs.get_mut(&tab) else {
            return;
        };
        if entry.failure.is_some() {
            return;
        }
        entry.failure = Some(reason.to_string());
        if entry.mode == Mode::Subsurface {
            entry.back_to_window(tab, &mut outbox);
        }
        outbox.push(Outbox::Failed(tab, reason.to_string()));
        entry.report(tab, CompositionState::window(reason), &mut outbox);
    }
    inner.deliver(outbox);
}

impl Dispatch<WlBuffer, ()> for Events {
    fn event(
        state: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !matches!(event, wl_buffer::Event::Release) {
            return;
        }
        let mut released = None;
        let mut outbox = Vec::new();
        {
            let mut shared = state.inner.lock();
            if let Some(retiring) = shared.retiring.remove(&buffer.id()) {
                retiring.buffer.destroy();
                drop(shared);
                drop(retiring);
                return;
            }
            let Some(key) = shared.buffers.get(&buffer.id()).copied() else {
                return;
            };
            let capability = shared.capability.clone();
            let visible = shared.window_visible;
            if let Some(entry) = shared.tabs.get_mut(&key.tab) {
                if let Some(slot) = entry.slot_mut(&key) {
                    released = slot.held.take();
                }
                if entry.reasked {
                    entry.promote_below(key.tab, &capability, visible, &mut outbox);
                }
            }
            shared.destroy_unheld(key.tab);
        }
        drop(released);
        state.inner.deliver(outbox);
    }
}
